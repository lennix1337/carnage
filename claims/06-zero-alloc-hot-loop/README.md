# Claim 06: Hoisted Reusable Buffers Eliminate Hot-Loop Heap Allocations

- **Tier:** `fast` (Work & Memory Floor)
- **Origin:** TigerStyle static/pre-allocated buffers and Zig explicit allocation
- **Status:** `claims_bench` verifies `06-zero-alloc-hot-loop`.

## Hypothesis
Calling `format!()` or creating a new `String` or `Vec` inside a hot loop triggers one heap allocation and free per iteration.
Hoisting one `String::with_capacity` outside the loop and calling `.clear()` performs **0** heap allocations inside the loop.
This buffer reuse reduces loop runtime.

## Before / After
```rust
// Before: allocates and frees a fresh String on every iteration
for i in 0..n {
    let s = format!("key:{i}:val:{}", i * 7);
    checksum ^= fnv1a(s.as_bytes());
}

// After: reuses one pre-allocated buffer -> 0 heap allocations in loop
let mut buf = String::with_capacity(64);
for i in 0..n {
    buf.clear();
    let _ = write!(&mut buf, "key:{i}:val:{}", i * 7);
    checksum ^= fnv1a(buf.as_bytes());
}
```

## Proof Method
1. A counting `#[global_allocator]` wrapper inside `claims_bench` counts exact heap allocations during 200,000 loop iterations.
2. The test verifies byte-identical checksums between both loops.
3. The benchmark confirms **0** loop allocations for the hoisted buffer versus `200,000` for `format!()`, and measures the speedup.

## Falsification Condition
This claim fails if `buf.clear()` allocates `> 0` times inside the loop.
This claim also fails if a future Rust or LLVM escape-analysis pass stack-allocates `format!()` buffers with 0 heap allocations.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 06-zero-alloc-hot-loop
```
