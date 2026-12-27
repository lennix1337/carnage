//! Standalone std-only benchmark comparing full cold rebuilds (compiling the
//! `serde_derive` / `syn` / `quote` / `proc-macro2` proc-macro graph from scratch)
//! against warm `cargo check` edits on `examples/src/derive_json.rs` (proc-macro
//! derive) and `examples/src/derive_soa.rs` (declarative `macro_rules!`).
//!
//! Usage:
//!   rustc --edition 2021 --crate-type bin scenarios/macros-and-derive/bench.rs -o /tmp/bench_macros
//!   /tmp/bench_macros [runs]
//!
//! Defaults: runs=3. Restores all edited example files automatically on exit.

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

struct FileGuard {
    path: PathBuf,
    original: String,
}

impl FileGuard {
    fn new(path: &Path) -> Result<Self, String> {
        let original = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        Ok(Self {
            path: path.to_path_buf(),
            original,
        })
    }

    fn original(&self) -> &str {
        &self.original
    }

    fn write(&self, content: &str) -> Result<(), String> {
        fs::write(&self.path, content)
            .map_err(|e| format!("failed to write {}: {e}", self.path.display()))
    }
}

impl Drop for FileGuard {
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

fn time_cargo_check(target_dir: &Path) -> Result<f64, String> {
    let t0 = Instant::now();
    let status = Command::new("cargo")
        .args(["check", "-p", "blood-examples"])
        .arg("--target-dir")
        .arg(target_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("failed to spawn cargo: {e}"))?;
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    if !status.success() {
        return Err(format!("cargo check -p blood-examples exited with {status}"));
    }
    Ok(ms)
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

fn bench_cold_rebuild(runs: usize) -> Result<f64, String> {
    let mut times = Vec::with_capacity(runs);
    for i in 0..runs {
        let tmp = TempDir::new(&format!("macros-cold-{i}"))?;
        times.push(time_cargo_check(tmp.path())?);
    }
    times.sort_by(|a, b| a.total_cmp(b));
    let p50 = percentile(&times, 0.50);
    let min = times.first().copied().unwrap_or(0.0);
    let max = times.last().copied().unwrap_or(0.0);
    println!(
        "  {:<28} p50: {:7.2} ms  (min: {:7.2} ms, max: {:7.2} ms, n={runs})",
        "full cold rebuild", p50, min, max
    );
    Ok(p50)
}

fn bench_warm_edit(
    label: &str,
    file: &Path,
    needle: &str,
    make_replacement: impl Fn(usize) -> String,
    target_dir: &Path,
    runs: usize,
) -> Result<f64, String> {
    let guard = FileGuard::new(file)?;
    // Warmup so incremental artifacts and proc-macro dylibs are populated.
    time_cargo_check(target_dir)?;

    let mut times = Vec::with_capacity(runs);
    for i in 0..runs {
        let mutated = must_replace(guard.original(), needle, &make_replacement(i))?;
        guard.write(&mutated)?;
        times.push(time_cargo_check(target_dir)?);
    }
    // Restore original before returning (also guaranteed by Drop).
    guard.write(guard.original())?;

    times.sort_by(|a, b| a.total_cmp(b));
    let p50 = percentile(&times, 0.50);
    let min = times.first().copied().unwrap_or(0.0);
    let max = times.last().copied().unwrap_or(0.0);
    println!(
        "  {:<28} p50: {:7.2} ms  (min: {:7.2} ms, max: {:7.2} ms, n={runs})",
        label, p50, min, max
    );
    Ok(p50)
}

fn main() -> Result<(), String> {
    let runs: usize = env::args()
        .nth(1)
        .map(|s| s.parse::<usize>().map_err(|e| format!("invalid runs '{s}': {e}")))
        .transpose()?
        .unwrap_or(3);
    if runs == 0 {
        return Err("runs must be >= 1".to_string());
    }

    let derive_json = Path::new("examples/src/derive_json.rs");
    let derive_soa = Path::new("examples/src/derive_soa.rs");
    for p in [derive_json, derive_soa] {
        if !p.exists() {
            return Err(format!(
                "expected {} (run from repository root)",
                p.display()
            ));
        }
    }

    println!("Macros & derive benchmark (package: blood-examples):");
    let cold_p50 = bench_cold_rebuild(runs)?;

    let warm_dir = TempDir::new("macros-warm")?;
    let json_p50 = bench_warm_edit(
        "warm check (derive_json.rs)",
        derive_json,
        "\"Observation serialization is infallible\"",
        |i| format!("\"Observation serialization is infallible ({i})\""),
        warm_dir.path(),
        runs,
    )?;
    let soa_p50 = bench_warm_edit(
        "warm check (derive_soa.rs)",
        derive_soa,
        "StarSoA::with_capacity(rows.len())",
        |i| format!("StarSoA::with_capacity(rows.len() + {i} - {i})"),
        warm_dir.path(),
        runs,
    )?;

    println!();
    println!(
        "  cold / warm ratio: {:.2}x (derive_json.rs), {:.2}x (derive_soa.rs)",
        cold_p50 / json_p50,
        cold_p50 / soa_p50
    );
    Ok(())
}
