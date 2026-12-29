use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;
use serde::{Deserialize, Serialize};

use crate::gate::{GateDecision, evaluate_gate, fingerprint_source};
use crate::workspace::{
    CapturedRustc, CrateInfo, WorkspaceState, ensure_cache_dir, read_file_stamp,
};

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

/// Transparent `RUSTC_WORKSPACE_WRAPPER` entrypoint used when `CARNAGE_CAPTURE_DIR` or
/// `CARNAGE_SHADOW_CFG_TEST` is set.
pub fn maybe_run_rustc_wrapper() -> Option<ExitCode> {
    if env::var_os("CARNAGE_SHADOW_CFG_TEST").is_some() {
        let args: Vec<String> = env::args().collect();
        if args.len() < 2 {
            return Some(ExitCode::from(2));
        }
        let real_rustc = &args[1];
        let rustc_args = &args[2..];
        let is_probe = rustc_args
            .iter()
            .any(|a| a == "-vV" || a.starts_with("--print"));
        let is_build_script =
            extract_flag_value(rustc_args, "--crate-name").as_deref() == Some("build_script_build");
        let mut cmd = Command::new(real_rustc);
        cmd.args(rustc_args);
        if !is_probe && !is_build_script {
            cmd.args(["--cfg", "test"]);
        }
        let status = match cmd.status() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("carnage shadow wrapper failed to spawn {real_rustc}: {e}");
                return Some(ExitCode::from(1));
            }
        };
        return Some(ExitCode::from(status.code().unwrap_or(1) as u8));
    }

    let capture_dir = env::var_os("CARNAGE_CAPTURE_DIR")?;
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        return Some(ExitCode::from(2));
    }
    let real_rustc = &args[1];
    let rustc_args = &args[2..];

    // Record real crate builds (skip probe calls like -vV, --print, or build_script_build)
    let is_probe = rustc_args
        .iter()
        .any(|a| a == "-vV" || a.starts_with("--print"));
    if !is_probe
        && let Some(crate_name) = extract_flag_value(rustc_args, "--crate-name") {
            let is_build_script = crate_name == "build_script_build";
            let is_test = rustc_args.iter().any(|a| a == "--test");
            if !is_build_script && !is_test {
                let mut captured_env = BTreeMap::new();
                for (k, v) in env::vars() {
                    if k.starts_with("CARGO_") || k == "OUT_DIR" || k == "OPT_LEVEL" || k == "PROFILE" || k == "TARGET" || k == "HOST" {
                        captured_env.insert(k, v);
                    }
                }
                let cap = CapturedRustc {
                    rustc: real_rustc.clone(),
                    args: rustc_args.to_vec(),
                    env: captured_env,
                    cwd: env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                };
                let cap_path = PathBuf::from(&capture_dir).join(format!("{crate_name}.json"));
                let _ = fs::create_dir_all(&capture_dir);
                if let Ok(bytes) = serde_json::to_vec(&cap) {
                    let _ = fs::write(cap_path, bytes);
                }
            }
        }

    let status = Command::new(real_rustc)
        .args(rustc_args)
        .env_remove("CARNAGE_CAPTURE_DIR")
        .status();
    match status {
        Ok(s) => Some(ExitCode::from(s.code().unwrap_or(1) as u8)),
        Err(e) => {
            eprintln!("carnage rustc wrapper failed to exec {real_rustc}: {e}");
            Some(ExitCode::from(1))
        }
    }
}

fn extract_flag_value(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        i += 1;
    }
    None
}

/// Detect whether Cargo should be invoked with `--locked` / `--offline`.
pub fn cargo_lock_offline_flags(root: &Path) -> Vec<&'static str> {
    let mut flags = Vec::new();
    if root.join("Cargo.lock").exists() {
        flags.push("--locked");
    }
    if let Ok(cfg) = fs::read_to_string(root.join(".cargo").join("config.toml"))
        && (cfg.contains("offline = true") || cfg.contains("vendored-sources")) {
            flags.push("--offline");
        }
    flags
}

/// Run `cargo check --workspace` with `RUSTC_WORKSPACE_WRAPPER=carnage` so exact rustc args are captured.
/// Uses an isolated `CARGO_TARGET_DIR` (`<cache_dir>/capture-target`) so wrapped `check` never thrashes
/// the user's main `target/` fingerprints used by `cargo test` / `cargo build`.
pub fn run_cargo_check_with_capture(root: &Path) -> Result<(bool, String), String> {
    run_cargo_check_with_capture_with_color(root, false)
}

