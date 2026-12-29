//! Content-verified sanitization and restore pruning for Registry-Dep CoW Seeds.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{
    CloneMethod, LOCAL_HASHES_FILENAME, LocalCrateHash, LockPackageSets,
    artifact_matches_allowlist, clone_tree, measure_tree, normalized_allowlist,
};

#[derive(Debug, Default)]
struct SanitizeCounts {
    kept: usize,
    stripped: usize,
    bytes: u64,
    files: usize,
}

/// Discover all local (workspace + vendored `path` / `[patch]`) crates strictly under `root`.
pub fn discover_local_package_dirs(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let Ok(cmd_out) = Command::new("cargo")
        .args(["metadata", "--format-version", "1"])
        .current_dir(&canon_root)
        .output()
    else {
        return out;
    };
    if !cmd_out.status.success() {
        return out;
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&cmd_out.stdout) else {
        return out;
    };
    let Some(pkgs) = val.get("packages").and_then(|v| v.as_array()) else {
        return out;
    };
    for pkg in pkgs {
        if !pkg.get("source").is_none_or(|v| v.is_null()) {
            continue;
        }
        let Some(name) = pkg.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(manifest_str) = pkg.get("manifest_path").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(pkg_dir) = Path::new(manifest_str).parent() else {
            continue;
        };
        let canon_pkg = fs::canonicalize(pkg_dir).unwrap_or_else(|_| pkg_dir.to_path_buf());
        if let Ok(rel) = canon_pkg.strip_prefix(&canon_root) {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            out.insert(name.to_string(), rel_str);
        }
    }
    out
}

fn join_rel(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        return name.to_string();
    }
    let mut out = String::with_capacity(prefix.len() + 1 + name.len());
    out.push_str(prefix);
    out.push('/');
    out.push_str(name);
    out
}

/// Deterministic recursive BLAKE3 hash of all regular files in a package directory.
/// Fails closed (`None`) on symlinks or unreadable files.
pub fn hash_package_dir(pkg_dir: &Path) -> Option<String> {
    if !pkg_dir.is_dir() {
        return None;
    }
    let mut rel_files: Vec<(String, PathBuf)> = Vec::new();
    let mut stack = vec![(pkg_dir.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let entries = fs::read_dir(&dir).ok()?;
        for entry in entries {
            let entry = entry.ok()?;
            let fname = entry.file_name();
            let fname_str = fname.to_string_lossy();
            if matches!(
                fname_str.as_ref(),
                "target" | ".git" | ".carnage" | "node_modules" | ".brs"
            ) {
                continue;
            }
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).ok()?;
            let rel = join_rel(&prefix, &fname_str);
            if meta.is_dir() {
                stack.push((path, rel));
            } else if meta.is_file() {
                rel_files.push((rel, path));
            } else {
                return None;
            }
        }
    }
    rel_files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = blake3::Hasher::new();
    hasher.update(b"carnage-local-pkg-v1\n");
    for (rel, path) in rel_files {
        let bytes = fs::read(&path).ok()?;
        hasher.update(&(rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Some(hasher.finalize().to_hex()[..32].to_string())
}

fn bytes_contain_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack.windows(needle.len()).any(|w| w == needle)
}

fn fingerprint_dirs_are_path_bound(dirs: &[PathBuf], abs_root_bytes: &[u8]) -> bool {
    let mut stack: Vec<PathBuf> = dirs.to_vec();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            return true;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                return true;
            };
            if meta.is_dir() {
                if entry.file_name() != "out" {
                    stack.push(path);
                }
            } else if meta.is_file() {
                let Ok(data) = fs::read(&path) else {
                    return true;
                };
                if bytes_contain_subslice(&data, abs_root_bytes) {
                    return true;
                }
                if entry.file_name().to_string_lossy().starts_with("dep-")
                    && (bytes_contain_subslice(&data, b"../")
                        || bytes_contain_subslice(&data, b"..\\"))
                {
                    return true;
                }
            }
        }
    }
    false
}

