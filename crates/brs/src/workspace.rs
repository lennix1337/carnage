use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use serde::{Deserialize, Serialize};

use crate::gate::{FileFingerprint, fingerprint_source};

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
        root.join(".brs").join("state.json")
    }

    pub fn load_cached(root: &Path) -> Option<Self> {
        let data = fs::read(Self::state_path(root)).ok()?;
        serde_json::from_slice(&data).ok()
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = self.root.join(".brs");
        fs::create_dir_all(&dir).map_err(|e| format!("create .brs dir: {e}"))?;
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
                .find(|t| t.kind.iter().any(|k| k == "lib" || k == "rlib"));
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
            collect_rs_files(&manifest_dir.join("src"), &mut rs_files);
            rs_files.sort();

            for f in &rs_files {
                let canon = fs::canonicalize(f).unwrap_or_else(|_| f.clone());
                file_to_crate.insert(canon.clone(), pkg.name.clone());
                if let Ok(src) = fs::read_to_string(&canon) {
                    if let Ok(fp) = fingerprint_source(&src) {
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
                },
            );
        }

        // Populate reverse dependencies
        let dep_edges: Vec<(String, String)> = crates
            .values()
            .flat_map(|c| c.deps.iter().map(move |d| (d.clone(), c.name.clone())))
            .collect();
        for (dep, user) in dep_edges {
            if let Some(info) = crates.get_mut(&dep) {
                if !info.rdeps.contains(&user) {
                    info.rdeps.push(user);
                }
            }
        }

        Ok(Self {
            root: meta.workspace_root,
            target_dir: meta.target_directory,
            crates,
            file_to_crate,
            fingerprints,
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
