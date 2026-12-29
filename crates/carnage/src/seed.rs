//! Cross-platform, zero-hardlink Content-Verified Copy-on-Write (CoW) Seed.
//!
//! Works with or without Bazel and with or without `git-mq`:
//! - Cargo / hybrid repos: caches precompiled external crates and relative-fingerprint
//!   vendored/workspace crates in `<cache>/dep-seed/<key>/`, verifies every local crate by
//!   BLAKE3 at restore time, and clones via kernel CoW (`clonefile` on macOS APFS, `FICLONE`
//!   on Linux Btrfs/XFS, or isolated copy on ext4/Windows NTFS). Never uses hardlinks.
//! - Pure Bazel repos: detects Bazel (`MODULE.bazel` / `WORKSPACE.bazel`) and leaves
//!   `bazel-out/` untouched.

mod os;
mod verify;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::workspace::cache_base_dir;

pub use os::clone_tree;
pub use verify::{
    clone_and_verify_seed, discover_local_package_dirs, hash_package_dir, sanitize_seed_dir,
    sanitize_seed_dir_verified,
};

pub(crate) const MIN_AUTO_SEED_IMMUTABLE_CRATES: usize = 15;
pub(crate) const LOCAL_HASHES_FILENAME: &str = ".carnage-local-hashes.json";

/// Detected build systems and merge-queue presence in a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoProfile {
    pub has_cargo: bool,
    pub has_bazel: bool,
    pub has_git_mq: bool,
    pub has_cargo_lock: bool,
}

impl RepoProfile {
    pub fn label(&self) -> &'static str {
        match (self.has_cargo, self.has_bazel) {
            (true, true) => "hybrid(cargo+bazel)",
            (true, false) => "cargo",
            (false, true) => "bazel",
            (false, false) => "unknown",
        }
    }
}

/// Package allowlist derived purely from `Cargo.lock` (fail-closed).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockPackageSets {
    pub immutable: BTreeSet<String>,
    pub mutable: BTreeSet<String>,
}

/// Content hash of a local workspace or vendored `path` crate whose Cargo fingerprints are
/// purely relative (no absolute seed-workspace path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalCrateHash {
    pub name: String,
    pub rel_dir: String,
    pub blake3: String,
}

/// How the target tree was materialized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloneMethod {
    ApfsClonefile,
    LinuxFiclone,
    WindowsRefsClone,
    KernelCopy,
    BazelDiskCache,
    None,
}

impl CloneMethod {
    pub fn is_cow(self) -> bool {
        matches!(
            self,
            Self::ApfsClonefile | Self::LinuxFiclone | Self::WindowsRefsClone
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApfsClonefile => "apfs_clonefile",
            Self::LinuxFiclone => "linux_ficlone",
            Self::WindowsRefsClone => "windows_refs_clone",
            Self::KernelCopy => "kernel_copy",
            Self::BazelDiskCache => "bazel_disk_cache",
            Self::None => "none",
        }
    }
}

/// Google SRE Golden 4 Metrics for a seed operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeedReport {
    pub repo: RepoProfile,
    pub seed_key: String,
    pub seed_dir: PathBuf,
    pub target_dir: PathBuf,
    pub method: CloneMethod,
    pub clone_ms: f64,
    pub sanitize_ms: f64,
    pub build_ms: f64,
    pub total_ms: f64,
    pub seed_hit: bool,
    pub files_cloned: usize,
    pub immutable_crates_kept: usize,
    pub mutable_crates_stripped: usize,
    pub ok: bool,
    pub error: Option<String>,
    pub seed_bytes: u64,
    pub cow_saved_bytes: u64,
}