fn collect_crate_fingerprint_dirs(prof_dir: &Path, pkg_name: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let new_layout = prof_dir.join("build").join(pkg_name);
    if new_layout.is_dir() {
        dirs.push(new_layout);
    }
    let legacy_fp = prof_dir.join(".fingerprint");
    if legacy_fp.is_dir() {
        let single = BTreeSet::from([pkg_name.replace('-', "_")]);
        if let Ok(entries) = fs::read_dir(&legacy_fp) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                let path = entry.path();
                if path.is_dir() && artifact_matches_allowlist(&name_str, &single) {
                    dirs.push(path);
                }
            }
        }
    }
    dirs
}

/// Content-verified seed sanitization supporting both Cargo 1.101 and legacy layouts.
pub fn sanitize_seed_dir_verified(
    staging_target: &Path,
    source_root: &Path,
    profile: &str,
    pkgs: &LockPackageSets,
) -> Result<(usize, usize, u64, usize), String> {
    let canon_root = fs::canonicalize(source_root).unwrap_or_else(|_| source_root.to_path_buf());
    let abs_root_str = canon_root.to_string_lossy().into_owned();
    let local_dirs = discover_local_package_dirs(&canon_root);

    let prof_dir = staging_target.join(profile);
    if !prof_dir.is_dir() {
        return Err(format!("missing profile dir {}", prof_dir.display()));
    }

    let mut verified_locals: Vec<LocalCrateHash> = Vec::new();
    let mut verified_names: BTreeSet<String> = BTreeSet::new();
    for (pkg_name, rel_dir) in &local_dirs {
        let fp_dirs = collect_crate_fingerprint_dirs(&prof_dir, pkg_name);
        if fp_dirs.is_empty()
            || fingerprint_dirs_are_path_bound(&fp_dirs, abs_root_str.as_bytes())
        {
            continue;
        }
        let pkg_path = if rel_dir.is_empty() {
            canon_root.clone()
        } else {
            canon_root.join(rel_dir)
        };
        if let Some(digest) = hash_package_dir(&pkg_path) {
            verified_names.insert(pkg_name.clone());
            verified_locals.push(LocalCrateHash {
                name: pkg_name.clone(),
                rel_dir: rel_dir.clone(),
                blake3: digest,
            });
        }
    }

    let mut expanded_allow = pkgs.immutable.clone();
    expanded_allow.extend(verified_names);
    let expanded_sets = LockPackageSets {
        immutable: expanded_allow,
        mutable: pkgs.mutable.clone(),
    };

    let (kept, stripped, bytes, files) = sanitize_seed_dir(staging_target, profile, &expanded_sets)?;
    if let Ok(json) = serde_json::to_vec(&verified_locals) {
        let _ = fs::write(staging_target.join(LOCAL_HASHES_FILENAME), json);
    }
    Ok((kept, stripped, bytes, files))
}

