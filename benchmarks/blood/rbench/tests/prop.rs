#![forbid(unsafe_code)]

use proptest::prelude::*;
use rbench::fold_sum;

fn ref_fold_sum(seed: u64) -> u64 {
    let mut v = seed & 0xffff;
    for _ in 0..64 {
        v = (v.wrapping_mul(1664525).wrapping_add(1013904223)) & 0xffff;
    }
    let n = seed + 10;
    let tri = (n * (n + 1)) / 2;
    (v * 31 + tri * 17) & 0xffff
}

proptest! {
    #[test]
    fn prop_fold_sum_matches_reference_bounded_and_deterministic(seed in 0u64..100_000) {
        let a = fold_sum(seed);
        let b = fold_sum(seed);
        prop_assert_eq!(a, b);
        prop_assert!(a < 65536);
        prop_assert_eq!(a, ref_fold_sum(seed));
    }
}