/// Detect Cargo, Bazel, and `git-mq` in `root` without running subprocesses.
pub fn detect_repo_profile(root: &Path) -> RepoProfile {
    RepoProfile {
        has_cargo: root.join("Cargo.toml").exists(),
        has_bazel: root.join("MODULE.bazel").exists()
            || root.join("WORKSPACE.bazel").exists()
            || root.join("WORKSPACE").exists(),
        has_git_mq: root.join(".mq.toml").exists(),
        has_cargo_lock: root.join("Cargo.lock").exists(),
    }
}

/// Pure, fail-closed parser for `Cargo.lock` `[[package]]` blocks.
pub fn parse_lock_packages(lock_toml: &str) -> LockPackageSets {
    let mut immutable = BTreeSet::new();
    let mut mutable = BTreeSet::new();
    let mut cur_name: Option<String> = None;
    let mut cur_source: Option<String> = None;

    let flush = |name: Option<String>,
                 source: Option<String>,
                 imm: &mut BTreeSet<String>,
                 muts: &mut BTreeSet<String>| {
        let Some(n) = name else { return };
        let is_immutable = source
            .as_deref()
            .is_some_and(|s| s.starts_with("registry+") || s.starts_with("git+"));
        if is_immutable {
            imm.insert(n);
        } else {
            muts.insert(n);
        }
    };

    for raw in lock_toml.lines() {
        let line = raw.trim();
        if line == "[[package]]" || line.starts_with('[') {
            flush(cur_name.take(), cur_source.take(), &mut immutable, &mut mutable);
            continue;
        }
        if let Some(rest) = line.strip_prefix("name")
            && let Some(val) = rest.trim_start().strip_prefix('=')
            && let Some(s) = parse_quoted_toml_str(val.trim())
        {
            cur_name = Some(s);
        } else if let Some(rest) = line.strip_prefix("source")
            && let Some(val) = rest.trim_start().strip_prefix('=')
            && let Some(s) = parse_quoted_toml_str(val.trim())
        {
            cur_source = Some(s);
        }
    }
    flush(cur_name, cur_source, &mut immutable, &mut mutable);

    for m in &mutable {
        immutable.remove(m);
    }

    LockPackageSets { immutable, mutable }
}

fn parse_quoted_toml_str(s: &str) -> Option<String> {
    Some(s.strip_prefix('"')?.strip_suffix('"')?.to_string())
}

/// Compute a 16-char BLAKE3 key covering the lockfile, compiler version, profile, flags, and target.
pub fn compute_seed_key(
    lock_bytes: &[u8],
    rustc_vv: &str,
    profile: &str,
    rustflags: &str,
    target_triple: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"carnage-dep-seed-v1\n");
    hasher.update(&(lock_bytes.len() as u64).to_le_bytes());
    hasher.update(lock_bytes);
    hasher.update(b"\0");
    hasher.update(rustc_vv.as_bytes());
    hasher.update(b"\0");
    hasher.update(profile.as_bytes());
    hasher.update(b"\0");
    hasher.update(rustflags.as_bytes());
    hasher.update(b"\0");
    hasher.update(target_triple.as_bytes());
    hasher.finalize().to_hex()[..16].to_string()
}

/// Returns true if a Cargo artifact filename matches one of the allowlisted crates.
pub fn artifact_matches_allowlist(entry_name: &str, allowlist_normalized: &BTreeSet<String>) -> bool {
    let stem = entry_name.strip_prefix("lib").unwrap_or(entry_name);
    let Some((prefix, rest)) = stem.rsplit_once('-') else {
        return false;
    };
    let hash_part = rest.split('.').next().unwrap_or("");
    if hash_part.len() < 8 || !hash_part.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    allowlist_normalized.contains(&prefix.replace('-', "_"))
}

pub(crate) fn normalized_allowlist(sets: &LockPackageSets) -> BTreeSet<String> {
    sets.immutable.iter().map(|n| n.replace('-', "_")).collect()
}

pub fn seed_store_dir() -> PathBuf {
    cache_base_dir().join("dep-seed")
}

