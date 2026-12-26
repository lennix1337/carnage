use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;
use serde::{Deserialize, Serialize};

use crate::gate::{GateDecision, evaluate_gate, fingerprint_source};
use crate::workspace::{CrateInfo, WorkspaceState};

#[derive(Debug, Serialize, Deserialize)]
pub struct CheckReport {
    pub mode: String,
    pub elapsed_ms: f64,
    pub gate_ms: f64,
    pub rustc_ms: f64,
    pub edited_crates: Vec<String>,
    pub skipped_rdeps: Vec<String>,
    pub changed_fns: Vec<String>,
    pub fallback_reason: Option<String>,
    pub ok: bool,
    pub stderr: String,
}

/// Run T1 body-only interface hash gate + isolated rustc metadata check (or full fallback).
pub fn run_check(workspace_dir: &Path) -> Result<CheckReport, String> {
    let total_t0 = Instant::now();
    let root = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());

    let Some(mut state) = WorkspaceState::load_cached(&root) else {
        return cold_full_check(&root, "cold cache (no .brs/state.json)", total_t0);
    };

    let gate_t0 = Instant::now();
    let mut edited_crates = Vec::new();
    let mut changed_fns = Vec::new();
    let mut updated_fps = Vec::new();

    for (path, crate_name) in &state.file_to_crate {
        let Ok(src) = fs::read_to_string(path) else {
            return cold_full_check(&root, &format!("file removed or unreadable: {}", path.display()), total_t0);
        };
        let curr_fp = match fingerprint_source(&src) {
            Ok(fp) => fp,
            Err(e) => {
                // Syntax error: run single-crate rustc or full fallback to surface exact rustc diagnostic (fail-closed!)
                return cold_full_check(&root, &format!("parse error in {}: {e}", path.display()), total_t0);
            }
        };
        let Some(prev_fp) = state.fingerprints.get(path) else {
            return cold_full_check(&root, "new file missing fingerprint", total_t0);
        };
        match evaluate_gate(prev_fp, &curr_fp) {
            GateDecision::NoChange => {}
            GateDecision::BodyOnly { changed_fns: fns } => {
                if !edited_crates.contains(crate_name) {
                    edited_crates.push(crate_name.clone());
                }
                for f in fns {
                    changed_fns.push(format!("{crate_name}::{f}"));
                }
                updated_fps.push((path.clone(), curr_fp));
            }
            GateDecision::Fallback { reason } => {
                return cold_full_check(&root, &reason, total_t0);
            }
        }
    }
    let gate_ms = gate_t0.elapsed().as_secs_f64() * 1000.0;

    if edited_crates.is_empty() {
        return Ok(CheckReport {
            mode: "no-change".into(),
            elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            gate_ms,
            rustc_ms: 0.0,
            edited_crates,
            skipped_rdeps: Vec::new(),
            changed_fns,
            fallback_reason: None,
            ok: true,
            stderr: String::new(),
        });
    }

    // Body-only fast path: type-check & borrow-check ONLY the edited crate(s) via direct rustc --emit=metadata
    // writing to a scratch .rmeta inside .brs/ so downstream crate fingerprints in target/ are NEVER invalidated.
    let rustc_t0 = Instant::now();
    let scratch_dir = state.root.join(".brs").join("scratch");
    fs::create_dir_all(&scratch_dir).map_err(|e| format!("create scratch dir: {e}"))?;

    let mut skipped_rdeps = Vec::new();
    for cname in &edited_crates {
        let Some(cinfo) = state.crates.get(cname) else {
            return cold_full_check(&root, "unknown crate in state", total_t0);
        };
        for rdep in state.transitive_rdeps(cname) {
            if !edited_crates.contains(&rdep) && !skipped_rdeps.contains(&rdep) {
                skipped_rdeps.push(rdep);
            }
        }
        let (ok, stderr) = run_direct_rustc_check(&state, cinfo, &scratch_dir)?;
        if !ok {
            // Do NOT update cached fingerprints on failed check!
            return Ok(CheckReport {
                mode: "body-only-error".into(),
                elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                gate_ms,
                rustc_ms: rustc_t0.elapsed().as_secs_f64() * 1000.0,
                edited_crates,
                skipped_rdeps,
                changed_fns,
                fallback_reason: None,
                ok: false,
                stderr,
            });
        }
    }
    let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;

    // Persist updated body hashes only after rustc succeeded.
    for (p, fp) in updated_fps {
        state.fingerprints.insert(p, fp);
    }
    state.save()?;

    Ok(CheckReport {
        mode: "body-only".into(),
        elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
        gate_ms,
        rustc_ms,
        edited_crates,
        skipped_rdeps,
        changed_fns,
        fallback_reason: None,
        ok: true,
        stderr: String::new(),
    })
}

pub fn run_direct_rustc_check(
    state: &WorkspaceState,
    cinfo: &CrateInfo,
    scratch_dir: &Path,
) -> Result<(bool, String), String> {
    let deps_dir = state.target_dir.join("debug").join("deps");
    let mut cmd = Command::new("rustc");
    cmd.arg("--crate-name")
        .arg(&cinfo.lib_name)
        .arg("--edition")
        .arg(&cinfo.edition)
        .arg(&cinfo.src_root)
        .arg("--crate-type")
        .arg(if cinfo.is_bin_only { "bin" } else { "lib" })
        .arg("--emit=metadata")
        .arg("-o")
        .arg(scratch_dir.join(format!("lib{}.rmeta", cinfo.lib_name)));

    if deps_dir.exists() {
        cmd.arg("-L").arg(format!("dependency={}", deps_dir.display()));
    }

    // Wire workspace --extern deps from target/debug/deps/lib<dep>-*.rmeta or .rlib
    for dep_name in &cinfo.deps {
        if let Some(dep_info) = state.crates.get(dep_name) {
            if let Some(artifact) = find_dep_artifact(&deps_dir, &dep_info.lib_name) {
                cmd.arg("--extern")
                    .arg(format!("{}={}", dep_info.lib_name, artifact.display()));
            }
        }
    }

    let out = cmd
        .current_dir(&state.root)
        .output()
        .map_err(|e| format!("spawn rustc: {e}"))?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

fn find_dep_artifact(deps_dir: &Path, lib_name: &str) -> Option<PathBuf> {
    let prefix = format!("lib{lib_name}-");
    let entries = fs::read_dir(deps_dir).ok()?;
    let mut best: Option<PathBuf> = None;
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if fname.starts_with(&prefix) && (fname.ends_with(".rmeta") || fname.ends_with(".rlib")) {
            // Prefer .rmeta if both exist
            if fname.ends_with(".rmeta") {
                return Some(p);
            }
            best = Some(p);
        }
    }
    best
}

fn cold_full_check(
    root: &Path,
    reason: &str,
    total_t0: Instant,
) -> Result<CheckReport, String> {
    let rustc_t0 = Instant::now();
    let out = Command::new("cargo")
        .args(["check", "--workspace"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("run cargo check: {e}"))?;
    let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;
    let ok = out.status.success();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();

    if ok {
        let state = WorkspaceState::discover(root)?;
        state.save()?;
    }

    Ok(CheckReport {
        mode: "fallback-full".into(),
        elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
        gate_ms: 0.0,
        rustc_ms,
        edited_crates: Vec::new(),
        skipped_rdeps: Vec::new(),
        changed_fns: Vec::new(),
        fallback_reason: Some(reason.to_string()),
        ok,
        stderr,
    })
}
