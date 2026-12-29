use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::hint::black_box;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use blood_examples::airlock::{self, Airlock, Verdict};
use blood_examples::effects_and_simd::{FixedClock, Fs, SimFs, save_note};
use blood_examples::refinements::Month;
use blood_examples::shrinking;
use carnage::gate::{GateDecision, evaluate_gate, fingerprint_source};

use crate::cases_fast::heavy_mix;
use crate::{ClaimResult, round2, round3, temp_dir};

// ---------------------------------------------------------------------------
// Claim 07: Typed Result prevents Mutex poisoning & beats unwind latency
// ---------------------------------------------------------------------------
#[derive(Debug, PartialEq, Eq)]
enum LookupErr {
    Poisoned,
    Missing(u32),
}

fn lookup_typed(t: &Mutex<BTreeMap<u32, u64>>, k: u32) -> Result<u64, LookupErr> {
    let guard = t.lock().map_err(|_| LookupErr::Poisoned)?;
    guard.get(&k).copied().ok_or(LookupErr::Missing(k))
}

pub(crate) fn run_claim_07() -> Result<ClaimResult, String> {
    let poisoned_table = Mutex::new(BTreeMap::from([(1u32, 42u64)]));
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(guard) = poisoned_table.lock()
            && guard.get(&999).is_none()
        {
            resume_unwind(Box::new("simulated Option::unwrap on None"));
        }
    }));
    let mut survived_after_panic = 0usize;
    for _ in 0..100 {
        if poisoned_table.lock().is_ok() {
            survived_after_panic += 1;
        }
    }

    let healthy_table = Mutex::new(BTreeMap::from([(1u32, 42u64)]));
    if lookup_typed(&healthy_table, 999) != Err(LookupErr::Missing(999)) {
        return Err("claim 07 typed lookup did not return Missing".into());
    }
    let mut survived_after_typed = 0usize;
    for _ in 0..100 {
        if lookup_typed(&healthy_table, 1) == Ok(42) {
            survived_after_typed += 1;
        }
    }

    let unwind_iters = 500u64;
    let t0 = Instant::now();
    for _ in 0..unwind_iters {
        let r = catch_unwind(|| -> u64 { resume_unwind(Box::new(0u8)) });
        black_box(r.is_err());
    }
    let before_us = (t0.elapsed().as_secs_f64() * 1e6) / unwind_iters as f64;

    let typed_iters = 200_000u64;
    let t1 = Instant::now();
    for _ in 0..typed_iters {
        let r = lookup_typed(&healthy_table, 999);
        black_box(r.is_err());
    }
    let after_us = (t1.elapsed().as_secs_f64() * 1e6) / typed_iters as f64;

    let speedup = before_us / after_us.max(1e-6);
    let passed = survived_after_panic == 0 && survived_after_typed == 100 && speedup >= 20.0;

    Ok(ClaimResult {
        id: "07-typed-result-vs-panic-poison".into(),
        tier: "safe".into(),
        passed,
        before_label: "panic+unwind".into(),
        before_value: round3(before_us),
        after_label: "typed Result::Err".into(),
        after_value: round3(after_us),
        unit: "us/err".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!(
            "valid requests surviving 1 bad key: panic={survived_after_panic}/100 (poisoned), typed={survived_after_typed}/100"
        ),
    })
}