fn active_rustc_vv() -> String {
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    Command::new(rustc)
        .arg("-vV")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_else(|| "unknown-rustc".to_string())
}

fn active_rustflags() -> String {
    let rf = env::var("RUSTFLAGS").unwrap_or_default();
    let enc = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    format!("{rf}|{enc}")
}

pub fn resolve_seed_location(
    root: &Path,
    profile: &str,
) -> Result<(String, PathBuf, LockPackageSets), String> {
    let lock_path = root.join("Cargo.lock");
    let lock_bytes =
        fs::read(&lock_path).map_err(|e| format!("read {}: {e}", lock_path.display()))?;
    let pkgs = parse_lock_packages(&String::from_utf8_lossy(&lock_bytes));
    let key = compute_seed_key(
        &lock_bytes,
        &active_rustc_vv(),
        profile,
        &active_rustflags(),
        &env::var("CARGO_BUILD_TARGET").unwrap_or_default(),
    );
    Ok((key.clone(), seed_store_dir().join(key), pkgs))
}

pub fn read_seed_meta(dir: &Path) -> Option<(u64, usize)> {
    let text = fs::read_to_string(dir.join(".carnage-seed.meta")).ok()?;
    let mut parts = text.split_whitespace();
    let bytes = parts.next()?.parse::<u64>().ok()?;
    let files = parts.next()?.parse::<usize>().ok()?;
    Some((bytes, files))
}

pub fn measure_tree(root: &Path) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut files = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
                files += 1;
            }
        }
    }
    (bytes, files)
}

/// Populate the CoW seed from an existing built `target_dir` if the seed does not exist yet.
pub fn populate_seed_from_target(
    root: &Path,
    source_target: &Path,
    profile: &str,
) -> Result<SeedReport, String> {
    let total_t0 = Instant::now();
    let repo = detect_repo_profile(root);
    let (key, seed_dir, pkgs) = resolve_seed_location(root, profile)?;

    if seed_dir.is_dir() {
        let (bytes, files) = read_seed_meta(&seed_dir).unwrap_or_else(|| measure_tree(&seed_dir));
        return Ok(SeedReport {
            repo,
            seed_key: key,
            seed_dir,
            target_dir: source_target.to_path_buf(),
            method: CloneMethod::None,
            clone_ms: 0.0,
            sanitize_ms: 0.0,
            build_ms: 0.0,
            total_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            seed_hit: true,
            files_cloned: files,
            immutable_crates_kept: pkgs.immutable.len(),
            mutable_crates_stripped: pkgs.mutable.len(),
            ok: true,
            error: None,
            seed_bytes: bytes,
            cow_saved_bytes: 0,
        });
    }

    let store = seed_store_dir();
    fs::create_dir_all(&store).map_err(|e| format!("create seed store: {e}"))?;
    let staging = store.join(format!(".{key}.staging.{}", std::process::id()));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }

    let clone_t0 = Instant::now();
    let (method, _) = clone_tree(source_target, &staging)?;
    let clone_ms = clone_t0.elapsed().as_secs_f64() * 1000.0;

    let san_t0 = Instant::now();
    let (kept, stripped, bytes, files) =
        match sanitize_seed_dir_verified(&staging, root, profile, &pkgs) {
            Ok(res) => res,
            Err(e) => {
                let _ = fs::remove_dir_all(&staging);
                return Err(e);
            }
        };
    let sanitize_ms = san_t0.elapsed().as_secs_f64() * 1000.0;

    if seed_dir.exists() {
        let _ = fs::remove_dir_all(&staging);
    } else if let Err(e) = fs::rename(&staging, &seed_dir) {
        let _ = fs::remove_dir_all(&staging);
        if !seed_dir.exists() {
            return Err(format!("publish seed {}: {e}", seed_dir.display()));
        }
    }

    Ok(SeedReport {
        repo,
        seed_key: key,
        seed_dir,
        target_dir: source_target.to_path_buf(),
        method,
        clone_ms,
        sanitize_ms,
        build_ms: 0.0,
        total_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
        seed_hit: false,
        files_cloned: files,
        immutable_crates_kept: kept,
        mutable_crates_stripped: stripped,
        ok: true,
        error: None,
        seed_bytes: bytes,
        cow_saved_bytes: if method.is_cow() { bytes } else { 0 },
    })
}