fn remove_crate_artifacts(target_dir: &Path, profile: &str, pkg_name: &str) {
    let prof_dir = target_dir.join(profile);
    let build_pkg = prof_dir.join("build").join(pkg_name);
    if build_pkg.exists() {
        let _ = fs::remove_dir_all(&build_pkg);
    }
    let single = BTreeSet::from([pkg_name.replace('-', "_")]);
    for sub in [".fingerprint", "deps", "build"] {
        let dir = prof_dir.join(sub);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if artifact_matches_allowlist(&name.to_string_lossy(), &single) {
                let p = entry.path();
                if p.is_dir() {
                    let _ = fs::remove_dir_all(&p);
                } else {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
}

/// Clone `seed_dir` into `dst_target` and prune any local crate whose BLAKE3 differs.
pub fn clone_and_verify_seed(
    seed_dir: &Path,
    dst_root: &Path,
    dst_target: &Path,
    profile: &str,
    pkgs: &LockPackageSets,
) -> Result<(CloneMethod, usize, usize), String> {
    let (method, files) = clone_tree(seed_dir, dst_target)?;
    let manifest_path = seed_dir.join(LOCAL_HASHES_FILENAME);
    let mut pruned = 0usize;

    if let Ok(raw) = fs::read(&manifest_path)
        && let Ok(entries) = serde_json::from_slice::<Vec<LocalCrateHash>>(&raw)
    {
        let mut verified_kept = BTreeSet::new();
        for entry in &entries {
            let pkg_dir = if entry.rel_dir.is_empty() {
                dst_root.to_path_buf()
            } else {
                dst_root.join(&entry.rel_dir)
            };
            if hash_package_dir(&pkg_dir).as_deref() == Some(entry.blake3.as_str()) {
                verified_kept.insert(entry.name.clone());
            } else {
                remove_crate_artifacts(dst_target, profile, &entry.name);
                pruned += 1;
            }
        }
        for m in &pkgs.mutable {
            if !verified_kept.contains(m) {
                remove_crate_artifacts(dst_target, profile, m);
            }
        }
    } else {
        for m in &pkgs.mutable {
            remove_crate_artifacts(dst_target, profile, m);
            pruned += 1;
        }
    }

    Ok((method, files, pruned))
}

/// Strip `incremental/`, locks, binaries, and non-allowlisted crates from `staging_target`.
pub fn sanitize_seed_dir(
    staging_target: &Path,
    profile: &str,
    pkgs: &LockPackageSets,
) -> Result<(usize, usize, u64, usize), String> {
    let allow_norm = normalized_allowlist(pkgs);
    let mut counts = SanitizeCounts::default();

    for entry in fs::read_dir(staging_target).map_err(|e| format!("read_dir: {e}"))? {
        let entry = entry.map_err(|e| format!("dir entry: {e}"))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();
        if name_str == profile {
            continue;
        }
        if name_str.starts_with(".cargo") {
            let _ = fs::remove_file(&path);
        } else if path.is_dir() && name_str != "tmp" {
            let _ = fs::remove_dir_all(&path);
        }
    }

    let prof_dir = staging_target.join(profile);
    if !prof_dir.is_dir() {
        return Err(format!("missing profile dir {}", prof_dir.display()));
    }

    for entry in fs::read_dir(&prof_dir).map_err(|e| format!("read_dir profile: {e}"))? {
        let entry = entry.map_err(|e| format!("profile entry: {e}"))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();

        match name_str.as_ref() {
            "build" if path.is_dir() => sanitize_build_dir(&path, &allow_norm, &mut counts)?,
            ".fingerprint" | "deps" if path.is_dir() => {
                sanitize_legacy_dir(&path, &allow_norm, &mut counts)?;
            }
            _ => {
                if path.is_dir() {
                    let _ = fs::remove_dir_all(&path);
                } else {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }

    let (bytes, files) = measure_tree(staging_target);
    counts.bytes = bytes;
    counts.files = files;
    let _ = fs::write(
        staging_target.join(".carnage-seed.meta"),
        format!("{bytes} {files}\n"),
    );
    Ok((counts.kept, counts.stripped, counts.bytes, counts.files))
}

fn sanitize_build_dir(
    build_dir: &Path,
    allow_norm: &BTreeSet<String>,
    counts: &mut SanitizeCounts,
) -> Result<(), String> {
    for entry in fs::read_dir(build_dir).map_err(|e| format!("read_dir build: {e}"))? {
        let entry = entry.map_err(|e| format!("build entry: {e}"))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();
        let is_allowed = allow_norm.contains(&name_str.replace('-', "_"))
            || artifact_matches_allowlist(&name_str, allow_norm);
        if is_allowed {
            counts.kept += 1;
        } else {
            counts.stripped += 1;
            if path.is_dir() {
                let _ = fs::remove_dir_all(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
    Ok(())
}

fn sanitize_legacy_dir(
    dir: &Path,
    allow_norm: &BTreeSet<String>,
    counts: &mut SanitizeCounts,
) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("read_dir legacy: {e}"))? {
        let entry = entry.map_err(|e| format!("legacy entry: {e}"))?;
        let name = entry.file_name();
        let path = entry.path();
        if artifact_matches_allowlist(&name.to_string_lossy(), allow_norm) {
            counts.kept += 1;
        } else {
            counts.stripped += 1;
            if path.is_dir() {
                let _ = fs::remove_dir_all(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
    Ok(())
}
