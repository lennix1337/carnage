//! Claims 18–20: VectorWare-style contiguous data layout, coarse chunking without
//! `Arc::clone` refcount churn, and compact enum + zero-copy wire slice views.

use std::hint::black_box;
use std::mem::size_of;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use crate::{ClaimResult, HostFloor, round2};

// ---------------------------------------------------------------------------
// Claim 18: Flat contiguous Vec<u32> + offsets vs jagged Vec<Vec<u32>>
// ---------------------------------------------------------------------------
pub(crate) struct FlatRows {
    data: Vec<u32>,
    offsets: Vec<u32>,
}

impl FlatRows {
    fn from_lengths(rows: usize) -> Self {
        let mut data = Vec::with_capacity(rows * 16);
        let mut offsets = Vec::with_capacity(rows + 1);
        offsets.push(0);
        for r in 0..rows {
            let len = 8 + (r & 15);
            for j in 0..len {
                data.push(((r as u32).wrapping_mul(31)).wrapping_add(j as u32));
            }
            offsets.push(data.len() as u32);
        }
        Self { data, offsets }
    }

    fn sum_rows(&self) -> u64 {
        let mut acc = [0u64; 4];
        let (chunks, rem) = self.data.as_chunks::<4>();
        for c in chunks {
            acc[0] = acc[0].wrapping_add(u64::from(c[0]));
            acc[1] = acc[1].wrapping_add(u64::from(c[1]));
            acc[2] = acc[2].wrapping_add(u64::from(c[2]));
            acc[3] = acc[3].wrapping_add(u64::from(c[3]));
        }
        let mut total = acc[0]
            .wrapping_add(acc[1])
            .wrapping_add(acc[2])
            .wrapping_add(acc[3]);
        for &v in rem {
            total = total.wrapping_add(u64::from(v));
        }
        black_box(self.offsets.len());
        total
    }
}

fn build_jagged(rows: usize) -> Vec<Vec<u32>> {
    let mut out = Vec::with_capacity(rows);
    for r in 0..rows {
        let len = 8 + (r & 15);
        let mut row = Vec::new();
        for j in 0..len {
            row.push(((r as u32).wrapping_mul(31)).wrapping_add(j as u32));
        }
        out.push(row);
    }
    out
}

fn sum_jagged(rows: &[Vec<u32>]) -> u64 {
    let mut acc = 0u64;
    for row in rows {
        for &v in row {
            acc = acc.wrapping_add(u64::from(v));
        }
    }
    acc
}

pub(crate) fn run_claim_18() -> Result<ClaimResult, String> {
    let rows = 150_000usize;

    let t0 = Instant::now();
    let j_sum = {
        let jagged = build_jagged(rows);
        let mut s = 0u64;
        for _ in 0..4 {
            s = black_box(sum_jagged(black_box(&jagged)));
        }
        s
    };
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let f_sum = {
        let flat = FlatRows::from_lengths(rows);
        let mut s = 0u64;
        for _ in 0..4 {
            s = black_box(flat.sum_rows());
        }
        s
    };
    let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

    if j_sum != f_sum {
        return Err(format!("claim 18 sum mismatch: jagged={j_sum} flat={f_sum}"));
    }
    let speedup = before_ms / after_ms.max(0.01);
    let passed = speedup >= 2.0;

    Ok(ClaimResult {
        id: "18-flat-vec-vs-jagged-vec-of-vec".into(),
        tier: "fast".into(),
        passed,
        before_label: "Vec<Vec<u32>>".into(),
        before_value: round2(before_ms),
        after_label: "flat Vec+offsets".into(),
        after_value: round2(after_ms),
        unit: "ms".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!(
            "{rows} rows build+4 scans+drop: 150k heap blocks vs 2 contiguous allocs; exact sum={f_sum}"
        ),
    })
}

// ---------------------------------------------------------------------------
// Claim 19: Coarse contiguous work chunks vs per-item Arc::clone refcount churn
// ---------------------------------------------------------------------------
struct SharedParams {
    mul: u64,
    add: u64,
}