/// Best-effort auto-seed of an empty/missing `dst_target` directory from an existing seed.
pub fn try_seed_if_empty(root: &Path, dst_target: &Path, profile: &str) -> Option<SeedReport> {
    if dst_target.exists() {
        return None;
    }
    let repo = detect_repo_profile(root);
    if !repo.has_cargo || !repo.has_cargo_lock {
        return None;
    }
    let (key, seed_dir, pkgs) = resolve_seed_location(root, profile).ok()?;
    if pkgs.immutable.len() < MIN_AUTO_SEED_IMMUTABLE_CRATES || !seed_dir.is_dir() {
        return None;
    }
    let t0 = Instant::now();
    let (method, files, _) =
        clone_and_verify_seed(&seed_dir, root, dst_target, profile, &pkgs).ok()?;
    let clone_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let (bytes, _) = read_seed_meta(&seed_dir).unwrap_or_else(|| measure_tree(&seed_dir));
    Some(SeedReport {
        repo,
        seed_key: key,
        seed_dir,
        target_dir: dst_target.to_path_buf(),
        method,
        clone_ms,
        sanitize_ms: 0.0,
        build_ms: 0.0,
        total_ms: clone_ms,
        seed_hit: true,
        files_cloned: files,
        immutable_crates_kept: pkgs.immutable.len(),
        mutable_crates_stripped: pkgs.mutable.len(),
        ok: true,
        error: None,
        seed_bytes: bytes,
        cow_saved_bytes: if method.is_cow() { bytes } else { 0 },
    })
}

