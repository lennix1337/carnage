//! Rust-native benchmark + anti-troll soundness verifier for warm 1-line `fn` body edits:
//!   cargo run --release --bin bench -- check
//!   cargo run --release --bin bench -- test
//!   cargo run --release --bin bench -- all

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn run_status(cmd: &mut Command) -> Result<(bool, f64, String), String> {
    let t0 = Instant::now();
    let out = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("failed to spawn: {e}"))?;
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    Ok((out.status.success(), ms, stderr))
}

fn time_cmd(cmd: &mut Command) -> Result<f64, String> {
    let (ok, ms, stderr) = run_status(cmd)?;
    if !ok {
        let tail = stderr.trim();
        if tail.is_empty() {
            return Err("command exited non-zero".to_string());
        }
        return Err(format!("command exited non-zero:\n{tail}"));
    }
    Ok(ms)
}

fn ensure_carnage() -> Result<PathBuf, String> {
    let build = Command::new("cargo")
        .args(["build", "--release", "-p", "carnage", "--bin", "carnage"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("failed to build carnage: {e}"))?;
    if !build.status.success() {
        let stderr = String::from_utf8_lossy(&build.stderr);
        return Err(format!(
            "cargo build --release -p carnage --bin carnage failed:\n{}",
            stderr.trim()
        ));
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(if cfg!(windows) {
            "carnage.exe"
        } else {
            "carnage"
        });
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    let local = PathBuf::from(if cfg!(windows) {
        "target/release/carnage.exe"
    } else {
        "target/release/carnage"
    });
    if local.is_file() {
        return Ok(local);
    }
    Err("built carnage binary not found next to bench executable or in target/release".to_string())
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

fn bench_incremental_check(n: usize) -> Result<(), String> {
    let target = Path::new("examples/src/incremental.rs");
    let orig = fs::read_to_string(target).map_err(|e| e.to_string())?;
    let brs = ensure_carnage()?;
    let needle = "if qty >= 10 { 20 }";

    // Warmup cargo check
    time_cmd(Command::new("cargo").args(["check", "-p", "blood-examples"]))?;

    let mut cargo_times = Vec::with_capacity(n);
    for i in 0..n {
        let mutated = must_replace(&orig, needle, &format!("if qty >= 10 {{ {} }}", 21 + i))?;
        fs::write(target, &mutated).map_err(|e| e.to_string())?;
        cargo_times.push(time_cmd(
            Command::new("cargo").args(["check", "-p", "blood-examples"]),
        )?);
    }
    fs::write(target, &orig).map_err(|e| e.to_string())?;
    cargo_times.sort_by(|a, b| a.total_cmp(b));

    // Warmup brs check (must succeed)
    time_cmd(Command::new(&brs).args(["check", "-w", "."]))?;
    let mut brs_times = Vec::with_capacity(n);
    for i in 0..n {
        let mutated = must_replace(&orig, needle, &format!("if qty >= 10 {{ {} }}", 31 + i))?;
        fs::write(target, &mutated).map_err(|e| e.to_string())?;
        brs_times.push(time_cmd(Command::new(&brs).args(["check", "-w", "."]))?);
    }
    fs::write(target, &orig).map_err(|e| e.to_string())?;
    brs_times.sort_by(|a, b| a.total_cmp(b));

    // Anti-troll check: inject a real type error inside the function body and assert brs rejects it.
    let broken = must_replace(&orig, needle, r#"if qty >= 10 { "not_a_u64" }"#)?;
    fs::write(target, &broken).map_err(|e| e.to_string())?;
    let (broken_ok, _, _) = run_status(Command::new(&brs).args(["check", "-w", "."]))?;
    fs::write(target, &orig).map_err(|e| e.to_string())?;
    if broken_ok {
        return Err("SOUNDNESS FAILURE: brs check accepted a type error!".to_string());
    }

    let cargo_p50 = percentile(&cargo_times, 0.50);
    let brs_p50 = percentile(&brs_times, 0.50);
    println!("Warm 1-line fn body check (examples/src/incremental.rs, n={n}):");
    println!("  cargo check : {:7.2} ms (p50)", cargo_p50);
    println!("  brs check   : {:7.2} ms (p50)  [{:.2}x]", brs_p50, cargo_p50 / brs_p50);
    println!("  verified    : type-error fault rejected, speedup confirmed");
    if brs_p50 >= cargo_p50 {
        return Err(format!("SPEEDUP FAILURE: brs ({brs_p50:.2} ms) >= cargo ({cargo_p50:.2} ms)"));
    }
    Ok(())
}

fn bench_workspace_test(n: usize) -> Result<(), String> {
    let ws = Path::new("fixtures/bench-ws");
    let target = ws.join("crates/bench-core/src/lib.rs");
    let orig = fs::read_to_string(&target).map_err(|e| e.to_string())?;
    let brs = ensure_carnage()?;
    let needle = "base.wrapping_add(1)";

    // Warmup cargo test
    time_cmd(
        Command::new("cargo")
            .args(["test", "--workspace"])
            .current_dir(ws),
    )?;

    let mut cargo_times = Vec::with_capacity(n);
    for i in 0..n {
        let rep = format!("base.wrapping_add({} - {})", i + 1, i);
        let mutated = must_replace(&orig, needle, &rep)?;
        fs::write(&target, &mutated).map_err(|e| e.to_string())?;
        cargo_times.push(time_cmd(
            Command::new("cargo")
                .args(["test", "--workspace"])
                .current_dir(ws),
        )?);
    }
    fs::write(&target, &orig).map_err(|e| e.to_string())?;
    cargo_times.sort_by(|a, b| a.total_cmp(b));

    // Warmup brs test (must succeed)
    time_cmd(Command::new(&brs).args(["test", "-w", "fixtures/bench-ws"]))?;
    let mut brs_times = Vec::with_capacity(n);
    for i in 0..n {
        let rep = format!("base.wrapping_add({} - {})", i + 101, i + 100);
        let mutated = must_replace(&orig, needle, &rep)?;
        fs::write(&target, &mutated).map_err(|e| e.to_string())?;
        brs_times.push(time_cmd(
            Command::new(&brs).args(["test", "-w", "fixtures/bench-ws"]),
        )?);
    }
    fs::write(&target, &orig).map_err(|e| e.to_string())?;
    brs_times.sort_by(|a, b| a.total_cmp(b));

    // Anti-troll check: inject a real logic bug inside compute_score_inner and assert brs test fails.
    let broken = must_replace(&orig, needle, "base.wrapping_add(999)")?;
    fs::write(&target, &broken).map_err(|e| e.to_string())?;
    let (broken_ok, _, _) = run_status(Command::new(&brs).args(["test", "-w", "fixtures/bench-ws"]))?;
    fs::write(&target, &orig).map_err(|e| e.to_string())?;
    if broken_ok {
        return Err("SOUNDNESS FAILURE: brs test passed with a broken body (edit was lost)!".to_string());
    }

    let cargo_p50 = percentile(&cargo_times, 0.50);
    let brs_p50 = percentile(&brs_times, 0.50);
    println!("Warm 1-line fn body test (fixtures/bench-ws, 6 crates, 11 tests, n={n}):");
    println!("  cargo test  : {:7.2} ms (p50)", cargo_p50);
    println!("  brs test    : {:7.2} ms (p50)  [{:.2}x]", brs_p50, cargo_p50 / brs_p50);
    println!("  verified    : logic-bug fault failed tests (edit applied), speedup confirmed");
    if brs_p50 >= cargo_p50 {
        return Err(format!("SPEEDUP FAILURE: brs ({brs_p50:.2} ms) >= cargo ({cargo_p50:.2} ms)"));
    }
    Ok(())
}

fn main() {
    let mode = env::args().nth(1).unwrap_or_else(|| "all".to_string());
    let n: usize = env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);

    let res = match mode.as_str() {
        "check" => bench_incremental_check(n),
        "test" => bench_workspace_test(n),
        "all" => bench_incremental_check(n).and_then(|_| bench_workspace_test(n)),
        other => Err(format!("unknown mode '{other}' (use: check | test | all)")),
    };

    if let Err(e) = res {
        eprintln!("bench error: {e}");
        std::process::exit(1);
    }
}