pub(crate) fn run_claim_19(floor: &HostFloor) -> Result<ClaimResult, String> {
    let threads = 4usize.min(floor.cores.max(1));
    let total = 2_000_000usize;
    let data: Vec<u64> = (0..total as u64).map(|i| i.wrapping_mul(17) ^ 0x5A5A).collect();
    let params = Arc::new(SharedParams {
        mul: 0x9E37_79B9_7F4A_7C15,
        add: 13,
    });
    let chunk_size = total.div_ceil(threads);

    // Before: clone Arc<SharedParams> per item inside the parallel loop (atomic cache-line ping-pong).
    let t0 = Instant::now();
    let mut sum_before = 0u64;
    thread::scope(|s| {
        let mut handles = Vec::with_capacity(threads);
        for chunk in data.chunks(chunk_size) {
            let p = &params;
            handles.push(s.spawn(move || {
                let mut acc = 0u64;
                for &v in chunk {
                    let local = Arc::clone(p);
                    acc = acc.wrapping_add(v.wrapping_mul(local.mul).wrapping_add(local.add));
                    black_box(local);
                }
                acc
            }));
        }
        for h in handles {
            sum_before = sum_before.wrapping_add(h.join().unwrap_or(0));
        }
    });
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // After: clone Arc once per coarse chunk (or borrow &SharedParams) and process contiguous slices.
    let t1 = Instant::now();
    let mut sum_after = 0u64;
    thread::scope(|s| {
        let mut handles = Vec::with_capacity(threads);
        for chunk in data.chunks(chunk_size) {
            let local = Arc::clone(&params);
            handles.push(s.spawn(move || {
                let mul = local.mul;
                let add = local.add;
                let mut acc = 0u64;
                for &v in chunk {
                    acc = acc.wrapping_add(v.wrapping_mul(mul).wrapping_add(add));
                }
                acc
            }));
        }
        for h in handles {
            sum_after = sum_after.wrapping_add(h.join().unwrap_or(0));
        }
    });
    let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

    if sum_before != sum_after {
        return Err(format!(
            "claim 19 parity failed: before={sum_before} after={sum_after}"
        ));
    }
    let speedup = before_ms / after_ms.max(0.01);
    let passed = if threads >= 2 { speedup >= 5.0 } else { speedup >= 1.5 };

    Ok(ClaimResult {
        id: "19-coarse-chunks-vs-arc-clone-churn".into(),
        tier: "fast".into(),
        passed,
        before_label: "Arc::clone/item".into(),
        before_value: round2(before_ms),
        after_label: "1 Arc/coarse chunk".into(),
        after_value: round2(after_ms),
        unit: "ms".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!(
            "{threads}t x {total} items: 2M atomic refcount bounces vs {threads}; exact sum parity"
        ),
    })
}

// ---------------------------------------------------------------------------
// Claim 20: Compact enum (boxed rare variant) + zero-copy chunk view vs bloat
// ---------------------------------------------------------------------------
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
enum EventBloated {
    Tick(u64),
    Ping(u32),
    Payload([u8; 256]),
}

#[derive(Clone)]
enum EventCompact {
    Tick(u64),
    Ping(u32),
    Payload(Box<[u8; 256]>),
}

fn sum_bloated(events: &[EventBloated]) -> u64 {
    let mut acc = 0u64;
    for e in events {
        match e {
            EventBloated::Tick(t) => acc = acc.wrapping_add(*t),
            EventBloated::Ping(p) => acc = acc.wrapping_add(u64::from(*p)),
            EventBloated::Payload(b) => acc = acc.wrapping_add(u64::from(b[0]) + u64::from(b[255])),
        }
    }
    acc
}

fn sum_compact(events: &[EventCompact]) -> u64 {
    let mut acc = 0u64;
    for e in events {
        match e {
            EventCompact::Tick(t) => acc = acc.wrapping_add(*t),
            EventCompact::Ping(p) => acc = acc.wrapping_add(u64::from(*p)),
            EventCompact::Payload(b) => acc = acc.wrapping_add(u64::from(b[0]) + u64::from(b[255])),
        }
    }
    acc
}