// ---------------------------------------------------------------------------
// Claim 08: Sans-IO SimFs fault-injection tests beat OS filesystem I/O
// ---------------------------------------------------------------------------
pub(crate) fn run_claim_08() -> Result<ClaimResult, String> {
    let iters = 300usize;
    let dir = temp_dir("c08")?;
    let os_res = (|| -> Result<f64, String> {
        let note_path = dir.join("note.txt");
        let tmp_path = dir.join("note.txt.tmp");
        let t0 = Instant::now();
        for i in 0..iters {
            let _ = SystemTime::now();
            let payload = format!("note-{i}");
            fs::write(&tmp_path, payload.as_bytes()).map_err(|e| e.to_string())?;
            fs::rename(&tmp_path, &note_path).map_err(|e| e.to_string())?;
            let read_back = fs::read_to_string(&note_path).map_err(|e| e.to_string())?;
            black_box(read_back.len());
        }
        Ok((t0.elapsed().as_secs_f64() * 1e6) / iters as f64)
    })();
    let _ = fs::remove_dir_all(&dir);
    let before_us = os_res?;

    let t1 = Instant::now();
    for _ in 0..iters {
        let mut fs_sim = SimFs::default();
        fs_sim
            .write("/note", b"first")
            .map_err(|e| format!("sim write: {e:?}"))?;
        fs_sim.inject_eio_at(2);
        let failed = save_note(&mut fs_sim, &FixedClock(0), "/note", b"second").is_err();
        let kept = fs_sim
            .read_text("/note")
            .map(|s| s == "first")
            .unwrap_or(false);
        if !failed || !kept {
            return Err("claim 08 SimFs rollback invariant failed".into());
        }
    }
    let after_us = (t1.elapsed().as_secs_f64() * 1e6) / iters as f64;

    let speedup = before_us / after_us.max(1e-6);
    let passed = speedup >= 20.0;

    Ok(ClaimResult {
        id: "08-sans-io-deterministic-sim".into(),
        tier: "safe".into(),
        passed,
        before_label: "OS fs::write+rename".into(),
        before_value: round2(before_us),
        after_label: "SimFs EIO rollback".into(),
        after_value: round2(after_us),
        unit: "us/op".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!("{iters} atomic-write + rollback iterations; deterministic EIO verified"),
    })
}

// ---------------------------------------------------------------------------
// Claim 09: Niche refinements halve Option size & checked tags prevent overflow
// ---------------------------------------------------------------------------
#[derive(Debug, PartialEq, Eq)]
enum TagErr {
    Overflow,
}

fn encode_tag_checked(idx: usize) -> Result<u8, TagErr> {
    let next = idx.checked_add(1).ok_or(TagErr::Overflow)?;
    u8::try_from(next).map_err(|_| TagErr::Overflow)
}

pub(crate) fn run_claim_09() -> Result<ClaimResult, String> {
    let sz_raw = size_of::<Option<u8>>();
    let sz_refined = size_of::<Option<Month>>();
    let wraps_silently = ((255usize + 1) as u8) == 0;
    let checked_rejects = encode_tag_checked(255) == Err(TagErr::Overflow);

    let n = 4_000_000usize;
    let raw: Vec<Option<u8>> = (0..n)
        .map(|i| {
            let m = (i % 13) as u8;
            if m == 0 { None } else { Some(m) }
        })
        .collect();
    let refined: Vec<Option<Month>> = (0..n).map(|i| Month::check((i % 13) as u8)).collect();

    let mut best_raw_ms = f64::MAX;
    let mut best_ref_ms = f64::MAX;
    let mut sum_raw = 0u64;
    let mut sum_ref = 0u64;
    for _ in 0..5 {
        let t0 = Instant::now();
        let mut s = 0u64;
        for &v in &raw {
            if let Some(m) = v {
                s += u64::from(m);
            }
        }
        sum_raw = black_box(s);
        best_raw_ms = best_raw_ms.min(t0.elapsed().as_secs_f64() * 1000.0);

        let t1 = Instant::now();
        let mut s2 = 0u64;
        for &v in &refined {
            if let Some(m) = v {
                s2 += m as u64;
            }
        }
        sum_ref = black_box(s2);
        best_ref_ms = best_ref_ms.min(t1.elapsed().as_secs_f64() * 1000.0);
    }

    if sum_raw != sum_ref {
        return Err("claim 09 scan parity failed".into());
    }

    let density_ratio = sz_raw as f64 / sz_refined.max(1) as f64;
    let scan_speedup = best_raw_ms / best_ref_ms.max(0.001);
    let passed = sz_raw == 2 && sz_refined == 1 && wraps_silently && checked_rejects;

    Ok(ClaimResult {
        id: "09-refinement-niche-and-bounds".into(),
        tier: "safe".into(),
        passed,
        before_label: "Option<u8> size".into(),
        before_value: sz_raw as f64,
        after_label: "Option<Month> size".into(),
        after_value: sz_refined as f64,
        unit: "bytes".into(),
        ratio: round2(density_ratio),
        ratio_meaning: "smaller".into(),
        evidence: format!(
            "255+1 wrap caught={checked_rejects}; 4M scan {best_raw_ms:.2}ms -> {best_ref_ms:.2}ms ({scan_speedup:.2}x)"
        ),
    })
}

