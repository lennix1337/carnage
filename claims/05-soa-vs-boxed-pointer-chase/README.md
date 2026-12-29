# Claim 05: Contiguous SoA Outperforms Pointer-Chasing `Vec<Box<T>>`

- **Tier:** `fast` (Locality & Hardware Floor)
- **Origin:** Blood `@derive(SoA)`, Zig `MultiArrayList`, and `make-it-better` Layer 2 Locality
- **Status:** `claims_bench` verifies `05-soa-vs-boxed-pointer-chase`.

## Hypothesis
A Structure-of-Arrays (SoA) scan reads only hot fields sequentially through hardware prefetchers.
A `Vec<Box<T>>` scan chases heap pointers and loads cold fields into the cache.
Contiguous SoA scans therefore run faster than pointer-chasing `Vec<Box<T>>` scans.

## Before / After
```rust
// Before: one pointer chase + full 128B struct load per item
struct Star { x: f32, mass: f32, cold_meta: [u64; 14] }
let items: Vec<Box<Star>>;

// After: hot fields packed contiguously in separate arrays
struct StarSoA { x: Vec<f32>, mass: Vec<f32>, cold_meta: Vec<[u64; 14]> }
```

## Proof Method
1. The benchmark allocates 250,000 `Star` records in a shuffled `Vec<Box<Star>>` and in a contiguous `StarSoA`.
2. The test runs the same hot reduction (`sum(x * mass)`) over all elements and verifies floating-point parity.
3. The benchmark measures ns/element and effective bandwidth against the host 1-core memory bandwidth floor.

## Falsification Condition
This claim fails if `StarSoA` is less than 2x faster than a shuffled `Vec<Box<Star>>` on working sets larger than the L2 cache.
The performance gap shrinks for small collections that fit in the L1 cache.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 05-soa-vs-boxed-pointer-chase
```
