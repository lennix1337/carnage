//! Programmatic, falsifiable claim benchmark runner (`cargo run --release --bin claims_bench`).
//!
//! Proves (or falsifies) every claim under `claims/`, probes the host's hardware
//! physics floor (read BW, copy BW, cache-line size, clock-read latency), compares
//! against prior snapshots in `claims/history.jsonl`, and can auto-sync `claims/README.md`.

use std::collections::HashMap;
use std::env;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::hint::black_box;
use std::io::Write as _;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::{Arc, Barrier};
use std::thread;

use serde::{Deserialize, Serialize};

const TABLE_START: &str = "<!-- BENCH_TABLE_START -->";
const TABLE_END: &str = "<!-- BENCH_TABLE_END -->";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HostFloor {
    os: String,
    arch: String,
    #[serde(default)]
    cpu_brand: String,
    cores: usize,
    #[serde(alias = "expected_cache_line_bytes")]
    cache_line_bytes: usize,
    #[serde(alias = "mem_bw_1core_gibs")]
    mem_read_bw_1core_gibs: f64,
    #[serde(default)]
    mem_read_bw_all_cores_gbs: f64,
    #[serde(default)]
    mem_copy_bw_1core_gibs: f64,
    #[serde(default)]
    clock_read_ns: f64,
    rustc_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ClaimResult {
    id: String,
    tier: String,
    passed: bool,
    before_label: String,
    before_value: f64,
    after_label: String,
    after_value: f64,
    unit: String,
    ratio: f64,
    ratio_meaning: String,
    evidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryEntry {
    timestamp_unix: u64,
    git_sha: String,
    host_floor: HostFloor,
    all_passed: bool,
    claims: Vec<ClaimResult>,
}

type ClaimFn = fn(&HostFloor) -> Result<ClaimResult, String>;

pub(crate) fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

pub(crate) fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

pub(crate) fn temp_dir(tag: &str) -> Result<PathBuf, String> {
    let dir = env::temp_dir().join(format!(
        "carnage_claims_{tag}_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).map_err(|e| format!("create temp dir {}: {e}", dir.display()))?;
    Ok(dir)
}

fn sysctl_str(key: &str) -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = Command::new("sysctl").args(["-n", key]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

pub(crate) fn measure_barrier_read_gbs(nthreads: usize, per_mb: usize) -> f64 {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let per_bytes = per_mb * 1024 * 1024;
    let b_ready = Arc::new(Barrier::new(nthreads + 1));
    let b_end = Arc::new(Barrier::new(nthreads + 1));
    let go_round = Arc::new(AtomicUsize::new(0));
    let mut samples = Vec::with_capacity(5);
    thread::scope(|s| {
        for t in 0..nthreads {
            let br = Arc::clone(&b_ready);
            let be = Arc::clone(&b_end);
            let go = Arc::clone(&go_round);
            s.spawn(move || {
                let buf: Vec<u128> =
                    vec![(t as u128).wrapping_mul(0x9E37_79B9) | 1; per_bytes / 16];
                for round in 1..=5usize {
                    br.wait();
                    while go.load(Ordering::Acquire) < round {
                        std::hint::spin_loop();
                    }
                    let mut a0 = 0u128;
                    let mut a1 = 0u128;
                    let mut a2 = 0u128;
                    let mut a3 = 0u128;
                    for c in black_box(buf.as_slice()).as_chunks::<4>().0 {
                        a0 = a0.wrapping_add(c[0]);
                        a1 = a1.wrapping_add(c[1]);
                        a2 = a2.wrapping_add(c[2]);
                        a3 = a3.wrapping_add(c[3]);
                    }
                    black_box(a0 ^ a1 ^ a2 ^ a3);
                    be.wait();
                }
            });
        }
        for round in 1..=5usize {
            b_ready.wait();
            let t0 = Instant::now();
            go_round.store(round, Ordering::Release);
            b_end.wait();
            let secs = t0.elapsed().as_secs_f64().max(1e-9);
            samples.push(((per_bytes * nthreads) as f64 / 1e9) / secs);
        }
    });
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

fn probe_host_floor() -> HostFloor {
    let cores = thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let cpu_brand = sysctl_str("machdep.cpu.brand_string")
        .unwrap_or_else(|| format!("{}/{}", env::consts::OS, env::consts::ARCH));
    let cache_line_bytes = sysctl_str("hw.cachelinesize")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            128
        } else {
            64
        });
    let rustc_version = Command::new("rustc")
        .arg("-V")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    // 1. Streaming read bandwidth over 64 MiB (exceeds L2 cache) using 8 independent accumulators.
    let read_words = 8 * 1024 * 1024; // 64 MiB
    let rbuf: Vec<u64> = (0..read_words as u64)
        .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .collect();
    let rbytes = (read_words * size_of::<u64>()) as f64;
    let mut best_read_gibs = 0.0_f64;
    for _ in 0..5 {
        let t0 = Instant::now();
        let mut s = [0u64; 8];
        for c in rbuf.as_chunks::<8>().0 {
            s[0] = s[0].wrapping_add(c[0]);
            s[1] = s[1].wrapping_add(c[1]);
            s[2] = s[2].wrapping_add(c[2]);
            s[3] = s[3].wrapping_add(c[3]);
            s[4] = s[4].wrapping_add(c[4]);
            s[5] = s[5].wrapping_add(c[5]);
            s[6] = s[6].wrapping_add(c[6]);
            s[7] = s[7].wrapping_add(c[7]);
        }
        black_box(s[0] ^ s[1] ^ s[2] ^ s[3] ^ s[4] ^ s[5] ^ s[6] ^ s[7]);
        let gibs = (rbytes / (1024.0 * 1024.0 * 1024.0)) / t0.elapsed().as_secs_f64().max(1e-9);
        best_read_gibs = best_read_gibs.max(gibs);
    }

    // 2. All-core barrier-synced first-touch read bandwidth (GB/s SI across all CPU cores).
    let mem_read_bw_all_cores_gbs = measure_barrier_read_gbs(cores, 48);

    // 3. Streaming read+write copy bandwidth (memcpy roofline: 2 * 32 MiB = 64 MiB total traffic).
    let copy_len = 32 * 1024 * 1024;
    let src = vec![0xA5u8; copy_len];
    let mut dst = vec![0u8; copy_len];
    let copy_traffic = (2 * copy_len) as f64;
    let mut best_copy_gibs = 0.0_f64;
    for _ in 0..5 {
        let t0 = Instant::now();
        black_box(&mut dst).copy_from_slice(black_box(&src));
        let gibs =
            (copy_traffic / (1024.0 * 1024.0 * 1024.0)) / t0.elapsed().as_secs_f64().max(1e-9);
        best_copy_gibs = best_copy_gibs.max(gibs);
    }

    // 3. Monotonic clock-read latency (Instant::now).
    let clk_iters = 200_000u64;
    let t0 = Instant::now();
    for _ in 0..clk_iters {
        black_box(Instant::now());
    }
    let clock_read_ns = (t0.elapsed().as_secs_f64() * 1e9) / clk_iters as f64;

    HostFloor {
        os: env::consts::OS.to_string(),
        arch: env::consts::ARCH.to_string(),
        cpu_brand,
        cores,
        cache_line_bytes,
        mem_read_bw_1core_gibs: round2(best_read_gibs),
        mem_read_bw_all_cores_gbs: round2(mem_read_bw_all_cores_gbs),
        mem_copy_bw_1core_gibs: round2(best_copy_gibs),
        clock_read_ns: round2(clock_read_ns),
        rustc_version,
    }
}

fn git_sha(repo_root: &Path) -> String {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}


mod cases_fast;
mod cases_hw;
mod cases_hw2;
mod cases_layout;
mod cases_trust;

// ---------------------------------------------------------------------------
// History tracking, trend diffing, and README auto-sync
// ---------------------------------------------------------------------------
fn load_prev_entry(history_path: &Path, os: &str, arch: &str) -> Option<HistoryEntry> {
    let raw = fs::read_to_string(history_path).ok()?;
    raw.lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<HistoryEntry>(l).ok())
        .find(|e| e.host_floor.os == os && e.host_floor.arch == arch)
}

fn format_trend(curr: &ClaimResult, prev: Option<&ClaimResult>) -> String {
    let Some(p) = prev else {
        return "new".to_string();
    };
    if curr.passed != p.passed {
        return if curr.passed {
            "FIXED!".to_string()
        } else {
            "FLIP!".to_string()
        };
    }
    if p.ratio <= 0.0 {
        return "=".to_string();
    }
    let pct = ((curr.ratio - p.ratio) / p.ratio) * 100.0;
    if pct.abs() < 5.0 {
        "=".to_string()
    } else if pct > 0.0 {
        format!("+{pct:.0}%")
    } else {
        format!("{pct:.0}%")
    }
}

const SCOPE_GROUPS: &[(&str, &str)] = &[
    (
        "general",
        "### Probably General (Portable CPU, OS, and Compiler Laws)\n\nHolds across Apple Silicon (`studio`), Zen 4 (`ser9`), and Windows amd64 (`rainbow`).",
    ),
    (
        "apple-silicon",
        "### Specialized for Apple Silicon (`128 B` L2 Line, `16 KiB` Pages, Unified Memory / Metal)\n\nCalibrated to Apple M-series coherence and unified memory ceilings (x86_64 uses `64 B` lines and separate PCIe GPU memory).",
    ),
    (
        "simd-and-gpu",
        "### Specialized for Wide SIMD and GPU Warps (`NEON`, `ser9` AVX-512, VectorWare 32-Lane Warps)\n\nTargets portable vector lane width and zero-panic codegen so one Rust loop saturates wide CPU SIMD and GPU warps.",
    ),
];

fn claim_scope(id: &str) -> &'static str {
    match id {
        "03-apple-silicon-128b-padding"
        | "14-all-core-bandwidth-floor"
        | "30-seqlock-vs-rwlock-mutex" => "apple-silicon",
        "02-chunked-simd-no-panic"
        | "27-fp-ilp-8way-vs-serial-sum"
        | "32-narrow-u16-vs-f64-bandwidth" => "simd-and-gpu",
        _ => "general",
    }
}

fn render_readme_table(entry: &HistoryEntry, prev: Option<&HistoryEntry>) -> String {
    let prev_map: HashMap<&str, &ClaimResult> = prev
        .map(|p| p.claims.iter().map(|c| (c.id.as_str(), c)).collect())
        .unwrap_or_default();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Host: **{}** (`{}/{}`, {} cores, `{}B` cache line, 1-core read `{:.2} GiB/s`, all-core read `{:.1} GB/s`, 1-core copy `{:.2} GiB/s`, clock `{:.2} ns`, `{}`, commit `{}`).",
        entry.host_floor.cpu_brand,
        entry.host_floor.os,
        entry.host_floor.arch,
        entry.host_floor.cores,
        entry.host_floor.cache_line_bytes,
        entry.host_floor.mem_read_bw_1core_gibs,
        entry.host_floor.mem_read_bw_all_cores_gbs,
        entry.host_floor.mem_copy_bw_1core_gibs,
        entry.host_floor.clock_read_ns,
        entry.host_floor.rustc_version,
        entry.git_sha,
    );
    for &(scope, heading) in SCOPE_GROUPS {
        let rows: Vec<&ClaimResult> = entry
            .claims
            .iter()
            .filter(|r| claim_scope(&r.id) == scope)
            .collect();
        if rows.is_empty() {
            continue;
        }
        let _ = writeln!(out, "\n{heading}\n");
        let _ = writeln!(
            out,
            "| Claim | Pack | Status | Before | After | Delta | Trend | Evidence |"
        );
        let _ = writeln!(out, "|---|---|---|---:|---:|---:|---|---|");
        for r in rows {
            let status = if r.passed { "**PROVEN**" } else { "**FALSIFIED**" };
            let trend = format_trend(r, prev_map.get(r.id.as_str()).copied());
            let _ = writeln!(
                out,
                "| [{}]({}/README.md) | `{}` | {} | {:.2} {} | {:.2} {} | **{:.2}x** | `{}` | {} |",
                r.id, r.id, r.tier, status, r.before_value, r.unit, r.after_value, r.unit, r.ratio, trend, r.evidence
            );
        }
    }
    out
}

fn sync_readme_table(readme_path: &Path, table_md: &str) -> Result<(), String> {
    let raw = fs::read_to_string(readme_path)
        .map_err(|e| format!("read {}: {e}", readme_path.display()))?;
    let Some(start_idx) = raw.find(TABLE_START) else {
        return Err(format!("missing {TABLE_START} marker in {}", readme_path.display()));
    };
    let Some(end_idx) = raw.find(TABLE_END) else {
        return Err(format!("missing {TABLE_END} marker in {}", readme_path.display()));
    };
    if end_idx < start_idx {
        return Err("BENCH_TABLE markers out of order".into());
    }
    let mut updated = String::with_capacity(raw.len() + table_md.len());
    updated.push_str(&raw[..start_idx + TABLE_START.len()]);
    updated.push('\n');
    updated.push_str(table_md);
    updated.push_str(&raw[end_idx..]);
    fs::write(readme_path, updated).map_err(|e| format!("write {}: {e}", readme_path.display()))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut record = false;
    let mut update_readme = false;
    let mut json_out = false;
    let mut filter: Option<String> = None;
    let mut scope_filter: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--record" => record = true,
            "--update-readme" => update_readme = true,
            "--json" => json_out = true,
            "--filter" => {
                if let Some(val) = args.get(i + 1) {
                    filter = Some(val.clone());
                    i += 1;
                }
            }
            "--scope" => {
                if let Some(val) = args.get(i + 1) {
                    scope_filter = Some(val.clone());
                    i += 1;
                }
            }
            "--help" | "-h" => {
                eprintln!(
                    "Usage: claims_bench [--record] [--update-readme] [--json] [--filter <id>] [--scope <general|apple-silicon|simd-and-gpu>]"
                );
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("Unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let floor = probe_host_floor();
    let specs: [(&str, ClaimFn); 34] = [
        ("01-rmeta-concrete-inner", |_| cases_fast::run_claim_01()),
        ("02-chunked-simd-no-panic", cases_fast::run_claim_02),
        ("03-apple-silicon-128b-padding", cases_fast::run_claim_03),
        ("04-work-under-lock", cases_fast::run_claim_04),
        ("05-soa-vs-boxed-pointer-chase", cases_fast::run_claim_05),
        ("06-zero-alloc-hot-loop", |_| cases_fast::run_claim_06()),
        ("07-typed-result-vs-panic-poison", |_| cases_trust::run_claim_07()),
        ("08-sans-io-deterministic-sim", |_| cases_trust::run_claim_08()),
        ("09-refinement-niche-and-bounds", |_| cases_trust::run_claim_09()),
        ("10-model-check-and-shrink", |_| cases_trust::run_claim_10()),
        ("11-bounded-queue-backpressure", |_| cases_trust::run_claim_11()),
        ("12-promise-cardinality-oom", |_| cases_trust::run_claim_12()),
        ("13-clock-syscall-in-hot-loop", cases_fast::run_claim_13),
        ("14-all-core-bandwidth-floor", cases_fast::run_claim_14),
        ("15-early-exit-chunked-scan", |_| cases_fast::run_claim_15()),
        ("16-fail-closed-gate-soundness", |_| cases_trust::run_claim_16()),
        ("17-buffered-io-vs-syscall-storm", |_| cases_fast::run_claim_17()),
        ("18-flat-vec-vs-jagged-vec-of-vec", |_| cases_layout::run_claim_18()),
        ("19-coarse-chunks-vs-arc-clone-churn", cases_layout::run_claim_19),
        ("20-compact-enum-and-zero-copy-view", |_| cases_layout::run_claim_20()),
        ("21-sharded-reduction-vs-atomic-contention", cases_hw::run_claim_21),
        ("22-row-major-vs-strided-2d-walk", |_| cases_hw::run_claim_22()),
        ("23-presized-single-buf-vs-realloc-storm", |_| cases_hw::run_claim_23()),
        ("24-inline-stack-buf-vs-tiny-heap-vec", |_| cases_hw::run_claim_24()),
        ("25-swar-bytes-vs-utf8-chars-scan", |_| cases_hw::run_claim_25()),
        ("26-fxhash-vs-siphash-internal-map", |_| cases_hw::run_claim_26()),
        ("27-fp-ilp-8way-vs-serial-sum", |_| cases_hw::run_claim_27()),
        ("28-bitmask-batched-channel-and-repr-c", |_| cases_hw::run_claim_28()),
        ("29-bulk-le-copy-vs-byte-decode", |_| cases_hw2::run_claim_29()),
        ("30-seqlock-vs-rwlock-mutex", cases_hw2::run_claim_30),
        ("31-radix-sort-vs-comparison-sort", |_| cases_hw2::run_claim_31()),
        ("32-narrow-u16-vs-f64-bandwidth", |_| cases_hw2::run_claim_32()),
        ("33-swar-crlf-vs-windows-position", |_| cases_hw2::run_claim_33()),
        ("34-cow-str-vs-unconditional-clone", |_| cases_hw2::run_claim_34()),
    ];

    let mut results = Vec::new();
    for (id, func) in specs {
        if let Some(ref f) = filter
            && !id.contains(f.as_str())
        {
            continue;
        }
        if let Some(ref s) = scope_filter
            && claim_scope(id) != s.as_str()
        {
            continue;
        }
        match func(&floor) {
            Ok(r) => results.push(r),
            Err(e) => {
                eprintln!("ERROR running {id}: {e}");
                return ExitCode::FAILURE;
            }
        }
    }

    let all_passed = results.iter().all(|r| r.passed);
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let history_path = repo_root.join("claims").join("history.jsonl");
    let prev = load_prev_entry(&history_path, &floor.os, &floor.arch);

    let entry = HistoryEntry {
        timestamp_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        git_sha: git_sha(repo_root),
        host_floor: floor.clone(),
        all_passed,
        claims: results.clone(),
    };

    if record {
        match serde_json::to_string(&entry) {
            Ok(line) => {
                let write_res = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&history_path)
                    .and_then(|mut f| writeln!(f, "{line}"));
                if let Err(e) = write_res {
                    eprintln!("ERROR writing {}: {e}", history_path.display());
                    return ExitCode::FAILURE;
                }
            }
            Err(e) => {
                eprintln!("ERROR serializing history: {e}");
                return ExitCode::FAILURE;
            }
        }
    }

    if update_readme && filter.is_none() && scope_filter.is_none() {
        let table_md = render_readme_table(&entry, prev.as_ref());
        let readme_path = repo_root.join("claims").join("README.md");
        if let Err(e) = sync_readme_table(&readme_path, &table_md) {
            eprintln!("ERROR updating README: {e}");
            return ExitCode::FAILURE;
        }
    }

    if json_out {
        match serde_json::to_string_pretty(&entry) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("ERROR serializing json: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        let prev_map: HashMap<&str, &ClaimResult> = prev
            .as_ref()
            .map(|p| p.claims.iter().map(|c| (c.id.as_str(), c)).collect())
            .unwrap_or_default();
        println!(
            "Host Floor: {} ({}/{}) | {} cores | {}B line | 1c-read {:.1} GiB/s | all-read {:.1} GB/s | 1c-copy {:.1} GiB/s | clock {:.1} ns | {}",
            floor.cpu_brand,
            floor.os,
            floor.arch,
            floor.cores,
            floor.cache_line_bytes,
            floor.mem_read_bw_1core_gibs,
            floor.mem_read_bw_all_cores_gbs,
            floor.mem_copy_bw_1core_gibs,
            floor.clock_read_ns,
            floor.rustc_version
        );
        println!(
            "{:<38} {:<13} {:<8} {:<9} {:>11} {:>11} {:>8} {:>6}  Evidence",
            "Claim", "Scope", "Pack", "Status", "Before", "After", "Delta", "Trend"
        );
        println!("{}", "-".repeat(134));
        for r in &results {
            let status = if r.passed { "PROVEN" } else { "FALSIFIED" };
            let trend = format_trend(r, prev_map.get(r.id.as_str()).copied());
            println!(
                "{:<38} {:<13} {:<8} {:<9} {:>7.2} {:<3} {:>7.2} {:<3} {:>7.2}x {:>6}  {}",
                r.id,
                claim_scope(&r.id),
                r.tier,
                status,
                r.before_value,
                r.unit,
                r.after_value,
                r.unit,
                r.ratio,
                trend,
                r.evidence
            );
        }
        if record {
            println!("\nAppended snapshot to claims/history.jsonl (sha={}).", entry.git_sha);
        }
        if update_readme && filter.is_none() && scope_filter.is_none() {
            println!("Synced live table in claims/README.md.");
        }
    }

    if all_passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_claim(passed: bool, ratio: f64) -> ClaimResult {
        ClaimResult {
            id: "01-test".into(),
            tier: "fast".into(),
            passed,
            before_label: "b".into(),
            before_value: 10.0,
            after_label: "a".into(),
            after_value: 2.0,
            unit: "ms".into(),
            ratio,
            ratio_meaning: "faster".into(),
            evidence: "ok".into(),
        }
    }

    #[test]
    fn trend_detects_new_stable_drift_and_status_flip() {
        let c1 = dummy_claim(true, 5.0);
        assert_eq!(format_trend(&c1, None), "new");
        assert_eq!(format_trend(&c1, Some(&dummy_claim(true, 5.1))), "=");
        assert_eq!(format_trend(&dummy_claim(true, 6.0), Some(&c1)), "+20%");
        assert_eq!(format_trend(&dummy_claim(true, 4.0), Some(&c1)), "-20%");
        assert_eq!(format_trend(&dummy_claim(false, 1.0), Some(&c1)), "FLIP!");
        assert_eq!(
            format_trend(&c1, Some(&dummy_claim(false, 1.0))),
            "FIXED!"
        );
    }

    #[test]
    fn render_readme_table_groups_claims_by_scope() {
        let entry = HistoryEntry {
            timestamp_unix: 0,
            git_sha: "abc1234".into(),
            host_floor: HostFloor {
                os: "macos".into(),
                arch: "aarch64".into(),
                cpu_brand: "Apple M5 Ultra".into(),
                cores: 30,
                cache_line_bytes: 128,
                mem_read_bw_1core_gibs: 60.0,
                mem_read_bw_all_cores_gbs: 500.0,
                mem_copy_bw_1core_gibs: 90.0,
                clock_read_ns: 13.0,
                rustc_version: "rustc test".into(),
            },
            all_passed: true,
            claims: vec![
                ClaimResult { id: "01-rmeta-concrete-inner".into(), ..dummy_claim(true, 6.0) },
                ClaimResult { id: "03-apple-silicon-128b-padding".into(), ..dummy_claim(true, 30.0) },
                ClaimResult { id: "27-fp-ilp-8way-vs-serial-sum".into(), ..dummy_claim(true, 10.0) },
            ],
        };
        let md = render_readme_table(&entry, None);
        let pos_gen = md.find("### Probably General").unwrap();
        let pos_apple = md.find("### Specialized for Apple Silicon").unwrap();
        let pos_simd = md.find("### Specialized for Wide SIMD and GPU Warps").unwrap();
        assert!(pos_gen < pos_apple && pos_apple < pos_simd);
        assert!(md[pos_gen..pos_apple].contains("01-rmeta-concrete-inner"));
        assert!(md[pos_apple..pos_simd].contains("03-apple-silicon-128b-padding"));
        assert!(md[pos_simd..].contains("27-fp-ilp-8way-vs-serial-sum"));
    }

    #[test]
    fn sync_readme_table_replaces_only_marked_block() {
        let dir = temp_dir("readme_sync").unwrap();
        let path = dir.join("README.md");
        fs::write(
            &path,
            format!("Header\n{TABLE_START}\nold\n{TABLE_END}\nFooter\n"),
        )
        .unwrap();
        sync_readme_table(&path, "new-table\n").unwrap();
        let got = fs::read_to_string(&path).unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            got,
            format!("Header\n{TABLE_START}\nnew-table\n{TABLE_END}\nFooter\n")
        );
    }
}