/// Main `carnage _seed` entrypoint.
pub fn run_seed(
    workspace_dir: &Path,
    into_target: Option<&Path>,
    profile: &str,
) -> Result<SeedReport, String> {
    let total_t0 = Instant::now();
    let root = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
    let repo = detect_repo_profile(&root);
    let dst_target = into_target
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.join("target"));

    if repo.has_bazel && !repo.has_cargo {
        return Ok(SeedReport {
            repo,
            seed_key: "bazel".to_string(),
            seed_dir: root.join("bazel-out"),
            target_dir: dst_target,
            method: CloneMethod::BazelDiskCache,
            clone_ms: 0.0,
            sanitize_ms: 0.0,
            build_ms: 0.0,
            total_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            seed_hit: true,
            files_cloned: 0,
            immutable_crates_kept: 0,
            mutable_crates_stripped: 0,
            ok: true,
            error: None,
            seed_bytes: 0,
            cow_saved_bytes: 0,
        });
    }
    if !repo.has_cargo {
        return Err(format!("no Cargo.toml or MODULE.bazel in {}", root.display()));
    }
    if !repo.has_cargo_lock {
        return Err(format!("missing Cargo.lock in {}", root.display()));
    }

    let (key, seed_dir, pkgs) = resolve_seed_location(&root, profile)?;
    let mut build_ms = 0.0;
    let mut sanitize_ms = 0.0;
    let mut kept = pkgs.immutable.len();
    let mut stripped = pkgs.mutable.len();
    let seed_hit = seed_dir.is_dir();

    if !seed_hit {
        let existing_target = root.join("target");
        if existing_target.join(profile).is_dir() && existing_target != dst_target {
            let pop = populate_seed_from_target(&root, &existing_target, profile)?;
            sanitize_ms = pop.sanitize_ms;
            kept = pop.immutable_crates_kept;
            stripped = pop.mutable_crates_stripped;
        } else {
            let store = seed_store_dir();
            fs::create_dir_all(&store).map_err(|e| format!("create seed store: {e}"))?;
            let build_target = store.join(format!(".{key}.build.{}", std::process::id()));
            if build_target.exists() {
                let _ = fs::remove_dir_all(&build_target);
            }
            let b_t0 = Instant::now();
            let mut cmd = Command::new("cargo");
            cmd.arg("check");
            if profile == "release" {
                cmd.arg("--release");
            }
            if !fs::read_to_string(root.join("Cargo.toml"))
                .is_ok_and(|s| s.contains("[package]") && !s.contains("[workspace]"))
            {
                cmd.arg("--workspace");
            }
            let out = cmd
                .current_dir(&root)
                .env("CARGO_TARGET_DIR", &build_target)
                .env("RUSTC_WRAPPER", "")
                .env("CARGO_BUILD_RUSTC_WRAPPER", "")
                .output()
                .map_err(|e| format!("spawn cargo check for seed: {e}"))?;
            build_ms = b_t0.elapsed().as_secs_f64() * 1000.0;
            if !out.status.success() {
                let _ = fs::remove_dir_all(&build_target);
                return Err(format!(
                    "seed build failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            let san_t0 = Instant::now();
            let (k, s, _, _) = sanitize_seed_dir_verified(&build_target, &root, profile, &pkgs)?;
            sanitize_ms = san_t0.elapsed().as_secs_f64() * 1000.0;
            kept = k;
            stripped = s;
            if seed_dir.exists() {
                let _ = fs::remove_dir_all(&build_target);
            } else {
                fs::rename(&build_target, &seed_dir)
                    .map_err(|e| format!("publish seed {}: {e}", seed_dir.display()))?;
            }
        }
    }

    let clone_t0 = Instant::now();
    let (method, files, _) = clone_and_verify_seed(&seed_dir, &root, &dst_target, profile, &pkgs)?;
    let clone_ms = clone_t0.elapsed().as_secs_f64() * 1000.0;
    let (bytes, _) = read_seed_meta(&seed_dir).unwrap_or_else(|| measure_tree(&seed_dir));

    Ok(SeedReport {
        repo,
        seed_key: key,
        seed_dir,
        target_dir: dst_target,
        method,
        clone_ms,
        sanitize_ms,
        build_ms,
        total_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
        seed_hit,
        files_cloned: files,
        immutable_crates_kept: kept,
        mutable_crates_stripped: stripped,
        ok: true,
        error: None,
        seed_bytes: bytes,
        cow_saved_bytes: if method.is_cow() { bytes } else { 0 },
    })
}

/// Format a compact Google SRE Golden 4 Metrics card for `carnage _seed`.
pub fn format_seed_card(r: &SeedReport) -> String {
    let mb = r.seed_bytes as f64 / (1024.0 * 1024.0);
    let saved_mb = r.cow_saved_bytes as f64 / (1024.0 * 1024.0);
    let mq = if r.repo.has_git_mq { "+git-mq" } else { "" };
    format!(
        "carnage _seed [{}{}] key={} method={}\n  \
         Latency:    clone={:.2} ms  build={:.1} ms  sanitize={:.2} ms  total={:.2} ms\n  \
         Traffic:    hit={}  files={}  immutable_kept={}  mutable_stripped={}\n  \
         Errors:     ok={}{}\n  \
         Saturation: seed={:.1} MiB  cow_saved={:.1} MiB",
        r.repo.label(),
        mq,
        r.seed_key,
        r.method.as_str(),
        r.clone_ms,
        r.build_ms,
        r.sanitize_ms,
        r.total_ms,
        r.seed_hit,
        r.files_cloned,
        r.immutable_crates_kept,
        r.mutable_crates_stripped,
        r.ok,
        r.error
            .as_deref()
            .map(|e| format!("  err={e}"))
            .unwrap_or_default(),
        mb,
        saved_mb,
    )
}