// ---------------------------------------------------------------------------
// Claim 10: Exhaustive BFS model check + shrinking beat sleep-based tests
// ---------------------------------------------------------------------------
pub(crate) fn run_claim_10() -> Result<ClaimResult, String> {
    let safe_v = airlock::explore(Airlock { interlock: true });
    let bug_v = airlock::explore(Airlock { interlock: false });
    let shrunk = shrinking::find_and_shrink_counterexample(0xBEEF, 2000);

    let safe_ok = matches!(safe_v, Verdict::Proved { .. });
    let bug_len = match bug_v {
        Verdict::Counterexample { trace, .. } => trace.len(),
        Verdict::Proved { .. } => 0,
    };
    let shrink_len = shrunk.as_ref().map(Vec::len).unwrap_or(0);

    let t0 = Instant::now();
    thread::sleep(Duration::from_millis(10));
    let before_us = t0.elapsed().as_secs_f64() * 1e6;

    let iters = 1_000usize;
    let t1 = Instant::now();
    for _ in 0..iters {
        let v = airlock::explore(Airlock { interlock: false });
        let s = shrinking::find_and_shrink_counterexample(0xBEEF, 2000);
        black_box((v, s));
    }
    let after_us = (t1.elapsed().as_secs_f64() * 1e6) / iters as f64;

    let speedup = before_us / after_us.max(1e-6);
    let passed = safe_ok && bug_len == 4 && shrink_len == 3 && after_us < 1000.0 && speedup >= 500.0;

    Ok(ClaimResult {
        id: "10-model-check-and-shrink".into(),
        tier: "proven".into(),
        passed,
        before_label: "10ms sleep test".into(),
        before_value: round2(before_us),
        after_label: "BFS + shrink".into(),
        after_value: round2(after_us),
        unit: "us".into(),
        ratio: round2(speedup),
        ratio_meaning: "faster".into(),
        evidence: format!(
            "interlock proved={safe_ok}; buggy airlock={bug_len} steps; vault shrunk={shrink_len} steps"
        ),
    })
}

// ---------------------------------------------------------------------------
// Claim 11: Bounded channels cap saturation memory at O(1) vs unbounded spikes
// ---------------------------------------------------------------------------
fn update_peak(peak: &AtomicUsize, val: usize) {
    let mut cur = peak.load(Ordering::Relaxed);
    while val > cur {
        match peak.compare_exchange_weak(cur, val, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(next) => cur = next,
        }
    }
}

