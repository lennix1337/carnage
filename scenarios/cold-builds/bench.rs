//! Standalone std-only benchmark timing cold `cargo check` and `cargo test`
//! builds using a fresh temporary `--target-dir` on every iteration.
//!
//! Usage:
//!   rustc --edition 2021 --crate-type bin scenarios/cold-builds/bench.rs -o /tmp/bench_cold
//!   /tmp/bench_cold [runs] [package] [manifest_path]
//!
//! Defaults: runs=3, current directory Cargo workspace (no -p or --manifest-path)

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| format!("clock error: {e}"))?
            .as_nanos();
        let pid = std::process::id();
        let path = env::temp_dir().join(format!("{prefix}-{pid}-{nanos}"));
        fs::create_dir_all(&path)
            .map_err(|e| format!("failed to create temp dir {}: {e}", path.display()))?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn time_cargo(args: &[String], target_dir: &Path) -> Result<f64, String> {
    let mut cmd = Command::new("cargo");
    cmd.args(args)
        .arg("--target-dir")
        .arg(target_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let t0 = Instant::now();
    let status = cmd
        .status()
        .map_err(|e| format!("failed to spawn cargo: {e}"))?;
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    if !status.success() {
        return Err(format!("cargo {:?} exited with {status}", args));
    }
    Ok(ms)
}

fn run_bench(label: &str, base_args: &[String], runs: usize) -> Result<(), String> {
    let mut times = Vec::with_capacity(runs);
    for i in 0..runs {
        let tmp = TempDir::new(&format!("cold-build-{label}-{i}"))?;
        let ms = time_cargo(base_args, tmp.path())?;
        times.push(ms);
    }
    times.sort_by(|a, b| a.total_cmp(b));
    let p50 = percentile(&times, 0.50);
    let min = times.first().copied().unwrap_or(0.0);
    let max = times.last().copied().unwrap_or(0.0);
    println!(
        "  {label:<12} p50: {p50:7.2} ms  (min: {min:7.2} ms, max: {max:7.2} ms, n={runs})"
    );
    Ok(())
}

fn build_args(subcmd: &str, manifest: Option<&str>, package: Option<&str>) -> Vec<String> {
    let mut args = vec![subcmd.to_string()];
    if let Some(m) = manifest {
        args.push("--manifest-path".to_string());
        args.push(m.to_string());
    }
    if let Some(p) = package {
        args.push("-p".to_string());
        args.push(p.to_string());
    }
    args
}

fn main() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let runs: usize = args
        .first()
        .map(|s| s.parse::<usize>().map_err(|e| format!("invalid runs '{s}': {e}")))
        .transpose()?
        .unwrap_or(3);
    if runs == 0 {
        return Err("runs must be >= 1".to_string());
    }

    let package = args.get(1).map(String::as_str);
    let manifest = args.get(2).map(String::as_str);

    let check_args = build_args("check", manifest, package);
    let test_args = build_args("test", manifest, package);

    println!("Cold build benchmark (fresh --target-dir per run):");
    run_bench("cargo check", &check_args, runs)?;
    run_bench("cargo test", &test_args, runs)?;
    Ok(())
}
