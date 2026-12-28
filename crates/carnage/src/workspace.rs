use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;
use serde::{Deserialize, Serialize};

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

impl WorkspaceState {
    pub fn state_path(root: &Path) -> PathBuf {
        root.join(".carnage").join("state.json")
    }

    pub fn capture_dir(root: &Path) -> PathBuf {
        root.join(".carnage").join("rustc_args")
    }

    pub fn load_cached(root: &Path) -> Option<Self> {
        let data = fs::read(Self::state_path(root)).ok()?;
        serde_json::from_slice(&data).ok()
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = self.root.join(".carnage");
        fs::create_dir_all(&dir).map_err(|e| format!("create .carnage dir: {e}"))?;
        let bytes = serde_json::to_vec(self).map_err(|e| format!("serialize state: {e}"))?;
        fs::write(Self::state_path(&self.root), bytes).map_err(|e| format!("write state: {e}"))
    }

    pub fn discover(workspace_dir: &Path) -> Result<Self, String> {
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

        let member_ids: BTreeSet<&str> = meta.workspace_members.iter().map(|s| s.as_str()).collect();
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

            let lib_target = pkg
                .targets
                .iter()
                .find(|t| t.kind.iter().any(|k| k == "lib" || k == "rlib" || k == "proc-macro"));
            let bin_target = pkg.targets.iter().find(|t| t.kind.iter().any(|k| k == "bin"));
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
            collect_rs_files(src_dir, &mut rs_files);
            rs_files.sort();
            rs_files.dedup();

            for f in &rs_files {
                let canon = fs::canonicalize(f).unwrap_or_else(|_| f.clone());
                file_to_crate.insert(canon.clone(), pkg.name.clone());
                if let Some(st) = read_file_stamp(&canon) {
                    stamps.insert(canon.clone(), st);
                }
                if let Ok(src) = fs::read_to_string(&canon)
                    && let Ok(fp) = fingerprint_source(&src) {
                        fingerprints.insert(canon, fp);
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
                && !info.rdeps.contains(&user) {
                    info.rdeps.push(user);
                }
        }

        // Load any captured rustc invocations from `.carnage/rustc_args/`
        let mut rustc_invocations = BTreeMap::new();
        let cap_dir = Self::capture_dir(&meta.workspace_root);
        if let Ok(entries) = fs::read_dir(&cap_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|s| s.to_str()) == Some("json")
                    && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
                        && let Ok(data) = fs::read(&p)
                            && let Ok(cap) = serde_json::from_slice::<CapturedRustc>(&data) {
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
        self.rustc_invocations
            .values()
            .find(|cap| cap.env.get("CARGO_PKG_NAME").map(String::as_str) == Some(cinfo.name.as_str()))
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

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_rs_files(&p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        };

        let cap = state.captured_rustc_for(&cinfo).expect("should match via CARGO_PKG_NAME");
        assert_eq!(cap.env.get("CARGO_PKG_VERSION").map(String::as_str), Some("0.1.0"));
    }
}
