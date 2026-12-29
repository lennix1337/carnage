use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use crate::gate::{FileFingerprint, fingerprint_source};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub mtime_secs: u64,
    pub mtime_nanos: u32,
    pub len: u64,
}

pub fn read_file_stamp(p: &Path) -> Option<FileStamp> {
    let m = fs::metadata(p).ok()?;
    let dur = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(FileStamp {
        mtime_secs: dur.as_secs(),
        mtime_nanos: dur.subsec_nanos(),
        len: m.len(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedRustc {
    pub rustc: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrateInfo {
    pub name: String,
    pub lib_name: String,
    pub edition: String,
    pub manifest_dir: PathBuf,
    pub src_root: PathBuf,
    pub is_bin_only: bool,
    pub deps: Vec<String>,
    pub rdeps: Vec<String>,
    pub rs_files: Vec<PathBuf>,
    #[serde(default)]
    pub integration_test_files: Vec<PathBuf>,
}

impl CrateInfo {
    /// Returns `true` if `path` belongs to `<manifest_dir>/tests/` or `self.integration_test_files`.
    pub fn is_integration_test_file(&self, path: &Path) -> bool {
        let tests_dir = self.manifest_dir.join("tests");
        let canon_tests_dir = fs::canonicalize(&tests_dir).unwrap_or_else(|_| tests_dir.clone());
        if path.starts_with(&canon_tests_dir) || path.starts_with(&tests_dir) {
            return true;
        }
        let canon_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.integration_test_files
            .iter()
            .any(|p| p == path || fs::canonicalize(p).unwrap_or_else(|_| p.clone()) == canon_path)
    }

    /// If `path` belongs to a Cargo integration test target (`tests/<stem>.rs`,
    /// `tests/<stem>/main.rs`, or a submodule under `tests/<stem>/` when `main.rs` exists),
    /// returns `Some((target_name, mod_prefix))`.
    /// Returns `None` for shared helper modules (e.g. `tests/common/mod.rs`) or non-test files.
    pub fn integration_test_target_and_prefix(&self, path: &Path) -> Option<(String, String)> {
        let tests_dir = self.manifest_dir.join("tests");
        let canon_tests_dir = fs::canonicalize(&tests_dir).unwrap_or_else(|_| tests_dir.clone());
        let rel = path
            .strip_prefix(&canon_tests_dir)
            .or_else(|_| path.strip_prefix(&tests_dir))
            .ok()?;
        let comps: Vec<_> = rel.components().collect();
        if comps.is_empty() {
            return None;
        }
        if comps.len() == 1 {
            let s = comps[0].as_os_str().to_string_lossy();
            let stem = s.strip_suffix(".rs")?;
            return Some((stem.to_string(), String::new()));
        }
        let dir_name = comps[0].as_os_str().to_string_lossy().to_string();
        let has_main = canon_tests_dir.join(&dir_name).join("main.rs").is_file()
            || tests_dir.join(&dir_name).join("main.rs").is_file();
        if !has_main {
            return None;
        }
        let sub_comps = &comps[1..];
        if sub_comps.len() == 1 && sub_comps[0].as_os_str() == "main.rs" {
            return Some((dir_name, String::new()));
        }
        let mut parts = Vec::new();
        for (idx, comp) in sub_comps.iter().enumerate() {
            let s = comp.as_os_str().to_string_lossy();
            if idx + 1 == sub_comps.len() {
                let stem = s.strip_suffix(".rs").unwrap_or(&s);
                if stem != "mod" {
                    parts.push(stem.to_string());
                }
            } else {
                parts.push(s.to_string());
            }
        }
        Some((dir_name, parts.join("::")))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceState {
    pub root: PathBuf,
    pub target_dir: PathBuf,
    pub crates: BTreeMap<String, CrateInfo>,
    pub file_to_crate: BTreeMap<PathBuf, String>,
    pub fingerprints: BTreeMap<PathBuf, FileFingerprint>,
    #[serde(default)]
    pub stamps: BTreeMap<PathBuf, FileStamp>,
    #[serde(default)]
    pub rustc_invocations: BTreeMap<String, CapturedRustc>,
}

#[derive(Deserialize)]
struct CargoMetadata {
    workspace_root: PathBuf,
    target_directory: PathBuf,
    packages: Vec<CargoPackage>,
    workspace_members: Vec<String>,
}

#[derive(Deserialize)]
struct CargoPackage {
    id: String,
    name: String,
    edition: String,
    manifest_path: PathBuf,
    dependencies: Vec<CargoDep>,
    targets: Vec<CargoTarget>,
}

#[derive(Deserialize)]
struct CargoDep {
    name: String,
}

#[derive(Deserialize)]
struct CargoTarget {
    kind: Vec<String>,
    name: String,
    src_path: PathBuf,
}

const CACHEDIR_TAG_CONTENT: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by carnage.\n";

fn resolve_cache_base_dir(
    carnage_cache_dir: Option<&str>,
    xdg_cache_home: Option<&str>,
    home: Option<&str>,
    temp_dir: PathBuf,
) -> PathBuf {
    if let Some(v) = carnage_cache_dir
        && !v.is_empty()
    {
        return PathBuf::from(v);
    }
    if let Some(v) = xdg_cache_home
        && !v.is_empty()
    {
        return PathBuf::from(v).join("carnage");
    }
    if let Some(v) = home
        && !v.is_empty()
    {
        return PathBuf::from(v).join(".cache").join("carnage");
    }
    temp_dir.join("carnage")
}

/// Base directory for all ephemeral carnage caches (`$CARNAGE_CACHE_DIR`,
/// `$XDG_CACHE_HOME/carnage`, `$HOME/.cache/carnage`, or `<temp_dir>/carnage`).
pub fn cache_base_dir() -> PathBuf {
    let carnage_cache_dir = std::env::var("CARNAGE_CACHE_DIR").ok();
    let xdg_cache_home = std::env::var("XDG_CACHE_HOME").ok();
    let home = std::env::var("HOME").ok();
    resolve_cache_base_dir(
        carnage_cache_dir.as_deref(),
        xdg_cache_home.as_deref(),
        home.as_deref(),
        std::env::temp_dir(),
    )
}

/// First 16 hex chars of `blake3(canonical_ws_root)` — shared by `cache_dir`
/// and `daemon::socket_path` so both always agree.
pub fn workspace_hash(ws_root: &Path) -> String {
    let root = fs::canonicalize(ws_root).unwrap_or_else(|_| ws_root.to_path_buf());
    let hash = blake3::hash(root.to_string_lossy().as_bytes()).to_hex();
    hash.as_str()[..16].to_string()
}

/// Out-of-repo per-workspace cache directory (`<cache_base_dir>/<ws-hash>`).
pub fn cache_dir(ws_root: &Path) -> PathBuf {
    cache_base_dir().join(workspace_hash(ws_root))
}

fn ensure_cache_dir_in_base(base: &Path, ws_root: &Path) -> Result<PathBuf, String> {
    let dir = base.join(workspace_hash(ws_root));
    fs::create_dir_all(&dir).map_err(|e| format!("create cache dir {}: {e}", dir.display()))?;

    let tag_path = base.join("CACHEDIR.TAG");
    if !tag_path.exists() {
        let _ = fs::write(&tag_path, CACHEDIR_TAG_CONTENT);
    }
    let no_index = base.join(".metadata_never_index");
    if !no_index.exists() {
        let _ = fs::write(&no_index, b"");
    }

    Ok(dir)
}

/// Ensure both the base cache directory (with `CACHEDIR.TAG` and
/// `.metadata_never_index` markers) and the per-workspace subdir exist.
pub fn ensure_cache_dir(ws_root: &Path) -> Result<PathBuf, String> {
    ensure_cache_dir_in_base(&cache_base_dir(), ws_root)
}

impl WorkspaceState {
    pub fn state_path(root: &Path) -> PathBuf {
        cache_dir(root).join("state.json")
    }

    pub fn capture_dir(root: &Path) -> PathBuf {
        cache_dir(root).join("rustc_args")
    }

    pub fn load_cached(root: &Path) -> Option<Self> {
        let data = fs::read(Self::state_path(root)).ok()?;
        serde_json::from_slice(&data).ok()
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = ensure_cache_dir(&self.root)?;
        let bytes = serde_json::to_vec(self).map_err(|e| format!("serialize state: {e}"))?;
        let tmp_path = dir.join(format!("state.json.tmp.{}", std::process::id()));
        let final_path = dir.join("state.json");
        fs::write(&tmp_path, bytes).map_err(|e| format!("write temp state: {e}"))?;
        fs::rename(&tmp_path, &final_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("rename state: {e}")
        })
    }

    pub fn discover(workspace_dir: &Path) -> Result<Self, String> {
        Self::discover_inner(workspace_dir, true)
    }

    /// Lightweight workspace discovery skipping AST fingerprinting (for `analyze` and `profile`).
    pub fn discover_structure(workspace_dir: &Path) -> Result<Self, String> {
        Self::discover_inner(workspace_dir, false)
    }

    fn discover_inner(workspace_dir: &Path, include_fingerprints: bool) -> Result<Self, String> {
        let out = Command::new("cargo")
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .current_dir(workspace_dir)
            .output()
            .map_err(|e| format!("run cargo metadata: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "cargo metadata failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        let meta: CargoMetadata =
            serde_json::from_slice(&out.stdout).map_err(|e| format!("parse metadata: {e}"))?;

        let member_ids: BTreeSet<&str> =
            meta.workspace_members.iter().map(|s| s.as_str()).collect();
        let mut crates: BTreeMap<String, CrateInfo> = BTreeMap::new();
        let mut ws_names: BTreeSet<String> = BTreeSet::new();

        for pkg in &meta.packages {
            if !member_ids.contains(pkg.id.as_str()) {
                continue;
            }
            ws_names.insert(pkg.name.clone());
        }

        let mut file_to_crate = BTreeMap::new();
        let mut fingerprints = BTreeMap::new();
        let mut stamps = BTreeMap::new();

        for pkg in &meta.packages {
            if !member_ids.contains(pkg.id.as_str()) {
                continue;
            }
            let manifest_dir = pkg
                .manifest_path
                .parent()
                .unwrap_or(&meta.workspace_root)
                .to_path_buf();

            let lib_target = pkg.targets.iter().find(|t| {
                t.kind.iter().any(|k| {
                    matches!(
                        k.as_str(),
                        "lib" | "rlib" | "staticlib" | "cdylib" | "dylib" | "proc-macro"
                    )
                })
            });
            let bin_target = pkg
                .targets
                .iter()
                .find(|t| t.kind.iter().any(|k| k == "bin"));
            let (src_root, lib_name, is_bin_only) = match (lib_target, bin_target) {
                (Some(t), _) => (t.src_path.clone(), t.name.replace('-', "_"), false),
                (None, Some(t)) => (t.src_path.clone(), t.name.replace('-', "_"), true),
                (None, None) => continue,
            };

            let deps: Vec<String> = pkg
                .dependencies
                .iter()
                .filter(|d| ws_names.contains(&d.name))
                .map(|d| d.name.clone())
                .collect();

            let mut rs_files = Vec::new();
            let src_dir = src_root.parent().unwrap_or(&manifest_dir);
            collect_rs_files(src_dir, &mut rs_files)?;
            rs_files.sort();
            rs_files.dedup();

            let mut integration_test_files = Vec::new();
            let tests_dir = manifest_dir.join("tests");
            if tests_dir
                .try_exists()
                .map_err(|e| format!("{}: {e}", tests_dir.display()))?
            {
                collect_rs_files(&tests_dir, &mut integration_test_files)?;
            }
            for t in &pkg.targets {
                if t.kind.iter().any(|k| k == "test") && t.src_path.is_file() {
                    integration_test_files.push(t.src_path.clone());
                }
            }
            integration_test_files.sort();
            integration_test_files.dedup();

            if include_fingerprints {
                for f in rs_files.iter().chain(integration_test_files.iter()) {
                    let canon = fs::canonicalize(f).unwrap_or_else(|_| f.clone());
                    file_to_crate.insert(canon.clone(), pkg.name.clone());
                    if let Some(st) = read_file_stamp(&canon) {
                        stamps.insert(canon.clone(), st);
                    }
                    if let Ok(src) = fs::read_to_string(&canon)
                        && let Ok(fp) = fingerprint_source(&src)
                    {
                        fingerprints.insert(canon, fp);
                    }
                }
            }

            crates.insert(
                pkg.name.clone(),
                CrateInfo {
                    name: pkg.name.clone(),
                    lib_name,
                    edition: pkg.edition.clone(),
                    manifest_dir,
                    src_root,
                    is_bin_only,
                    deps,
                    rdeps: Vec::new(),
                    rs_files,
                    integration_test_files,
                },
            );
        }

        // Populate reverse dependencies
        let dep_edges: Vec<(String, String)> = crates
            .values()
            .flat_map(|c| c.deps.iter().map(move |d| (d.clone(), c.name.clone())))
            .collect();
        for (dep, user) in dep_edges {
            if let Some(info) = crates.get_mut(&dep)
                && !info.rdeps.contains(&user)
            {
                info.rdeps.push(user);
            }
        }

        // Load any captured rustc invocations from `<cache_dir>/rustc_args/`
        let mut rustc_invocations = BTreeMap::new();
        let cap_dir = Self::capture_dir(&meta.workspace_root);
        if let Ok(entries) = fs::read_dir(&cap_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|s| s.to_str()) == Some("json")
                    && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
                    && let Ok(data) = fs::read(&p)
                    && let Ok(cap) = serde_json::from_slice::<CapturedRustc>(&data)
                {
                    rustc_invocations.insert(stem.to_string(), cap);
                }
            }
        }

        Ok(Self {
            root: meta.workspace_root,
            target_dir: meta.target_directory,
            crates,
            file_to_crate,
            fingerprints,
            stamps,
            rustc_invocations,
        })
    }

    pub fn transitive_rdeps(&self, crate_name: &str) -> Vec<String> {
        let mut visited = BTreeSet::new();
        let mut stack = vec![crate_name.to_string()];
        while let Some(curr) = stack.pop() {
            if let Some(info) = self.crates.get(&curr) {
                for rdep in &info.rdeps {
                    if visited.insert(rdep.clone()) {
                        stack.push(rdep.clone());
                    }
                }
            }
        }
        visited.into_iter().collect()
    }

    pub fn transitive_deps(&self, crate_name: &str) -> Vec<String> {
        let mut visited = BTreeSet::new();
        let mut stack = vec![crate_name.to_string()];
        while let Some(curr) = stack.pop() {
            if let Some(info) = self.crates.get(&curr) {
                for dep in &info.deps {
                    if visited.insert(dep.clone()) {
                        stack.push(dep.clone());
                    }
                }
            }
        }
        visited.into_iter().collect()
    }

    /// Look up the primary captured `rustc` invocation for `cinfo`, matching `cinfo.lib_name`
    /// first and falling back to `CARGO_PKG_NAME == cinfo.name`.
    pub fn captured_rustc_for(&self, cinfo: &CrateInfo) -> Option<&CapturedRustc> {
        if let Some(cap) = self.rustc_invocations.get(&cinfo.lib_name) {
            return Some(cap);
        }
        self.rustc_invocations.values().find(|cap| {
            cap.env.get("CARGO_PKG_NAME").map(String::as_str) == Some(cinfo.name.as_str())
        })
    }

    /// Return ALL captured `rustc` invocations for `cinfo` (both `lib` and any `[[bin]]` targets
    /// in the same package) so edits to `src/main.rs` in dual lib+bin crates are always checked.
    pub fn captured_rustc_all_for(&self, cinfo: &CrateInfo) -> Vec<&CapturedRustc> {
        let mut out = Vec::new();
        if let Some(cap) = self.rustc_invocations.get(&cinfo.lib_name) {
            out.push(cap);
        }
        for (k, cap) in &self.rustc_invocations {
            if k != &cinfo.lib_name
                && cap.env.get("CARGO_PKG_NAME").map(String::as_str) == Some(cinfo.name.as_str())
            {
                out.push(cap);
            }
        }
        out
    }
}

pub(crate) fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut entries =
        fs::read_dir(dir).map_err(|e| format!("read directory {}: {e}", dir.display()))?;
    collect_rs_entries(dir, &mut entries, out)
}

fn collect_rs_entries(
    dir: &Path,
    entries: &mut dyn Iterator<Item = std::io::Result<fs::DirEntry>>,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    for entry in entries {
        let p = entry
            .map_err(|e| format!("read entry in {}: {e}", dir.display()))?
            .path();
        if p.metadata()
            .map_err(|e| format!("{}: {e}", p.display()))?
            .is_dir()
        {
            collect_rs_files(&p, out)?;
        } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(p);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_structure_includes_ffi_libraries() {
        let root = std::env::temp_dir().join(format!("carnage-ffi-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = ['ffi', 'dynamic']",
        )
        .unwrap();
        for (name, kind) in [("ffi", "staticlib"), ("dynamic", "cdylib")] {
            let dir = root.join(name);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(
                dir.join("Cargo.toml"),
                format!(
                    "[package]\nname = '{name}'\nversion = '0.1.0'\n[lib]\ncrate-type = ['{kind}']"
                ),
            )
            .unwrap();
            fs::write(dir.join("src/lib.rs"), "").unwrap();
        }
        let state = WorkspaceState::discover_structure(&root);
        fs::remove_dir_all(&root).unwrap();
        let state = state.unwrap();
        for name in ["ffi", "dynamic"] {
            let info = &state.crates[name];
            assert!(!info.is_bin_only);
            assert_eq!(info.src_root, state.root.join(name).join("src/lib.rs"));
            assert!(info.rs_files.contains(&info.src_root));
        }
    }

    #[test]
    fn source_walk_reports_failed_entry() {
        let mut entries = std::iter::once(Err(std::io::Error::other("entry failed")));
        let error =
            collect_rs_entries(Path::new("src"), &mut entries, &mut Vec::new()).unwrap_err();
        assert_eq!(error, "read entry in src: entry failed");
    }

    #[test]
    fn source_walk_reports_unreadable_directory() {
        assert!(collect_rs_files(Path::new(file!()), &mut Vec::new()).is_err());
    }

    #[test]
    fn captured_rustc_for_matches_bin_crate_via_cargo_pkg_name() {
        let mut env = BTreeMap::new();
        env.insert("CARGO_PKG_NAME".into(), "cli".into());
        env.insert("CARGO_PKG_VERSION".into(), "0.1.0".into());

        let mut rustc_invocations = BTreeMap::new();
        rustc_invocations.insert(
            "bazel_rs".into(),
            CapturedRustc {
                rustc: "rustc".into(),
                args: vec!["--crate-name".into(), "bazel_rs".into()],
                env,
                cwd: PathBuf::from("."),
            },
        );

        let state = WorkspaceState {
            root: PathBuf::from("."),
            target_dir: PathBuf::from("target"),
            crates: BTreeMap::new(),
            file_to_crate: BTreeMap::new(),
            fingerprints: BTreeMap::new(),
            stamps: BTreeMap::new(),
            rustc_invocations,
        };

        let cinfo = CrateInfo {
            name: "cli".into(),
            lib_name: "cli".into(),
            edition: "2021".into(),
            manifest_dir: PathBuf::from("crates/cli"),
            src_root: PathBuf::from("crates/cli/src/main.rs"),
            is_bin_only: true,
            deps: Vec::new(),
            rdeps: Vec::new(),
            rs_files: Vec::new(),
            integration_test_files: Vec::new(),
        };

        let cap = state
            .captured_rustc_for(&cinfo)
            .expect("should match via CARGO_PKG_NAME");
        assert_eq!(
            cap.env.get("CARGO_PKG_VERSION").map(String::as_str),
            Some("0.1.0")
        );
    }

    #[test]
    fn resolve_cache_base_dir_precedence() {
        let tmp = PathBuf::from("/tmp/fallback");
        assert_eq!(
            resolve_cache_base_dir(Some("/custom"), Some("/xdg"), Some("/home/u"), tmp.clone()),
            PathBuf::from("/custom")
        );
        assert_eq!(
            resolve_cache_base_dir(Some(""), Some("/xdg"), Some("/home/u"), tmp.clone()),
            PathBuf::from("/xdg/carnage")
        );
        assert_eq!(
            resolve_cache_base_dir(None, Some(""), Some("/home/u"), tmp.clone()),
            PathBuf::from("/home/u/.cache/carnage")
        );
        assert_eq!(
            resolve_cache_base_dir(None, None, Some(""), tmp.clone()),
            PathBuf::from("/tmp/fallback/carnage")
        );
        assert_eq!(
            resolve_cache_base_dir(None, None, None, tmp),
            PathBuf::from("/tmp/fallback/carnage")
        );
    }

    #[test]
    #[allow(clippy::disallowed_types)]
    fn ensure_cache_dir_creates_markers_and_matches_socket_hash() {
        let uniq = format!(
            "carnage-cache-marker-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let base = std::env::temp_dir().join(&uniq).join("cache-base");
        let ws = std::env::temp_dir().join(&uniq).join("ws");
        fs::create_dir_all(&ws).unwrap();

        let ws_cache = ensure_cache_dir_in_base(&base, &ws).unwrap();
        assert!(ws_cache.is_dir());

        let tag_path = base.join("CACHEDIR.TAG");
        assert!(tag_path.is_file());
        let tag_contents = fs::read_to_string(&tag_path).unwrap();
        assert_eq!(tag_contents, CACHEDIR_TAG_CONTENT);

        let no_index = base.join(".metadata_never_index");
        assert!(no_index.is_file());
        assert_eq!(fs::read(&no_index).unwrap(), b"");

        // Verify socket_path and cache_dir agree on the exact same 16-hex workspace hash.
        let hash = workspace_hash(&ws);
        assert_eq!(hash.len(), 16);
        assert_eq!(
            ws_cache.file_name().and_then(|s| s.to_str()),
            Some(hash.as_str())
        );
        let sock = crate::daemon::socket_path(&ws);
        assert_eq!(
            sock.file_name().and_then(|s| s.to_str()),
            Some(format!("carnage-{hash}.sock").as_str())
        );

        // Also exercise public ensure_cache_dir directly and verify markers in the real base dir.
        let real_ws_cache = ensure_cache_dir(&ws).unwrap();
        assert!(real_ws_cache.is_dir());
        assert!(cache_base_dir().join("CACHEDIR.TAG").is_file());
        assert!(cache_base_dir().join(".metadata_never_index").is_file());
        assert!(!ws.join(".carnage").exists());

        let _ = fs::remove_dir_all(&real_ws_cache);
        let _ = fs::remove_dir_all(std::env::temp_dir().join(&uniq));
    }

    #[test]
    #[allow(clippy::disallowed_types)]
    fn workspace_state_save_is_atomic_and_leaves_no_tmp_files() {
        let uniq = format!(
            "carnage-atomic-save-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let ws = std::env::temp_dir().join(&uniq);
        fs::create_dir_all(&ws).unwrap();

        let state = WorkspaceState {
            root: ws.clone(),
            target_dir: ws.join("target"),
            crates: BTreeMap::new(),
            file_to_crate: BTreeMap::new(),
            fingerprints: BTreeMap::new(),
            stamps: BTreeMap::new(),
            rustc_invocations: BTreeMap::new(),
        };

        state.save().unwrap();
        let dir = cache_dir(&ws);
        assert!(dir.join("state.json").is_file());
        assert!(!ws.join(".carnage").exists());

        // Ensure no leftover `.tmp` files exist in the cache dir.
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| name.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");

        // Round-trip load succeeds.
        let loaded = WorkspaceState::load_cached(&ws).expect("should load saved state");
        assert_eq!(loaded.root, ws);

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&ws);
    }
}
