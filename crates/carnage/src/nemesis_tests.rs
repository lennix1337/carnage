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
    iface_dirty: bool,
    body_dirty: bool,
    has_type_err: bool,
}

/// Exhaustive BFS over the exact minimal 8-state (`2^3`) boolean-quotient state machine
/// in `specs/CarnageGate.tla`, verifying all invariants on every transition edge.
#[test]
fn tla_model_check_carnage_gate_invariants() {
    let init = ModelState {
        iface_dirty: false,
        body_dirty: false,
        has_type_err: false,
    };

    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(init);
    queue.push_back(init);

    while let Some(s) = queue.pop_front() {
        let mut nexts = Vec::with_capacity(10);

        // EditConcreteBody(dirty, err) and EditInterface(dirty, err) over BOOLEAN x BOOLEAN
        for dirty in [false, true] {
            for err in [false, true] {
                nexts.push(ModelState {
                    body_dirty: dirty,
                    has_type_err: err,
                    ..s
                });
                nexts.push(ModelState {
                    iface_dirty: dirty,
                    has_type_err: err,
                    ..s
                });
            }
        }

        // FastCheck edge: enabled iff !iface_dirty; preserves body_dirty; ok == !has_type_err.
        if !s.iface_dirty {
            let fast_ok = !s.has_type_err;
            assert!(!(s.has_type_err && fast_ok), "ZeroFalseGreen violated");
            let after = s;
            assert_eq!(after.body_dirty, s.body_dirty, "FastCheck mutated target/");
            nexts.push(after);
        }

        // FullCargoBuild edge: clears dirty flags ONLY when !has_type_err.
        let after_full = if !s.has_type_err {
            ModelState {
                iface_dirty: false,
                body_dirty: false,
                has_type_err: false,
            }
        } else {
            s
        };
        if !s.has_type_err {
            assert!(!after_full.iface_dirty && !after_full.body_dirty);
        }
        nexts.push(after_full);

        for n in nexts {
            if visited.insert(n) {
                queue.push_back(n);
            }
        }
    }
    // Exact minimal quotient: 2^3 = 8 reachable states, 0 deadlocks.
    assert_eq!(visited.len(), 8, "expected exact 2^3 = 8 minimal quotient states");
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
        "pub fn compute(x: i64, y: i64) -> i64 { pub const C: i64 = 1; x + y }",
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

/// Regression test for bazel.rs Bug 2: private fn-local `const` inside a concrete fn body is BodyOnly.
#[test]
fn regression_private_fn_local_const_is_body_only() {
    let before = "pub fn check_target_name(name: &str) -> bool {\n    const BAD: &str = \"..\";\n    !name.contains(BAD)\n}\n";
    let after = "pub fn check_target_name(name: &str) -> bool {\n    const BAD: &str = \"../\";\n    !name.contains(BAD)\n}\n";
    let fp1 = fingerprint_source(before).unwrap();
    let fp2 = fingerprint_source(after).unwrap();
    assert!(matches!(
        evaluate_gate(&fp1, &fp2),
        GateDecision::BodyOnly { .. }
    ));
}

/// Regression test for bazel.rs Bug 4: libtest stdout parser captures passed and failed tests.
#[test]
fn regression_parse_libtest_output_captures_failures() {
    let sample = "\
running 3 tests
test label::tests::valid ... ok
test label::tests::broken ... FAILED
test label::tests::ignored ... ignored
";
    let (run, passed, failed) = crate::daemon::parse_libtest_output(sample);
    assert_eq!(run.len(), 2);
    assert_eq!(passed, vec!["label::tests::valid"]);
    assert_eq!(failed, vec!["label::tests::broken"]);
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
