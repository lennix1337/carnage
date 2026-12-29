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
    #[serde(default)]
    cpu_topology: String,
    cores: usize,
    #[serde(alias = "expected_cache_line_bytes")]
    cache_line_bytes: usize,
    #[serde(default)]
    l1d_read_bw_1core_gbs: f64,
    #[serde(default)]
    l2_read_bw_1core_gbs: f64,
    #[serde(alias = "mem_bw_1core_gibs")]
    mem_read_bw_1core_gibs: f64,
    #[serde(default)]
    mem_read_bw_dram_1core_gbs: f64,
    #[serde(default)]
    mem_read_bw_all_cores_gbs: f64,
    #[serde(default)]
    mem_copy_bw_1core_gibs: f64,
    #[serde(default)]
    metal_gpu_bw_gbs: f64,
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

#[inline(never)]
pub(crate) fn read_safe_u64x16(buf: &[u64]) -> u64 {
    let mut s = [0u64; 16];
    for c in buf.as_chunks::<16>().0 {
        for j in 0..16 {
            s[j] = s[j].wrapping_add(c[j]);
        }
    }
    s.iter().fold(0u64, |a, &b| a ^ b)
}

fn measure_1core_read_gbs(kb: usize, iters: usize) -> f64 {
    let n = (kb * 1024) / size_of::<u64>();
    let buf: Vec<u64> = (0..n as u64)
        .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
        .collect();
    let bytes = (n * size_of::<u64>()) as f64;
    black_box(read_safe_u64x16(&buf));
    let mut best = 0.0_f64;
    for _ in 0..5 {
        let t0 = Instant::now();
        let mut acc = 0u64;
        for _ in 0..iters {
            acc ^= read_safe_u64x16(black_box(&buf));
        }
        black_box(acc);
        let gbs = (bytes * iters as f64 / 1e9) / t0.elapsed().as_secs_f64().max(1e-9);
        best = best.max(gbs);
    }
    best
}

