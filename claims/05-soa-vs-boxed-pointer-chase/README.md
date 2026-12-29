# Claim 05: Contiguous SoA Outperforms Pointer-Chasing `Vec<Box<T>>`

- **Tier:** `fast` (Locality & Hardware Floor)
- **Origin:** Blood `@derive(SoA)` + Zig `MultiArrayList` + `make-it-better` Layer 2 Locality
- **Status:** Tracked programmatically in `claims_bench` (`05-soa-vs-boxed-pointer-chase`)

## Hypothesis
Scanning contiguous Structure-of-Arrays (SoA) columns reads only the hot fields sequentially through hardware prefetchers, outperforming pointer-chasing `Vec<Box<T>>` (heap indirection + cold-field cache pollution) by a large factor.

## Before / After
```rust
// Before: one pointer chase + full 128B struct load per item
struct Star { x: f32, mass: f32, cold_meta: [u64; 14] }
let items: Vec<Box<Star>>;

// After: hot fields packed contiguously in separate arrays
struct StarSoA { x: Vec<f32>, mass: Vec<f32>, cold_meta: Vec<[u64; 14]> }
```

## Proof Method
1. Allocates 250,000 `Star` records in shuffled `Vec<Box<Star>>` vs contiguous `StarSoA`.
2. Runs the exact same hot reduction (`sum(x * mass)`) over all elements and verifies floating-point parity.
3. Measures ns/element and effective bandwidth against the host 1-core memory bandwidth floor.

## Falsification Condition (When This Stops Holding)
This claim fails if `StarSoA` is less than 2x faster than shuffled `Vec<Box<Star>>` on working sets exceeding L2 cache. For tiny collections that stay inside L1 cache, the gap shrinks.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 05-soa-vs-boxed-pointer-chase
```
