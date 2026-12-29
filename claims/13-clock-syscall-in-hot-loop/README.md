# Claim 13: Striding Clock Reads Eliminates the Hot-Poll Time-Syscall Tax

- **Tier:** `fast` (Zero-Wait Hardware Floor)
- **Origin:** StarLift commits `00ea8010f` (*skip GUI tick and clock reads on empty serial peek*) and `31b5b9e5f` (*pace virtual clock reads*)
- **Status:** `claims_bench` tracks this claim programmatically as `13-clock-syscall-in-hot-loop`.

## Hypothesis
A hot polling loop pays a timer-read or vDSO cost when it calls `SystemTime::now()` or `Instant::now()` on every empty poll. A strided check reads the clock on every 64th poll. This stride reduces the loop overhead. Each deadline check stays sub-microsecond.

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
1. The benchmark runs 500,000 empty poll iterations that check `Instant::now() >= deadline` on every iteration.
2. The benchmark compares that loop against a strided loop that checks `(i & 63) == 0`.
3. The test verifies identical completion behavior for both loops.
4. The benchmark measures the `ns/poll` speedup against the probed host clock-read floor.

## Falsification Condition (When This Claim Fails)
This claim fails if `Instant::now()` takes ~1 cycle (matching a single integer mask) and striding yields less than a 3x speedup.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 13-clock-syscall-in-hot-loop
```
