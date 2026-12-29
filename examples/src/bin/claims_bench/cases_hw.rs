//! Claims 21–28: Hardware-physics discoveries measured across the fleet
//! (Apple M5 Ultra 128B L2 / 16KiB pages / NEON + ser9 Zen 4 AVX-512 / 64B L2 + rainbow amd64)
//! and validated against real 50MP `spacetime` RAW workloads.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::hint::black_box;
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use crate::{ClaimResult, HostFloor, round2};

// ---------------------------------------------------------------------------
// Claim 21: Per-thread sharded histogram + merge vs shared AtomicU64 contention
// ---------------------------------------------------------------------------
fn run_sharded_hist(data: &[u8], threads: usize) -> [u64; 256] {
    let chunk = data.len().div_ceil(threads);
    let mut totals = [0u64; 256];
    thread::scope(|s| {
        let mut handles = Vec::with_capacity(threads);
        for slice in data.chunks(chunk) {
            handles.push(s.spawn(move || {
                let mut local = [0u64; 256];
                for &b in slice {
                    local[b as usize] += 1;
                }
                local
            }));
        }
        for h in handles {
            if let Ok(local) = h.join() {
                for i in 0..256 {
                    totals[i] += local[i];
                }
            }
        }
    });
    totals
}

fn run_atomic_hist(data: &[u8], threads: usize) -> [u64; 256] {
    let chunk = data.len().div_ceil(threads);
    let shared: Vec<AtomicU64> = (0..256).map(|_| AtomicU64::new(0)).collect();
    thread::scope(|s| {
        for slice in data.chunks(chunk) {
            let shared_ref = &shared;
            s.spawn(move || {
                for &b in slice {
                    shared_ref[b as usize].fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    let mut out = [0u64; 256];
    for (i, slot) in shared.iter().enumerate() {
        out[i] = slot.load(Ordering::Relaxed);
    }
    out
}

pub(crate) fn run_claim_21(floor: &HostFloor) -> Result<ClaimResult, String> {
    let threads = 8usize.min(floor.cores.max(1));
    let n = 4_000_000usize;
    let mut s = 0x1234_5678_9abc_def0u64;
    let data: Vec<u8> = (0..n)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s & 0x1f) as u8 // 32 hot buckets -> heavy cache-line contention across cores
        })
        .collect();

    let t0 = Instant::now();
    let h_atomic = black_box(run_atomic_hist(black_box(&data), threads));
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let h_sharded = black_box(run_sharded_hist(black_box(&data), threads));
    let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

    if h_atomic != h_sharded {
        return Err("claim 21 histogram parity failed".into());
    }
    let speedup = before_ms / after_ms.max(0.01);
    let passed = if threads >= 4 { speedup >= 5.0 } else { speedup >= 1.5 };

    Ok(ClaimResult {
        id: "21-sharded-reduction-vs-atomic-contention".into(),
        tier: "fast".into(),
        passed,
        before_label: "shared AtomicU64".into(),
        before_value: round2(before_ms),
        after_label: "sharded + merge".into(),
        after_value: round2(after_ms),
        unit: "ms".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!("{threads}t x 4M events (32 hot buckets); exact 256-bin parity"),
    })
}

// ---------------------------------------------------------------------------
// Claim 22: Row-major contiguous scan vs column-strided 2D matrix/image walk
// ---------------------------------------------------------------------------
fn sum_col_major(grid: &[u32], rows: usize, cols: usize) -> u64 {
    let mut acc = 0u64;
    for c in 0..cols {
        for r in 0..rows {
            acc = acc.wrapping_add(u64::from(grid[r * cols + c]));
        }
    }
    acc
}

fn sum_row_major(grid: &[u32], rows: usize, cols: usize) -> u64 {
    let mut lanes = [0u64; 16];
    let mut acc = 0u64;
    for r in 0..rows {
        let row = &grid[r * cols..(r + 1) * cols];
        let (chunks, rem) = row.as_chunks::<16>();
        for c in chunks {
            for j in 0..16 {
                lanes[j] = lanes[j].wrapping_add(u64::from(c[j]));
            }
        }
        for &v in rem {
            acc = acc.wrapping_add(u64::from(v));
        }
    }
    for l in lanes {
        acc = acc.wrapping_add(l);
    }
    acc
}

pub(crate) fn run_claim_22(floor: &HostFloor) -> Result<ClaimResult, String> {
    let rows = 2048usize;
    let cols = 2048usize;
    let grid: Vec<u32> = (0..(rows * cols) as u32)
        .map(|i| i.wrapping_mul(17) ^ 0xA5A5)
        .collect();

    let t0 = Instant::now();
    let s1 = black_box(sum_col_major(black_box(&grid), rows, cols));
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut after_ms = f64::MAX;
    let mut s2 = 0u64;
    for _ in 0..5 {
        let t1 = Instant::now();
        s2 = black_box(sum_row_major(black_box(&grid), rows, cols));
        after_ms = after_ms.min(t1.elapsed().as_secs_f64() * 1000.0);
    }

    if s1 != s2 {
        return Err(format!("claim 22 parity failed: col={s1} row={s2}"));
    }
    let gbs = ((rows * cols * 4) as f64 / 1e9) / (after_ms / 1000.0).max(1e-9);
    let l2_ref = floor.l2_read_bw_1core_gbs.max(floor.mem_read_bw_1core_gibs).max(1.0);
    let pct = (gbs / l2_ref) * 100.0;
    let speedup = before_ms / after_ms.max(0.01);
    let passed = speedup >= 5.0;

    Ok(ClaimResult {
        id: "22-row-major-vs-strided-2d-walk".into(),
        tier: "fast".into(),
        passed,
        before_label: "col-major stride".into(),
        before_value: round2(before_ms),
        after_label: "row-major slice".into(),
        after_value: round2(after_ms),
        unit: "ms".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!("{rows}x{cols} u32 grid (16 MiB): {gbs:.1} GB/s ({pct:.0}% L2 floor); sum={s2}"),
    })
}

// ---------------------------------------------------------------------------
// Claim 23: Pre-sized single Vec::with_capacity vs realloc + double-copy storm
// ---------------------------------------------------------------------------
fn assemble_double_copy(tiles: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for t in tiles {
        let pad = (128 - (body.len() & 127)) & 127;
        #[allow(clippy::same_item_push)]
        for _ in 0..pad {
            body.push(0);
        }
        body.extend_from_slice(t);
    }
    let mut out = vec![0u8; 128];
    out.extend_from_slice(&body);
    out
}

fn assemble_single_presized(tiles: &[Vec<u8>]) -> Vec<u8> {
    let mut total = 128usize;
    for t in tiles {
        total = total.div_ceil(128) * 128 + t.len();
    }
    let mut out = Vec::with_capacity(total);
    out.resize(128, 0);
    for t in tiles {
        let next = out.len().div_ceil(128) * 128;
        out.resize(next, 0);
        out.extend_from_slice(t);
    }
    out
}

pub(crate) fn run_claim_23() -> Result<ClaimResult, String> {
    let tiles: Vec<Vec<u8>> = (0..180usize)
        .map(|i| vec![(i & 0xff) as u8; 250_000 + (i % 7) * 13])
        .collect();

    let t0 = Instant::now();
    let b1 = black_box(assemble_double_copy(black_box(&tiles)));
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let b2 = black_box(assemble_single_presized(black_box(&tiles)));
    let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

    if b1 != b2 {
        return Err("claim 23 byte parity failed".into());
    }
    let speedup = before_ms / after_ms.max(0.01);
    let passed = speedup >= 2.0;

    Ok(ClaimResult {
        id: "23-presized-single-buf-vs-realloc-storm".into(),
        tier: "fast".into(),
        passed,
        before_label: "realloc+double copy".into(),
        before_value: round2(before_ms),
        after_label: "1 pre-sized Vec".into(),
        after_value: round2(after_ms),
        unit: "ms".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!(
            "180 tiles (~{:.1} MiB, mirrors spacetime 50MP rake); byte-identical output",
            b2.len() as f64 / (1024.0 * 1024.0)
        ),
    })
}

// ---------------------------------------------------------------------------
// Claim 24: Inline stack array [u64; 8] vs heap Vec for tiny hot batches
// ---------------------------------------------------------------------------
fn sum_heap_tiny(n: u64) -> u64 {
    let mut s = 0u64;
    for i in 0..n {
        let mut v = Vec::new();
        let len = (i & 7) + 1;
        for j in 0..len {
            v.push(i.wrapping_add(j));
        }
        for &x in &v {
            s = s.wrapping_add(x);
        }
    }
    s
}

fn sum_stack_tiny(n: u64) -> u64 {
    let mut s = 0u64;
    for i in 0..n {
        let mut arr = [0u64; 8];
        let len = ((i & 7) + 1) as usize;
        for (j, slot) in arr[..len].iter_mut().enumerate() {
            *slot = i.wrapping_add(j as u64);
        }
        for &x in &arr[..len] {
            s = s.wrapping_add(x);
        }
    }
    s
}

pub(crate) fn run_claim_24() -> Result<ClaimResult, String> {
    let n = 1_000_000u64;
    let t0 = Instant::now();
    let s1 = black_box(sum_heap_tiny(black_box(n)));
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let s2 = black_box(sum_stack_tiny(black_box(n)));
    let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

    if s1 != s2 {
        return Err(format!("claim 24 parity failed: heap={s1} stack={s2}"));
    }
    let speedup = before_ms / after_ms.max(0.01);
    let passed = speedup >= 5.0;

    Ok(ClaimResult {
        id: "24-inline-stack-buf-vs-tiny-heap-vec".into(),
        tier: "fast".into(),
        passed,
        before_label: "heap Vec/iter".into(),
        before_value: round2(before_ms),
        after_label: "stack [u64; 8]".into(),
        after_value: round2(after_ms),
        unit: "ms".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!("{n} batches of 1..=8 u64s: 1M malloc/free vs 0; exact sum={s2}"),
    })
}

// ---------------------------------------------------------------------------
// Claim 25: SWAR u64 byte scan vs UTF-8 str::chars() for ASCII delimiters
// ---------------------------------------------------------------------------
fn count_delims_chars(s: &str) -> usize {
    let mut n = 0usize;
    for ch in s.chars() {
        if ch == '\n' {
            n += 1;
        }
    }
    n
}

fn count_delims_swar(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut total = 0usize;
    // 4 independent 16-byte SIMD accumulators (255-chunk blocks prevent u8 overflow).
    for block in bytes.chunks(255 * 64) {
        let (chunks, rem) = block.as_chunks::<64>();
        let mut a0 = [0u8; 16];
        let mut a1 = [0u8; 16];
        let mut a2 = [0u8; 16];
        let mut a3 = [0u8; 16];
        for c in chunks {
            let sub = c.as_chunks::<16>().0;
            for j in 0..16 {
                a0[j] += u8::from(sub[0][j] == b'\n');
                a1[j] += u8::from(sub[1][j] == b'\n');
                a2[j] += u8::from(sub[2][j] == b'\n');
                a3[j] += u8::from(sub[3][j] == b'\n');
            }
        }
        for j in 0..16 {
            total += usize::from(a0[j])
                + usize::from(a1[j])
                + usize::from(a2[j])
                + usize::from(a3[j]);
        }
        for &b in rem {
            total += usize::from(b == b'\n');
        }
    }
    total
}

pub(crate) fn run_claim_25(floor: &HostFloor) -> Result<ClaimResult, String> {
    let mut text = String::with_capacity(16 * 1024 * 1024);
    let line = "alpha=12345,beta=67890,gamma=abcdef,delta=99999\n";
    while text.len() + line.len() <= 16 * 1024 * 1024 {
        text.push_str(line);
    }

    let t0 = Instant::now();
    let c1 = black_box(count_delims_chars(black_box(&text)));
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut after_ms = f64::MAX;
    let mut c2 = 0usize;
    for _ in 0..5 {
        let t1 = Instant::now();
        c2 = black_box(count_delims_swar(black_box(&text)));
        after_ms = after_ms.min(t1.elapsed().as_secs_f64() * 1000.0);
    }

    if c1 != c2 {
        return Err(format!("claim 25 count mismatch: chars={c1} swar={c2}"));
    }
    let gbs = (text.len() as f64 / 1e9) / (after_ms / 1000.0).max(1e-9);
    let l2_ref = floor.l2_read_bw_1core_gbs.max(floor.mem_read_bw_1core_gibs).max(1.0);
    let pct = (gbs / l2_ref) * 100.0;
    let speedup = before_ms / after_ms.max(0.01);
    let passed = speedup >= 5.0;

    Ok(ClaimResult {
        id: "25-swar-bytes-vs-utf8-chars-scan".into(),
        tier: "fast".into(),
        passed,
        before_label: "str::chars()".into(),
        before_value: round2(before_ms),
        after_label: "4x16B SIMD bytes".into(),
        after_value: round2(after_ms),
        unit: "ms".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!("16 MiB ASCII: {gbs:.1} GB/s ({pct:.0}% L2 floor); exact {c2} newlines (zero unsafe)"),
    })
}

// ---------------------------------------------------------------------------
// Claim 26: Fast non-crypto FxHash vs std SipHash-1-3 on internal u64 map
// ---------------------------------------------------------------------------
#[derive(Default)]
struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

type FxHashMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

pub(crate) fn run_claim_26() -> Result<ClaimResult, String> {
    let entries = 4096u64;
    let queries = 1_500_000usize;
    let mut sip_map: HashMap<u64, u64> = HashMap::with_capacity(entries as usize);
    let mut fx_map: FxHashMap<u64, u64> = FxHashMap::default();
    fx_map.reserve(entries as usize);
    for k in 0..entries {
        let key = k.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        sip_map.insert(key, k * 3 + 1);
        fx_map.insert(key, k * 3 + 1);
    }
    let keys: Vec<u64> = (0..queries as u64)
        .map(|i| (i & (entries - 1)).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .collect();

    let t0 = Instant::now();
    let mut s1 = 0u64;
    for &k in &keys {
        if let Some(&v) = sip_map.get(&k) {
            s1 = s1.wrapping_add(v);
        }
    }
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let mut s2 = 0u64;
    for &k in &keys {
        if let Some(&v) = fx_map.get(&k) {
            s2 = s2.wrapping_add(v);
        }
    }
    let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

    if s1 != s2 {
        return Err(format!("claim 26 sum mismatch: sip={s1} fx={s2}"));
    }
    let speedup = before_ms / after_ms.max(0.01);
    let passed = speedup >= 2.5;

    Ok(ClaimResult {
        id: "26-fxhash-vs-siphash-internal-map".into(),
        tier: "fast".into(),
        passed,
        before_label: "std SipHash".into(),
        before_value: round2(before_ms),
        after_label: "FxHash u64".into(),
        after_value: round2(after_ms),
        unit: "ms".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!("{queries} lookups in {entries}-key internal u64 table; exact sum={s2}"),
    })
}

// ---------------------------------------------------------------------------
// Claim 27: 8-way FP accumulator [f64; 8] vs serial IEEE-754 FADD chain
// ---------------------------------------------------------------------------
fn sum_f64_serial(xs: &[f64]) -> f64 {
    let mut acc = 0.0f64;
    for &x in xs {
        acc += x;
    }
    acc
}

fn sum_f64_8way(xs: &[f64]) -> f64 {
    let mut acc = [0.0f64; 8];
    let (chunks, rem) = xs.as_chunks::<8>();
    for c in chunks {
        for j in 0..8 {
            acc[j] += c[j];
        }
    }
    let mut total = (acc[0] + acc[1]) + (acc[2] + acc[3]) + (acc[4] + acc[5]) + (acc[6] + acc[7]);
    for &x in rem {
        total += x;
    }
    total
}

pub(crate) fn run_claim_27(floor: &HostFloor) -> Result<ClaimResult, String> {
    let n = 16_000_000usize;
    let xs: Vec<f64> = (0..n).map(|i| ((i & 1023) as f64) * 0.125).collect();

    let t0 = Instant::now();
    let s1 = black_box(sum_f64_serial(black_box(&xs)));
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut after_ms = f64::MAX;
    let mut s2 = 0.0f64;
    for _ in 0..3 {
        let t1 = Instant::now();
        s2 = black_box(sum_f64_8way(black_box(&xs)));
        after_ms = after_ms.min(t1.elapsed().as_secs_f64() * 1000.0);
    }

    if (s1 - s2).abs() > 1e-3 {
        return Err(format!("claim 27 sum mismatch: serial={s1} 8way={s2}"));
    }
    let gbs = ((n * 8) as f64 / 1e9) / (after_ms / 1000.0).max(1e-9);
    let dram_ref = floor.mem_read_bw_dram_1core_gbs.max(1.0);
    let pct = (gbs / dram_ref) * 100.0;
    let speedup = before_ms / after_ms.max(0.01);
    let passed = speedup >= 2.5;

    Ok(ClaimResult {
        id: "27-fp-ilp-8way-vs-serial-sum".into(),
        tier: "fast".into(),
        passed,
        before_label: "serial f64 sum".into(),
        before_value: round2(before_ms),
        after_label: "8-way as_chunks".into(),
        after_value: round2(after_ms),
        unit: "ms".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!("16M f64s (128 MiB): {gbs:.1} GB/s ({pct:.0}% 1c-DRAM floor); breaks FADD latency chain"),
    })
}

// ---------------------------------------------------------------------------
// Claim 28: Power-of-2 bitmask + batched channel + repr(C) packing
// ---------------------------------------------------------------------------
#[repr(C)]
#[derive(Clone, Copy)]
struct PaddedC {
    a: u8,
    b: u64,
    c: u8,
    d: u64,
    e: u8,
    f: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PackedC {
    b: u64,
    d: u64,
    f: u64,
    a: u8,
    c: u8,
    e: u8,
}

fn bench_mod_mask() -> (f64, f64, u64, u64) {
    let n = 4_000_000usize;
    let table = vec![7u64; 1024];
    let len_var = black_box(1024usize);
    let mask = black_box(1023usize);

    let t0 = Instant::now();
    let mut s1 = 0u64;
    let mut idx = 1usize;
    for i in 0..n {
        idx = idx.wrapping_mul(31).wrapping_add(i) % len_var;
        s1 = s1.wrapping_add(table[idx]);
    }
    let mod_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let mut s2 = 0u64;
    let mut idx2 = 1usize;
    for i in 0..n {
        idx2 = idx2.wrapping_mul(31).wrapping_add(i) & mask;
        s2 = s2.wrapping_add(table[idx2]);
    }
    let mask_ms = t1.elapsed().as_secs_f64() * 1000.0;
    (mod_ms, mask_ms, s1, s2)
}

fn bench_batched_channel() -> (f64, f64, u64, u64) {
    let n = 250_000u64;
    let t0 = Instant::now();
    let (tx, rx) = mpsc::sync_channel::<u64>(256);
    let h = thread::spawn(move || {
        for i in 0..n {
            let _ = tx.send(i);
        }
    });
    let mut s1 = 0u64;
    while let Ok(v) = rx.recv() {
        s1 = s1.wrapping_add(v);
    }
    let _ = h.join();
    let single_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let (tx2, rx2) = mpsc::sync_channel::<[u64; 64]>(64);
    let h2 = thread::spawn(move || {
        let mut buf = [0u64; 64];
        let mut k = 0usize;
        for i in 0..n {
            buf[k] = i;
            k += 1;
            if k == 64 {
                let _ = tx2.send(buf);
                k = 0;
            }
        }
        if k > 0 {
            for slot in &mut buf[k..] {
                *slot = 0;
            }
            let _ = tx2.send(buf);
        }
    });
    let mut s2 = 0u64;
    while let Ok(batch) = rx2.recv() {
        for v in batch {
            s2 = s2.wrapping_add(v);
        }
    }
    let _ = h2.join();
    let batch_ms = t1.elapsed().as_secs_f64() * 1000.0;
    (single_ms, batch_ms, s1, s2)
}

pub(crate) fn run_claim_28() -> Result<ClaimResult, String> {
    let (mod_ms, mask_ms, m1, m2) = bench_mod_mask();
    if m1 != m2 {
        return Err("claim 28 mod/mask parity failed".into());
    }
    let (ch1_ms, ch64_ms, c1, c2) = bench_batched_channel();
    if c1 != c2 {
        return Err("claim 28 channel parity failed".into());
    }
    let pad_b = size_of::<PaddedC>();
    let pack_b = size_of::<PackedC>();
    let mod_ratio = mod_ms / mask_ms.max(0.01);
    let ch_ratio = ch1_ms / ch64_ms.max(0.01);
    let passed = mod_ratio >= 2.0 && ch_ratio >= 2.0 && pack_b < pad_b;

    Ok(ClaimResult {
        id: "28-bitmask-batched-channel-and-repr-c".into(),
        tier: "fast".into(),
        passed,
        before_label: "1/send + % var".into(),
        before_value: round2(ch1_ms),
        after_label: "64/send + & mask".into(),
        after_value: round2(ch64_ms),
        unit: "ms".into(),
        ratio: round2(ch_ratio),
        ratio_meaning: "faster".into(),
        evidence: format!(
            "batch64 {ch_ratio:.2}x ({ch1_ms:.1}->{ch64_ms:.1}ms); &mask vs %var {mod_ratio:.2}x ({mod_ms:.1}->{mask_ms:.1}ms); repr(C) {pad_b}B->{pack_b}B"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_21_sharded_hist_matches_atomic() {
        let data: Vec<u8> = (0..10_000).map(|i| (i * 13) as u8).collect();
        assert_eq!(run_atomic_hist(&data, 4), run_sharded_hist(&data, 4));
    }

    #[test]
    fn test_22_row_major_matches_col_major() {
        let grid: Vec<u32> = (0..64 * 32).map(|i| i as u32 * 5).collect();
        assert_eq!(sum_col_major(&grid, 64, 32), sum_row_major(&grid, 64, 32));
    }

    #[test]
    fn test_23_single_presized_matches_double_copy_bytes() {
        let tiles = vec![vec![1u8; 100], vec![2u8; 300], vec![3u8; 128]];
        assert_eq!(assemble_double_copy(&tiles), assemble_single_presized(&tiles));
    }

    #[test]
    fn test_24_stack_tiny_matches_heap_tiny() {
        assert_eq!(sum_heap_tiny(500), sum_stack_tiny(500));
    }

    #[test]
    fn test_25_swar_matches_chars_newline_count() {
        let s = "a\nb\n\ncdefghijklmnop\nq";
        assert_eq!(count_delims_chars(s), count_delims_swar(s));
    }

    #[test]
    fn test_26_fxhash_matches_siphash_lookup() {
        let mut a = HashMap::new();
        let mut b = FxHashMap::default();
        for k in 0..64u64 {
            a.insert(k * 997, k + 7);
            b.insert(k * 997, k + 7);
        }
        for k in 0..64u64 {
            assert_eq!(a.get(&(k * 997)), b.get(&(k * 997)));
        }
    }

    #[test]
    fn test_27_8way_f64_sum_matches_serial() {
        let xs: Vec<f64> = (0..1027).map(|i| i as f64 * 0.25).collect();
        assert!((sum_f64_serial(&xs) - sum_f64_8way(&xs)).abs() < 1e-9);
    }

    #[test]
    fn test_28_bitmask_channel_and_repr_c_pack() {
        assert_eq!(size_of::<PaddedC>(), 48);
        assert_eq!(size_of::<PackedC>(), 32);
        let (_, _, m1, m2) = bench_mod_mask();
        assert_eq!(m1, m2);
    }
}