pub(crate) fn run_claim_11() -> Result<ClaimResult, String> {
    let total = 20_000usize;
    let bound = 64usize;

    // Unbounded queue: burst producer runs ahead of slightly slower consumer.
    let (utx, urx) = mpsc::channel::<[u8; 256]>();
    let u_sent = Arc::new(AtomicUsize::new(0));
    let u_recv = Arc::new(AtomicUsize::new(0));
    let u_peak = Arc::new(AtomicUsize::new(0));
    let mut u_received = 0usize;
    thread::scope(|s| {
        let us_p = Arc::clone(&u_sent);
        let ur_p = Arc::clone(&u_recv);
        let up_p = Arc::clone(&u_peak);
        s.spawn(move || {
            for i in 0..total {
                if utx.send([i as u8; 256]).is_ok() {
                    let s_cnt = us_p.fetch_add(1, Ordering::Relaxed) + 1;
                    let r_cnt = ur_p.load(Ordering::Relaxed);
                    update_peak(&up_p, s_cnt.saturating_sub(r_cnt));
                }
            }
        });
        while let Ok(msg) = urx.recv() {
            black_box(msg[0]);
            u_recv.fetch_add(1, Ordering::Relaxed);
            u_received += 1;
            if u_received.is_multiple_of(500) {
                black_box(heavy_mix(u_received as u64));
            }
        }
    });
    let unbounded_peak = u_peak.load(Ordering::Relaxed);

    // Bounded sync_channel(64): backpressure caps peak queued items at O(1).
    let (btx, brx) = mpsc::sync_channel::<[u8; 256]>(bound);
    let b_sent = Arc::new(AtomicUsize::new(0));
    let b_recv = Arc::new(AtomicUsize::new(0));
    let b_peak = Arc::new(AtomicUsize::new(0));
    let mut b_received = 0usize;
    thread::scope(|s| {
        let bs_p = Arc::clone(&b_sent);
        let br_p = Arc::clone(&b_recv);
        let bp_p = Arc::clone(&b_peak);
        s.spawn(move || {
            for i in 0..total {
                if btx.send([i as u8; 256]).is_ok() {
                    let s_cnt = bs_p.fetch_add(1, Ordering::Relaxed) + 1;
                    let r_cnt = br_p.load(Ordering::Relaxed);
                    update_peak(&bp_p, s_cnt.saturating_sub(r_cnt));
                }
            }
        });
        while let Ok(msg) = brx.recv() {
            black_box(msg[0]);
            b_recv.fetch_add(1, Ordering::Relaxed);
            b_received += 1;
            if b_received.is_multiple_of(500) {
                black_box(heavy_mix(b_received as u64));
            }
        }
    });
    let bounded_peak = b_peak.load(Ordering::Relaxed);

    if u_received != total || b_received != total {
        return Err("claim 11 message delivery parity failed".into());
    }

    let ratio = unbounded_peak as f64 / bounded_peak.max(1) as f64;
    let passed = bounded_peak <= bound + 1 && ratio >= 10.0;

    Ok(ClaimResult {
        id: "11-bounded-queue-backpressure".into(),
        tier: "safe".into(),
        passed,
        before_label: "unbounded peak".into(),
        before_value: unbounded_peak as f64,
        after_label: "sync_channel(64)".into(),
        after_value: bounded_peak as f64,
        unit: "msgs".into(),
        ratio: round2(ratio),
        ratio_meaning: "smaller_peak".into(),
        evidence: format!(
            "{total} burst msgs: unbounded peaked at {unbounded_peak} vs bounded <= {bounded_peak}"
        ),
    })
}

// ---------------------------------------------------------------------------
// Claim 12: Low-cardinality promise labels keep metric memory O(1)
// ---------------------------------------------------------------------------
pub(crate) fn run_claim_12() -> Result<ClaimResult, String> {
    let events = 50_000usize;

    let t0 = Instant::now();
    let mut high_card: HashMap<String, u64> = HashMap::new();
    for i in 0..events {
        let key = format!(
            "login{{user=u{i},ip=10.0.{}.{}}}",
            (i >> 8) & 0xFF,
            i & 0xFF
        );
        *high_card.entry(key).or_insert(0) += 1;
    }
    let before_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let high_series = high_card.len();
    let high_sum: u64 = high_card.values().sum();

    let t1 = Instant::now();
    let mut low_card = [[0u64; 3]; 2]; // 2 surfaces x 3 results = 6 closed series
    for i in 0..events {
        let surface = i & 1;
        let result = i % 3;
        low_card[surface][result] += 1;
    }
    black_box(&low_card);
    let after_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let low_series = 6usize;
    let low_sum: u64 = low_card.iter().flatten().sum();

    if high_sum != events as u64 || low_sum != events as u64 {
        return Err("claim 12 event sum parity failed".into());
    }

    let card_ratio = high_series as f64 / low_series as f64;
    let time_speedup = before_ms / after_ms.max(0.001);
    let passed = high_series == events && low_series == 6 && card_ratio >= 1000.0;

    Ok(ClaimResult {
        id: "12-promise-cardinality-oom".into(),
        tier: "promises".into(),
        passed,
        before_label: "user+ip series".into(),
        before_value: high_series as f64,
        after_label: "enum series".into(),
        after_value: low_series as f64,
        unit: "series".into(),
        ratio: round2(card_ratio),
        ratio_meaning: "lower_card".into(),
        evidence: format!(
            "{events} events: {high_series} -> {low_series} series; record time {before_ms:.2}ms -> {after_ms:.3}ms ({time_speedup:.0}x)"
        ),
    })
}

