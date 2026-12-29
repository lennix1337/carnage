# Claim 13: Striding Clock Reads Eliminates Hot-Poll Time-Syscall Tax

- **Tier:** `fast` (Zero-Wait Hardware Floor)
- **Origin:** StarLift commits `00ea8010f` (*skip GUI tick and clock reads on empty serial peek*) and `31b5b9e5f` (*pace virtual clock reads*)
- **Status:** Tracked programmatically in `claims_bench` (`13-clock-syscall-in-hot-loop`)

## Hypothesis
Calling `SystemTime::now()` or `Instant::now()` on every iteration of a hot polling loop pays a timer-read/vDSO tax on every empty poll. Checking the clock every 64th poll (strided check) cuts loop overhead dramatically while keeping deadline checks sub-microsecond.

## Before / After
```rust
// Before: reads OS clock on every empty poll iteration
for _ in 0..n {
    let now = Instant::now();
    if now >= deadline { break; }
}

// After: strides clock reads every 64 iterations
for i in 0..n {
    if (i & 63) == 0 && Instant::now() >= deadline { break; }
}
```

## Proof Method
1. Runs 500,000 empty poll iterations checking `Instant::now() >= deadline` on every iteration vs striding `(i & 63) == 0`.
2. Verifies identical completion behavior and measures ns/poll speedup against the probed host clock-read floor.

## Falsification Condition (When This Stops Holding)
This claim fails if `Instant::now()` drops to ~1 cycle (matching a single integer mask) so striding yields less than 3x speedup.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 13-clock-syscall-in-hot-loop
```