pub fn run_cargo_check_with_capture_with_color(
    root: &Path,
    color: bool,
) -> Result<(bool, String), String> {
    let cache = ensure_cache_dir(root)?;
    let cap_dir = WorkspaceState::capture_dir(root);
    fs::create_dir_all(&cap_dir).map_err(|e| format!("create capture dir: {e}"))?;
    let capture_target = cache.join("capture-target");
    let exe = env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut cmd = Command::new("cargo");
    cmd.arg("check");
    if let Ok(pkg) = env::var("CARNAGE_PACKAGE")
        && !pkg.is_empty()
    {
        cmd.args(["-p", &pkg]);
    } else {
        let is_member_only = fs::read_to_string(root.join("Cargo.toml"))
            .is_ok_and(|s| s.contains("[package]") && !s.contains("[workspace]"));
        if !is_member_only {
            cmd.arg("--workspace");
        }
    }
    for flag in cargo_lock_offline_flags(root) {
        cmd.arg(flag);
    }
    if color {
        cmd.arg("--color=always");
    }
    let out = cmd
        .current_dir(root)
        .env("CARGO_TARGET_DIR", &capture_target)
        .env("RUSTC_WRAPPER", "")
        .env("CARGO_BUILD_RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", &exe)
        .env("CARNAGE_CAPTURE_DIR", &cap_dir)
        .output()
        .map_err(|e| format!("run cargo check: {e}"))?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// Run T1 body-only interface hash gate + isolated rustc metadata check (or full fallback).
pub fn run_check(workspace_dir: &Path) -> Result<CheckReport, String> {
    run_check_with_color(workspace_dir, false)
}

pub fn run_check_with_color(workspace_dir: &Path, color: bool) -> Result<CheckReport, String> {
    let total_t0 = Instant::now();
    let root = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());

    let Some(mut state) = WorkspaceState::load_cached(&root) else {
        return cold_full_check(&root, "cold cache (no cached state.json)", total_t0, color);
    };

    let gate_t0 = Instant::now();
    let mut edited_crates = Vec::new();
    let mut changed_fns = Vec::new();
    let mut has_body_edits = false;
    let mut has_test_edits = false;
    let mut updated_fps = Vec::new();

    for (path, crate_name) in &state.file_to_crate {
        let Some(new_stamp) = read_file_stamp(path) else {
            return cold_full_check(
                &root,
                &format!("file removed or unreadable: {}", path.display()),
                total_t0,
                color,
            );
        };
        if state.stamps.get(path) == Some(&new_stamp) {
            continue;
        }
        let Ok(src) = fs::read_to_string(path) else {
            return cold_full_check(
                &root,
                &format!("file unreadable: {}", path.display()),
                total_t0,
                color,
            );
        };
        let curr_fp = match fingerprint_source(&src) {
            Ok(fp) => fp,
            Err(e) => {
                return cold_full_check(
                    &root,
                    &format!("parse error in {}: {e}", path.display()),
                    total_t0,
                    color,
                );
            }
        };
        let Some(prev_fp) = state.fingerprints.get(path) else {
            return cold_full_check(&root, "new file missing fingerprint", total_t0, color);
        };
        match evaluate_gate(prev_fp, &curr_fp) {
            GateDecision::NoChange => {
                updated_fps.push((path.clone(), curr_fp, new_stamp));
            }
            GateDecision::BodyOnly { changed_fns: fns } => {
                has_body_edits = true;
                if !edited_crates.contains(crate_name) {
                    edited_crates.push(crate_name.clone());
                }
                for f in fns {
                    changed_fns.push(format!("{crate_name}::{f}"));
                }
                updated_fps.push((path.clone(), curr_fp, new_stamp));
            }
            GateDecision::TestOnly {
                changed_tests: tests,
            } => {
                has_test_edits = true;
                if !edited_crates.contains(crate_name) {
                    edited_crates.push(crate_name.clone());
                }
                for t in tests {
                    changed_fns.push(format!("{crate_name}::{t}"));
                }
                updated_fps.push((path.clone(), curr_fp, new_stamp));
            }
            GateDecision::Fallback { reason } => {
                return cold_full_check(&root, &reason, total_t0, color);
            }
        }
    }
    let gate_ms = gate_t0.elapsed().as_secs_f64() * 1000.0;

    if edited_crates.is_empty() {
        for (p, fp, st) in updated_fps {
            state.fingerprints.insert(p.clone(), fp);
            state.stamps.insert(p, st);
        }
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

    let rustc_t0 = Instant::now();
    let scratch_dir = ensure_cache_dir(&state.root)?.join("scratch");
    fs::create_dir_all(&scratch_dir).map_err(|e| format!("create scratch dir: {e}"))?;

    let mut skipped_rdeps = Vec::new();
    let mut combined_stderr = String::new();
    for cname in &edited_crates {
        let Some(cinfo) = state.crates.get(cname) else {
            return cold_full_check(&root, "unknown crate in state", total_t0, color);
        };
        for rdep in state.transitive_rdeps(cname) {
            if !edited_crates.contains(&rdep) && !skipped_rdeps.contains(&rdep) {
                skipped_rdeps.push(rdep);
            }
        }
        let (ok, stderr) =
            run_direct_rustc_check_with_color(&state, cinfo, &scratch_dir, color)?;
        combined_stderr.push_str(&stderr);
        if !ok {
            return Ok(CheckReport {
                mode: if has_test_edits && !has_body_edits {
                    "test-only-error".into()
                } else {
                    "body-only-error".into()
                },
                elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                gate_ms,
                rustc_ms: rustc_t0.elapsed().as_secs_f64() * 1000.0,
                edited_crates,
                skipped_rdeps,
                changed_fns,
                fallback_reason: None,
                ok: false,
                stderr: combined_stderr,
            });
        }
    }
    let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;

    for (p, fp, st) in updated_fps {
        state.fingerprints.insert(p.clone(), fp);
        state.stamps.insert(p, st);
    }
    state.save()?;

    Ok(CheckReport {
        mode: if has_test_edits && !has_body_edits {
            "test-only".into()
        } else {
            "body-only".into()
        },
        elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
        gate_ms,
        rustc_ms,
        edited_crates,
        skipped_rdeps,
        changed_fns,
        fallback_reason: None,
        ok: true,
        stderr: combined_stderr,
    })
}

pub fn run_direct_rustc_check(
    state: &WorkspaceState,
    cinfo: &CrateInfo,
    scratch_dir: &Path,
) -> Result<(bool, String), String> {
    run_direct_rustc_check_with_color(state, cinfo, scratch_dir, false)
}

pub fn run_direct_rustc_check_with_color(
    state: &WorkspaceState,
    cinfo: &CrateInfo,
    scratch_dir: &Path,
    color: bool,
) -> Result<(bool, String), String> {
    let caps = state.captured_rustc_all_for(cinfo);
    if !caps.is_empty() {
        let mut combined_stderr = String::new();
        for (idx, cap) in caps.into_iter().enumerate() {
            let mut cmd = Command::new(&cap.rustc);
            let mut i = 0;
            while i < cap.args.len() {
                let a = &cap.args[i];
                if a == "--out-dir" || a == "-o" || a == "--color" {
                    i += 2;
                    continue;
                }
                if a == "-C"
                    && let Some(next) = cap.args.get(i + 1)
                        && (next.starts_with("incremental=") || next.starts_with("extra-filename=")) {
                            i += 2;
                            continue;
                        }
                if a.starts_with("--emit=")
                    || a.starts_with("--error-format=")
                    || a.starts_with("--json=")
                    || a.starts_with("--color=")
                    || a.starts_with("-Cincremental=")
                    || a.starts_with("-Cextra-filename=")
                {
                    i += 1;
                    continue;
                }
                cmd.arg(a);
                i += 1;
            }
            let incr_dir = scratch_dir.join("incr").join(format!("{}_{idx}", cinfo.lib_name));
            let _ = fs::create_dir_all(&incr_dir);
            cmd.arg("--emit=metadata")
                .arg(if color {
                    "--color=always"
                } else {
                    "--color=never"
                })
                .arg("-C")
                .arg(format!("incremental={}", incr_dir.display()))
                .arg("-o")
                .arg(scratch_dir.join(format!("lib{}_{idx}.rmeta", cinfo.lib_name)))
                .current_dir(&cap.cwd)
                .env_remove("CARNAGE_CAPTURE_DIR");
            for (k, v) in &cap.env {
                cmd.env(k, v);
            }
            let out = cmd.output().map_err(|e| format!("spawn captured rustc: {e}"))?;
            combined_stderr.push_str(&String::from_utf8_lossy(&out.stderr));
            if !out.status.success() {
                return Ok((false, combined_stderr));
            }
        }
        return Ok((true, combined_stderr));
    }

    // Fallback simple invocation when no captured args exist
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
        .arg(if color {
            "--color=always"
        } else {
            "--color=never"
        })
        .arg("-o")
        .arg(scratch_dir.join(format!("lib{}.rmeta", cinfo.lib_name)));

    if deps_dir.exists() {
        cmd.arg("-L").arg(format!("dependency={}", deps_dir.display()));
    }

    for dep_name in &cinfo.deps {
        if let Some(dep_info) = state.crates.get(dep_name)
            && let Some(artifact) = find_dep_artifact(&deps_dir, &dep_info.lib_name) {
                cmd.arg("--extern")
                    .arg(format!("{}={}", dep_info.lib_name, artifact.display()));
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
    color: bool,
) -> Result<CheckReport, String> {
    let rustc_t0 = Instant::now();
    let (ok, stderr) = run_cargo_check_with_capture_with_color(root, color)?;
    let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;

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
