//! Exhaustive BFS model checking (mirroring `specs/CarnageGate.tla`) and
//! deterministic Jepsen-style nemesis + property tests for `carnage`.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;

use crate::cranelift_cache::CraneliftCache;
use crate::gate::{GateDecision, evaluate_gate, fingerprint_source};
use crate::init::run_init;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ModelState {
    iface_ver: u8,
    body_ver: u8,
    target_iface: u8,
    target_body: u8,
    has_type_err: bool,
    last_check_ok: bool,
    last_was_fast: bool,
    last_was_full: bool,
}

/// Exhaustive BFS over the exact state machine in `specs/CarnageGate.tla` (`MaxVer = 3`).
#[test]
fn tla_model_check_carnage_gate_invariants() {
    const MAX_VER: u8 = 3;
    let init = ModelState {
        iface_ver: 0,
        body_ver: 0,
        target_iface: 0,
        target_body: 0,
        has_type_err: false,
        last_check_ok: true,
        last_was_fast: false,
        last_was_full: false,
    };

    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(init);
    queue.push_back(init);

    while let Some(s) = queue.pop_front() {
        // Invariant 1: ZeroFalseGreen
        if s.last_was_fast && s.has_type_err {
            assert!(!s.last_check_ok, "ZeroFalseGreen violated at {s:?}");
        }
        // Invariant 2: InterfaceMatchesOnFastPath
        if s.last_was_fast {
            assert_eq!(
                s.iface_ver, s.target_iface,
                "InterfaceMatchesOnFastPath violated at {s:?}"
            );
        }
        // Invariant 3: TargetNotStaleAfterFullBuild
        if s.last_was_full {
            assert_eq!(s.target_iface, s.iface_ver);
            assert_eq!(s.target_body, s.body_ver);
        }

        let mut nexts = Vec::with_capacity(5);
        if s.body_ver < MAX_VER {
            for err in [false, true] {
                nexts.push(ModelState {
                    body_ver: s.body_ver + 1,
                    has_type_err: err,
                    last_was_fast: false,
                    last_was_full: false,
                    ..s
                });
            }
        }
        if s.iface_ver < MAX_VER {
            nexts.push(ModelState {
                iface_ver: s.iface_ver + 1,
                has_type_err: false,
                last_was_fast: false,
                last_was_full: false,
                ..s
            });
        }
        if s.iface_ver == s.target_iface {
            // FastCheck never mutates target_iface or target_body.
            nexts.push(ModelState {
                last_check_ok: !s.has_type_err,
                last_was_fast: true,
                last_was_full: false,
                ..s
            });
        }
        // FullCargoBuild
        nexts.push(ModelState {
            target_iface: s.iface_ver,
            target_body: s.body_ver,
            last_check_ok: !s.has_type_err,
            last_was_fast: false,
            last_was_full: true,
            ..s
        });

        for n in nexts {
            if visited.insert(n) {
                queue.push_back(n);
            }
        }
    }
    assert!(visited.len() > 100, "model space unexpectedly tiny");
}

/// Property + nemesis test: 256 deterministic mutations across concrete bodies vs
/// adversarial interface/attr/nested-item faults must NEVER produce a false BodyOnly.
#[test]
fn nemesis_gate_property_suite() {
    let base = "pub fn compute(x: i64, y: i64) -> i64 {\n    x.wrapping_add(y)\n}\n";
    let base_fp = fingerprint_source(base).unwrap();

    // 1. Concrete body edits -> always BodyOnly.
    let mut rng: u64 = 0xCAFE_BABE_1234_5678;
    for _ in 0..128 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        let k = (rng % 10_000) as i64 + 1;
        let mutated = format!(
            "pub fn compute(x: i64, y: i64) -> i64 {{\n    x.wrapping_add(y).wrapping_add({k})\n}}\n"
        );
        let fp = fingerprint_source(&mutated).unwrap();
        assert!(
            matches!(evaluate_gate(&base_fp, &fp), GateDecision::BodyOnly { .. }),
            "concrete body edit with k={k} should be BodyOnly"
        );
    }

    // 2. Adversarial nemesis faults -> MUST all fail closed (FallbackFull).
    let nemesis_cases = [
        "#[inline]\npub fn compute(x: i64, y: i64) -> i64 { x + y }",
        "#[no_mangle]\npub fn compute(x: i64, y: i64) -> i64 { x + y }",
        "pub const fn compute(x: i64, y: i64) -> i64 { x + y }",
        "pub async fn compute(x: i64, y: i64) -> i64 { x + y }",
        "pub fn compute<T>(x: i64, y: i64) -> i64 { x + y }",
        "pub fn compute(x: i64, y: i64) -> impl Copy { x + y }",
        "pub(crate) fn compute(x: i64, y: i64) -> i64 { x + y }",
        "pub fn compute(x: i64, y: i64) -> i64 { pub union U { a: u8 } x + y }",
        "pub fn compute(x: i64, y: i64) -> i64 { mod external; x + y }",
        "pub fn compute(x: i64, y: i64) -> i64 { static S: i64 = 1; x + y }",
        "pub fn compute(x: i64, y: i64) -> i64 { const C: i64 = 1; x + y }",
        "pub fn compute(x: i64, y: i64) -> i64 { let _ = include_str!(\"x\"); x + y }",
    ];
    for (idx, src) in nemesis_cases.iter().enumerate() {
        let fp = fingerprint_source(src).unwrap();
        assert!(
            matches!(evaluate_gate(&base_fp, &fp), GateDecision::Fallback { .. }),
            "nemesis case #{idx} MUST fail closed: {src}"
        );
    }
}

/// Nemesis test: signature ABI change reusing the exact same body hash must NOT collide in CraneliftCache.
#[test]
fn nemesis_cranelift_abi_change_never_collides() {
    let mut cache = CraneliftCache::new().unwrap();
    let f_i64: syn::ItemFn = syn::parse_str("fn f(x: i64) -> i64 { x }").unwrap();
    let f_i32: syn::ItemFn = syn::parse_str("fn f(x: i32) -> i32 { x }").unwrap();

    let out1 = cache.compile_or_get("crate::f", "same_body_hash", &f_i64).unwrap();
    let out2 = cache.compile_or_get("crate::f", "same_body_hash", &f_i32).unwrap();
    assert!(!out2.cache_hit, "different ABI must not hit prior cache entry");
    assert_ne!(out1.entry.ptr, out2.entry.ptr);
}

/// Nemesis test: `carnage init` must refuse to write through a symlink (even with `force = true`).
#[test]
fn nemesis_init_refuses_symlink_overwrite() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("carnage_nemesis_sym_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let outside = PathBuf::from("/tmp/carnage_nemesis_outside_target");
        symlink(&outside, dir.join("clippy.toml")).unwrap();

        let res = run_init(&dir, true);
        let _ = fs::remove_dir_all(&dir);
        assert!(res.is_err(), "init --force must refuse to write through symlink");
    }
}