pub(crate) fn measure_dynamic_read_gbs(nthreads: usize, total_mb: usize, chunk_mb: usize) -> f64 {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let chunk_u64 = (chunk_mb.max(1) * 1024 * 1024) / size_of::<u64>();
    let nchunks = (total_mb / chunk_mb.max(1)).max(nthreads);
    let total_bytes = nchunks * chunk_u64 * size_of::<u64>();
    let mut chunks: Vec<Vec<u64>> = (0..nchunks).map(|_| Vec::new()).collect();
    thread::scope(|s| {
        let per = nchunks.div_ceil(nthreads.max(1));
        for (ti, slice) in chunks.chunks_mut(per).enumerate() {
            s.spawn(move || {
                for (j, slot) in slice.iter_mut().enumerate() {
                    let seed = (ti * 1000 + j) as u64;
                    *slot = vec![seed.wrapping_mul(0x9E37_79B9) | 1; chunk_u64];
                }
            });
        }
    });

    let next_idx = Arc::new(AtomicUsize::new(0));
    let b_ready = Arc::new(Barrier::new(nthreads + 1));
    let b_end = Arc::new(Barrier::new(nthreads + 1));
    let go_round = Arc::new(AtomicUsize::new(0));
    let chunks_ref = &chunks;
    let mut samples = Vec::with_capacity(5);
    thread::scope(|s| {
        for _ in 0..nthreads {
            let ni = Arc::clone(&next_idx);
            let br = Arc::clone(&b_ready);
            let be = Arc::clone(&b_end);
            let go = Arc::clone(&go_round);
            s.spawn(move || {
                for round in 1..=5usize {
                    br.wait();
                    while go.load(Ordering::Acquire) < round {
                        std::hint::spin_loop();
                    }
                    let mut acc = 0u64;
                    loop {
                        let idx = ni.fetch_add(1, Ordering::Relaxed);
                        if idx >= nchunks {
                            break;
                        }
                        acc ^= read_safe_u64x16(black_box(&chunks_ref[idx]));
                    }
                    black_box(acc);
                    be.wait();
                }
            });
        }
        for round in 1..=5usize {
            next_idx.store(0, Ordering::Relaxed);
            b_ready.wait();
            let t0 = Instant::now();
            go_round.store(round, Ordering::Release);
            b_end.wait();
            let secs = t0.elapsed().as_secs_f64().max(1e-9);
            samples.push((total_bytes as f64 / 1e9) / secs);
        }
    });
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

fn probe_cpu_topology(cores: usize) -> String {
    let p0 = sysctl_str("hw.perflevel0.physicalcpu");
    let p1 = sysctl_str("hw.perflevel1.physicalcpu");
    let n0 = sysctl_str("hw.perflevel0.name");
    let n1 = sysctl_str("hw.perflevel1.name");
    match (p0, p1) {
        (Some(c0), Some(c1)) => {
            let k0 = n0.as_deref().and_then(|s| s.chars().next()).unwrap_or('P');
            let k1 = n1.as_deref().and_then(|s| s.chars().next()).unwrap_or('E');
            format!("{c0}{k0}+{c1}{k1}")
        }
        _ => format!("{cores}c"),
    }
}

fn probe_metal_gpu_bw_gbs() -> f64 {
    if !cfg!(target_os = "macos") {
        return 0.0;
    }
    let bin = env::temp_dir().join("carnage_metal_floor_v1");
    if !bin.exists() {
        let src = env::temp_dir().join("carnage_metal_floor_v1.m");
        let code = r#"#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
int main(void) {
  @autoreleasepool {
    id<MTLDevice> d = MTLCreateSystemDefaultDevice();
    if (!d || !d.hasUnifiedMemory) return 1;
    id<MTLCommandQueue> q = [d newCommandQueue];
    size_t sz = 1024ULL * 1024 * 1024;
    id<MTLBuffer> a = [d newBufferWithLength:sz options:MTLResourceStorageModeShared];
    id<MTLBuffer> b = [d newBufferWithLength:sz options:MTLResourceStorageModeShared];
    if (!a || !b) return 1;
    memset(a.contents, 0x5A, sz);
    memset(b.contents, 0xA5, sz);
    double best = 0.0;
    for (int r = 0; r < 6; r++) {
      id<MTLCommandBuffer> cb = [q commandBuffer];
      id<MTLBlitCommandEncoder> bl = [cb blitCommandEncoder];
      [bl copyFromBuffer:a sourceOffset:0 toBuffer:b destinationOffset:0 size:sz];
      [bl endEncoding];
      [cb commit];
      [cb waitUntilCompleted];
      double dt = cb.GPUEndTime - cb.GPUStartTime;
      if (r > 0 && dt > 0) {
        double gbs = ((double)(sz * 2) / 1e9) / dt;
        if (gbs > best) best = gbs;
      }
    }
    printf("%.2f\n", best);
  }
  return 0;
}
"#;
        if fs::write(&src, code).is_err() {
            return 0.0;
        }
        let ok = Command::new("clang")
            .args(["-O3", "-fobjc-arc", "-framework", "Foundation", "-framework", "Metal", "-o"])
            .arg(&bin)
            .arg(&src)
            .status()
            .is_ok_and(|s| s.success());
        let _ = fs::remove_file(&src);
        if !ok {
            return 0.0;
        }
    }
    Command::new(&bin)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn probe_host_floor() -> HostFloor {
    let cores = thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let cpu_brand = sysctl_str("machdep.cpu.brand_string")
        .unwrap_or_else(|| format!("{}/{}", env::consts::OS, env::consts::ARCH));
    let cpu_topology = probe_cpu_topology(cores);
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

    // 1. 1-core memory hierarchy: L1D (32 KiB), L2 (1 MiB), SLC (64 MiB), DRAM (256 MiB).
    let l1d_read_bw_1core_gbs = measure_1core_read_gbs(32, 8_000);
    let l2_read_bw_1core_gbs = measure_1core_read_gbs(1024, 250);
    let slc_read_gbs = measure_1core_read_gbs(65_536, 4);
    let mem_read_bw_1core_gibs = slc_read_gbs / 1.073_741_824;
    let mem_read_bw_dram_1core_gbs = measure_1core_read_gbs(262_144, 2);

    // 2. All-core dynamic work-steal DRAM read bandwidth (balances heterogeneous Super+Perf cores).
    let mem_read_bw_all_cores_gbs = measure_dynamic_read_gbs(cores, (cores * 48).max(512), 4);

    // 3. Streaming read+write copy bandwidth (memcpy roofline: 2 * 32 MiB = 64 MiB traffic).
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

    // 4. Unified Memory Metal GPU blit ceiling (macOS Apple Silicon, zero PCIe copy).
    let metal_gpu_bw_gbs = probe_metal_gpu_bw_gbs();

    // 5. Monotonic clock-read latency (best of 5 bursts avoids OS preemption spikes).
    let clk_iters = 50_000u64;
    let mut clock_read_ns = f64::MAX;
    for _ in 0..5 {
        let t0 = Instant::now();
        for _ in 0..clk_iters {
            black_box(Instant::now());
        }
        clock_read_ns = clock_read_ns.min((t0.elapsed().as_secs_f64() * 1e9) / clk_iters as f64);
    }

    HostFloor {
        os: env::consts::OS.to_string(),
        arch: env::consts::ARCH.to_string(),
        cpu_brand,
        cpu_topology,
        cores,
        cache_line_bytes,
        l1d_read_bw_1core_gbs: round2(l1d_read_bw_1core_gbs),
        l2_read_bw_1core_gbs: round2(l2_read_bw_1core_gbs),
        mem_read_bw_1core_gibs: round2(mem_read_bw_1core_gibs),
        mem_read_bw_dram_1core_gbs: round2(mem_read_bw_dram_1core_gbs),
        mem_read_bw_all_cores_gbs: round2(mem_read_bw_all_cores_gbs),
        mem_copy_bw_1core_gibs: round2(best_copy_gibs),
        metal_gpu_bw_gbs: round2(metal_gpu_bw_gbs),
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
    let gpu_str = if entry.host_floor.metal_gpu_bw_gbs > 0.0 {
        format!(", Metal GPU `{:.1} GB/s`", entry.host_floor.metal_gpu_bw_gbs)
    } else {
        String::new()
    };
    let topo = if entry.host_floor.cpu_topology.is_empty() {
        format!("{} cores", entry.host_floor.cores)
    } else {
        format!("{} cores ({})", entry.host_floor.cores, entry.host_floor.cpu_topology)
    };
    let _ = writeln!(
        out,
        "Host: **{}** (`{}/{}`, {}, `{}B` line, L1D `{:.1} GB/s`, L2 `{:.1} GB/s`, 1c-DRAM `{:.1} GB/s`, all-CPU `{:.1} GB/s`{}, 1c-copy `{:.1} GiB/s`, clock `{:.2} ns`, `{}`, commit `{}`).",
        entry.host_floor.cpu_brand,
        entry.host_floor.os,
        entry.host_floor.arch,
        topo,
        entry.host_floor.cache_line_bytes,
        entry.host_floor.l1d_read_bw_1core_gbs,
        entry.host_floor.l2_read_bw_1core_gbs,
        entry.host_floor.mem_read_bw_dram_1core_gbs,
        entry.host_floor.mem_read_bw_all_cores_gbs,
        gpu_str,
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
    let specs: [(&str, ClaimFn); 35] = [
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
        ("15-early-exit-chunked-scan", cases_fast::run_claim_15),
        ("16-fail-closed-gate-soundness", |_| cases_trust::run_claim_16()),
        ("17-buffered-io-vs-syscall-storm", |_| cases_fast::run_claim_17()),
        ("18-flat-vec-vs-jagged-vec-of-vec", |_| cases_layout::run_claim_18()),
        ("19-coarse-chunks-vs-arc-clone-churn", cases_layout::run_claim_19),
        ("20-compact-enum-and-zero-copy-view", |_| cases_layout::run_claim_20()),
        ("21-sharded-reduction-vs-atomic-contention", cases_hw::run_claim_21),
        ("22-row-major-vs-strided-2d-walk", cases_hw::run_claim_22),
        ("23-presized-single-buf-vs-realloc-storm", |_| cases_hw::run_claim_23()),
        ("24-inline-stack-buf-vs-tiny-heap-vec", |_| cases_hw::run_claim_24()),
        ("25-swar-bytes-vs-utf8-chars-scan", cases_hw::run_claim_25),
        ("26-fxhash-vs-siphash-internal-map", |_| cases_hw::run_claim_26()),
        ("27-fp-ilp-8way-vs-serial-sum", cases_hw::run_claim_27),
        ("28-bitmask-batched-channel-and-repr-c", |_| cases_hw::run_claim_28()),
        ("29-bulk-le-copy-vs-byte-decode", cases_hw2::run_claim_29),
        ("30-seqlock-vs-rwlock-mutex", cases_hw2::run_claim_30),
        ("31-radix-sort-vs-comparison-sort", |_| cases_hw2::run_claim_31()),
        ("32-narrow-u16-vs-f64-bandwidth", cases_hw2::run_claim_32),
        ("33-swar-crlf-vs-windows-position", cases_hw2::run_claim_33),
        ("34-cow-str-vs-unconditional-clone", |_| cases_hw2::run_claim_34()),
        ("35-hoisted-div-and-reciprocal-multiply", |_| cases_hw2::run_claim_35()),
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
        let gpu_tag = if floor.metal_gpu_bw_gbs > 0.0 {
            format!(" | GPU {:.1} GB/s", floor.metal_gpu_bw_gbs)
        } else {
            String::new()
        };
        println!(
            "Host Floor: {} ({}/{}, {} {}) | L1D {:.0} | L2 {:.0} | 1c-DRAM {:.1} | all-CPU {:.1} GB/s{} | 1c-copy {:.1} GiB/s | clk {:.1} ns | {}",
            floor.cpu_brand,
            floor.os,
            floor.arch,
            floor.cpu_topology,
            floor.cache_line_bytes,
            floor.l1d_read_bw_1core_gbs,
            floor.l2_read_bw_1core_gbs,
            floor.mem_read_bw_dram_1core_gbs,
            floor.mem_read_bw_all_cores_gbs,
            gpu_tag,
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
                cpu_topology: "10S+20P".into(),
                cores: 30,
                cache_line_bytes: 128,
                l1d_read_bw_1core_gbs: 196.0,
                l2_read_bw_1core_gbs: 133.0,
                mem_read_bw_1core_gibs: 85.0,
                mem_read_bw_dram_1core_gbs: 82.0,
                mem_read_bw_all_cores_gbs: 485.0,
                mem_copy_bw_1core_gibs: 128.0,
                metal_gpu_bw_gbs: 1030.0,
                clock_read_ns: 14.0,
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