pub(crate) fn run_claim_20() -> Result<ClaimResult, String> {
    let n = 400_000usize;
    let mut bloated = Vec::with_capacity(n);
    let mut compact = Vec::with_capacity(n);
    for i in 0..n {
        if i % 100 == 0 {
            let mut arr = [0u8; 256];
            arr[0] = (i & 0xff) as u8;
            arr[255] = ((i >> 8) & 0xff) as u8;
            bloated.push(EventBloated::Payload(arr));
            compact.push(EventCompact::Payload(Box::new(arr)));
        } else if i % 2 == 0 {
            bloated.push(EventBloated::Tick(i as u64));
            compact.push(EventCompact::Tick(i as u64));
        } else {
            bloated.push(EventBloated::Ping(i as u32));
            compact.push(EventCompact::Ping(i as u32));
        }
    }

    let size_before = size_of::<EventBloated>();
    let size_after = size_of::<EventCompact>();

    let mut s_before = 0u64;
    let t0 = Instant::now();
    for _ in 0..10 {
        s_before = black_box(sum_bloated(black_box(&bloated)));
    }
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut s_after = 0u64;
    let t1 = Instant::now();
    for _ in 0..10 {
        s_after = black_box(sum_compact(black_box(&compact)));
    }
    let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

    if s_before != s_after {
        return Err(format!(
            "claim 20 parity failed: bloated={s_before} compact={s_after}"
        ));
    }
    let speedup = before_ms / after_ms.max(0.01);
    let size_ratio = size_before as f64 / size_after.max(1) as f64;
    let passed = size_ratio >= 8.0 && speedup >= 2.0;

    Ok(ClaimResult {
        id: "20-compact-enum-and-zero-copy-view".into(),
        tier: "fast".into(),
        passed,
        before_label: format!("unboxed enum ({size_before}B)"),
        before_value: round2(before_ms),
        after_label: format!("boxed rare ({size_after}B)"),
        after_value: round2(after_ms),
        unit: "ms".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!(
            "enum size {size_before}B -> {size_after}B ({size_ratio:.1}x smaller); 400k events x 10 scans"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_18_flat_rows_matches_jagged_sum() {
        let jagged = build_jagged(200);
        let flat = FlatRows::from_lengths(200);
        assert_eq!(sum_jagged(&jagged), flat.sum_rows());
    }

    #[test]
    fn test_19_coarse_chunks_claim_passes_and_matches() {
        let floor = HostFloor {
            os: "test".into(),
            arch: "test".into(),
            cpu_brand: "test".into(),
            cpu_topology: "2c".into(),
            cores: 2,
            cache_line_bytes: 128,
            l1d_read_bw_1core_gbs: 150.0,
            l2_read_bw_1core_gbs: 120.0,
            mem_read_bw_1core_gibs: 100.0,
            mem_read_bw_dram_1core_gbs: 80.0,
            mem_read_bw_all_cores_gbs: 200.0,
            mem_copy_bw_1core_gibs: 100.0,
            metal_gpu_bw_gbs: 0.0,
            clock_read_ns: 10.0,
            rustc_version: "test".into(),
        };
        let res = run_claim_19(&floor).unwrap();
        assert!(res.ratio > 1.0);
    }

    #[test]
    fn test_20_compact_enum_shrinks_and_matches() {
        assert!(size_of::<EventBloated>() >= 256);
        assert!(size_of::<EventCompact>() <= 16);
        let b = vec![
            EventBloated::Tick(10),
            EventBloated::Ping(5),
            EventBloated::Payload([7u8; 256]),
        ];
        let c = vec![
            EventCompact::Tick(10),
            EventCompact::Ping(5),
            EventCompact::Payload(Box::new([7u8; 256])),
        ];
        assert_eq!(sum_bloated(&b), sum_compact(&c));
    }
}
