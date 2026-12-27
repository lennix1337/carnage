//! Standalone std-only Rust benchmark and anti-troll logic-bug verifier for
//! warm 1-line `fn` body edits in `fixtures/bench-ws`:
//!   rustc --edition 2021 --crate-type bin scenarios/warm-test-fn-body/bench.rs -o /tmp/bench_warm_test
//!   /tmp/bench_warm_test [iterations]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

struct RestoreGuard {
    path: PathBuf,
    original: String,
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        let _ = fs::write(&self.path, &self.original);
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn run_status(cmd: &mut Command) -> Result<(bool, f64), String> {
    let t0 = Instant::now();
    let status = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("failed to spawn command: {e}"))?;
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok((status.success(), ms))
}

fn time_cmd(cmd: &mut Command) -> Result<f64, String> {
    let (ok, ms) = run_status(cmd)?;
    if !ok {
        return Err("command exited non-zero".to_string());
    }
    Ok(ms)
}

fn find_repo_root() -> Result<PathBuf, String> {
    let mut cur = env::current_dir().map_err(|e| e.to_string())?;
    loop {
        if cur.join("fixtures/bench-ws/Cargo.toml").exists() {
            return Ok(cur);
        }
        if !cur.pop() {
            return Err("could not locate repo root containing fixtures/bench-ws/Cargo.toml".to_string());
        }
    }
}

fn find_brs(root: &Path) -> PathBuf {
    let release = root.join("target/release/carnage");
    if release.exists() {
        return release;
    }
    let debug = root.join("target/debug/carnage");
    if debug.exists() {
        return debug;
    }
    PathBuf::from("carnage")
}

fn must_replace(orig: &str, needle: &str, replacement: &str) -> Result<String, String> {
    if !orig.contains(needle) {
        return Err(format!("mutation needle not found: {needle:?}"));
    }
    let out = orig.replacen(needle, replacement, 1);
    if out == orig {
        return Err(format!("mutation was a no-op for needle: {needle:?}"));
    }
    Ok(out)
}

fn run_bench(n: usize) -> Result<(), String> {
    let root = find_repo_root()?;
    let ws = root.join("fixtures/bench-ws");
    let target = ws.join("crates/bench-core/src/lib.rs");
    let orig = fs::read_to_string(&target).map_err(|e| e.to_string())?;
    let _guard = RestoreGuard {
        path: target.clone(),
        original: orig.clone(),
    };
    let carnage = find_brs(&root);
    let needle = "base.wrapping_add(1)";

    // Warmup cargo test
    time_cmd(
        Command::new("cargo")
            .args(["test", "--workspace"])
            .current_dir(&ws),
    )?;

    let mut cargo_times = Vec::with_capacity(n);
    for i in 0..n {
        let rep = format!("base.wrapping_add({} - {})", i + 1, i);
        let mutated = must_replace(&orig, needle, &rep)?;
        fs::write(&target, &mutated).map_err(|e| e.to_string())?;
        cargo_times.push(time_cmd(
            Command::new("cargo")
                .args(["test", "--workspace"])
                .current_dir(&ws),
        )?);
    }
    fs::write(&target, &orig).map_err(|e| e.to_string())?;
    cargo_times.sort_by(|a, b| a.total_cmp(b));

    // Warmup carnage test
    time_cmd(Command::new(&carnage).arg("test").arg("-w").arg(&ws))?;

    let mut brs_times = Vec::with_capacity(n);
    for i in 0..n {
        let rep = format!("base.wrapping_add({} - {})", i + 101, i + 100);
        let mutated = must_replace(&orig, needle, &rep)?;
        fs::write(&target, &mutated).map_err(|e| e.to_string())?;
        brs_times.push(time_cmd(
            Command::new(&carnage).arg("test").arg("-w").arg(&ws),
        )?);
    }
    fs::write(&target, &orig).map_err(|e| e.to_string())?;
    brs_times.sort_by(|a, b| a.total_cmp(b));

    // Anti-troll fault injection: break compute_score_inner and assert carnage test fails.
    let broken = must_replace(&orig, needle, "base.wrapping_add(999)")?;
    fs::write(&target, &broken).map_err(|e| e.to_string())?;
    let (broken_ok, _) = run_status(Command::new(&carnage).arg("test").arg("-w").arg(&ws))?;
    fs::write(&target, &orig).map_err(|e| e.to_string())?;
    if broken_ok {
        return Err(
            "SOUNDNESS FAILURE: carnage test passed with a broken body (edit was not executed)!"
                .to_string(),
        );
    }

    let cargo_p50 = percentile(&cargo_times, 0.50);
    let cargo_p95 = percentile(&cargo_times, 0.95);
    let brs_p50 = percentile(&brs_times, 0.50);
    let brs_p95 = percentile(&brs_times, 0.95);

    println!("Warm 1-line fn body test (fixtures/bench-ws, 6 crates, 11 tests, n={n}):");
    println!("  cargo test : {:7.2} ms (p50)  {:7.2} ms (p95)", cargo_p50, cargo_p95);
    println!(
        "  carnage test   : {:7.2} ms (p50)  {:7.2} ms (p95)  [{:.2}x]",
        brs_p50,
        brs_p95,
        cargo_p50 / brs_p50
    );
    println!("  verified   : logic-bug fault failed tests (hot-patched body executed)");

    if brs_p50 >= cargo_p50 {
        return Err(format!(
            "SPEEDUP FAILURE: carnage ({brs_p50:.2} ms) >= cargo ({cargo_p50:.2} ms)"
        ));
    }
    Ok(())
}

fn main() {
    let n: usize = env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .filter(|&v| v > 0)
        .unwrap_or(5);

    if let Err(e) = run_bench(n) {
        eprintln!("bench error: {e}");
        std::process::exit(1);
    }
}