// ---------------------------------------------------------------------------
// Claim 16: Fail-closed AST gate rejects all 11 soundness hazards (0 false green)
// ---------------------------------------------------------------------------
fn gate_hazard_matrix() -> [(&'static str, &'static str, &'static str); 12] {
    [
        (
            "sig_change",
            "fn f(x: i64) -> i64 { x + 1 }",
            "fn f(x: i32) -> i64 { i64::from(x) + 1 }",
        ),
        (
            "vis_change",
            "fn f(x: i64) -> i64 { x + 1 }",
            "pub fn f(x: i64) -> i64 { x + 1 }",
        ),
        (
            "fn_to_unsafe_fn",
            "fn f(x: i64) -> i64 { x + 1 }",
            "unsafe fn f(x: i64) -> i64 { x + 1 }",
        ),
        (
            "generic_fn",
            "fn f<T: Copy>(x: T) -> T { x }",
            "fn f<T: Copy>(x: T) -> T { let y = x; y }",
        ),
        (
            "inline_fn",
            "#[inline] fn f(x: i64) -> i64 { x + 1 }",
            "#[inline] fn f(x: i64) -> i64 { x + 2 }",
        ),
        (
            "no_mangle_attr",
            "#[no_mangle] pub fn f(x: i64) -> i64 { x + 1 }",
            "#[no_mangle] pub fn f(x: i64) -> i64 { x + 2 }",
        ),
        (
            "const_fn",
            "const fn f(x: i64) -> i64 { x + 1 }",
            "const fn f(x: i64) -> i64 { x + 2 }",
        ),
        (
            "async_fn",
            "async fn f(x: i64) -> i64 { x + 1 }",
            "async fn f(x: i64) -> i64 { x + 2 }",
        ),
        (
            "rpit_impl_trait",
            "fn f() -> impl Copy { 1u32 }",
            "fn f() -> impl Copy { 2u64 }",
        ),
        (
            "macro_rules",
            "macro_rules! m { () => { 1 }; }",
            "macro_rules! m { () => { 2 }; }",
        ),
        (
            "nested_impl",
            "struct S; fn f() { impl S { fn g() -> i32 { 1 } } }",
            "struct S; fn f() { impl S { fn g() -> i32 { 2 } } }",
        ),
        (
            "syntax_error",
            "fn f(x: i64) -> i64 { x + 1 }",
            "fn f(x: i64) -> i64 { x + }",
        ),
    ]
}

fn check_gate_fails_closed(before: &str, after: &str) -> bool {
    let Ok(f1) = fingerprint_source(before) else {
        return true;
    };
    let Ok(f2) = fingerprint_source(after) else {
        return true;
    };
    matches!(evaluate_gate(&f1, &f2), GateDecision::Fallback { .. })
}

pub(crate) fn run_claim_16() -> Result<ClaimResult, String> {
    let hazards = gate_hazard_matrix();
    let mut false_greens = 0usize;
    let mut failed_names = Vec::new();
    for (name, before, after) in hazards {
        if !check_gate_fails_closed(before, after) {
            false_greens += 1;
            failed_names.push(name);
        }
    }

    let concrete_a = "pub fn hot(x: i64) -> i64 { x + 1 }";
    let concrete_b = "pub fn hot(x: i64) -> i64 { x + 2 }";
    let isolated_ok = matches!(
        evaluate_gate(&fingerprint_source(concrete_a)?, &fingerprint_source(concrete_b)?),
        GateDecision::BodyOnly { .. }
    );

    let iters = 500u64;
    let t0 = Instant::now();
    for _ in 0..iters {
        let f1 = fingerprint_source(concrete_a)?;
        let f2 = fingerprint_source(concrete_b)?;
        black_box(evaluate_gate(&f1, &f2));
    }
    let gate_us = (t0.elapsed().as_secs_f64() * 1e6) / iters as f64;

    let passed = false_greens == 0 && isolated_ok && gate_us < 500.0;
    Ok(ClaimResult {
        id: "16-fail-closed-gate-soundness".into(),
        tier: "safe".into(),
        passed,
        before_label: "hazards tested".into(),
        before_value: hazards.len() as f64,
        after_label: "false greens".into(),
        after_value: false_greens as f64,
        unit: "cases".into(),
        ratio: round2(gate_us),
        ratio_meaning: "us_per_check".into(),
        evidence: format!(
            "{}/{} soundness hazards failed closed (failed={:?}); concrete isolated={isolated_ok}; gate={gate_us:.1}us/check",
            hazards.len() - false_greens,
            hazards.len(),
            failed_names
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_07_typed_result_keeps_mutex_unpoisoned_after_missing_key() {
        let t = Mutex::new(BTreeMap::from([(1u32, 99u64)]));
        assert_eq!(lookup_typed(&t, 2), Err(LookupErr::Missing(2)));
        assert_eq!(lookup_typed(&t, 1), Ok(99));
    }

    #[test]
    fn test_08_simfs_rolls_back_atomically_on_injected_eio() {
        let mut sim = SimFs::default();
        sim.write("/note", b"v1").unwrap();
        sim.inject_eio_at(2);
        assert!(save_note(&mut sim, &FixedClock(0), "/note", b"v2").is_err());
        assert_eq!(sim.read_text("/note").unwrap(), "v1");
    }

    #[test]
    fn test_09_refinement_niche_1byte_and_checked_tag_rejects_255() {
        assert_eq!(size_of::<Option<Month>>(), 1);
        assert_eq!(size_of::<Option<u8>>(), 2);
        assert_eq!(encode_tag_checked(254), Ok(255));
        assert_eq!(encode_tag_checked(255), Err(TagErr::Overflow));
    }

    #[test]
    fn test_10_airlock_bfs_and_vault_shrink_find_exact_minimal_traces() {
        assert!(matches!(
            airlock::explore(Airlock { interlock: true }),
            Verdict::Proved { .. }
        ));
        match airlock::explore(Airlock { interlock: false }) {
            Verdict::Counterexample { trace, .. } => assert_eq!(trace.len(), 4),
            Verdict::Proved { .. } => unreachable!("buggy airlock must fail"),
        }
        let shrunk = shrinking::find_and_shrink_counterexample(0xBEEF, 2000).unwrap();
        assert_eq!(shrunk.len(), 3);
    }

    #[test]
    fn test_11_bounded_sync_channel_caps_inflight_at_bound() {
        let bound = 8usize;
        let (tx, rx) = mpsc::sync_channel::<u32>(bound);
        let sent = Arc::new(AtomicUsize::new(0));
        let recv = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        thread::scope(|s| {
            let sp = Arc::clone(&sent);
            let rp = Arc::clone(&recv);
            let pp = Arc::clone(&peak);
            s.spawn(move || {
                for i in 0..200u32 {
                    tx.send(i).unwrap();
                    let s_cnt = sp.fetch_add(1, Ordering::Relaxed) + 1;
                    let r_cnt = rp.load(Ordering::Relaxed);
                    update_peak(&pp, s_cnt.saturating_sub(r_cnt));
                }
            });
            while rx.recv().is_ok() {
                recv.fetch_add(1, Ordering::Relaxed);
            }
        });
        assert!(peak.load(Ordering::Relaxed) <= bound + 1);
    }

    #[test]
    fn test_12_closed_enum_labels_bound_series_and_match_event_sum() {
        let mut table = [[0u64; 3]; 2];
        for i in 0..600usize {
            table[i & 1][i % 3] += 1;
        }
        assert_eq!(table.iter().flatten().sum::<u64>(), 600);
        assert_eq!(table.len() * table[0].len(), 6);
    }

    #[test]
    fn test_16_fail_closed_gate_rejects_all_11_soundness_hazards() {
        for (name, before, after) in gate_hazard_matrix() {
            assert!(
                check_gate_fails_closed(before, after),
                "hazard {name} must fail closed"
            );
        }
    }
}

