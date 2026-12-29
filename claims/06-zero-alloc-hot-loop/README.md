# Claim 06: Hoisted Reusable Buffers Eliminate Hot-Loop Heap Allocations

- **Tier:** `fast` (Work & Memory Floor)
- **Origin:** TigerStyle static/pre-allocated buffers + Zig explicit allocation
- **Status:** Tracked programmatically in `claims_bench` (`06-zero-alloc-hot-loop`)

## Hypothesis
Calling `format!()` or allocating a new `String`/`Vec` inside a hot loop triggers one heap allocation and free per iteration. Hoisting a single `String::with_capacity` outside the loop and calling `.clear()` hits **0** heap allocations inside the loop and runs significantly faster.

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
1. Uses a counting `#[global_allocator]` wrapper inside `claims_bench` to count exact heap allocations during 200,000 loop iterations.
2. Verifies byte-identical checksums between both loops.
3. Proves hoisted buffer performs **0** allocations in the loop (vs `200,000` for `format!()`) and measures speedup.

## Falsification Condition (When This Stops Holding)
This claim fails if `buf.clear()` allocates > 0 times inside the loop, or if a future Rust/LLVM escape-analysis pass promotes `format!()` buffers onto the stack and drops allocation count to 0.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 06-zero-alloc-hot-loop
```
