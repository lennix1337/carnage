# Claim 08: Sans-IO Capability Traits Run Fault-Injection Tests 100x+ Faster Than OS I/O

- **Tier:** `safe` (Explicit Capabilities / `sans_io`)
- **Origin:** Blood typed effects (`needs { Fs, Clock }`) and [effects_and_simd.rs](../../examples/src/effects_and_simd.rs)
- **Status:** `claims_bench` verifies `08-sans-io-deterministic-sim`.

## Hypothesis
Passing narrow `Fs` and `Clock` traits lets tests inject deterministic `SimFs` and `EIO` disk faults in memory.
These in-memory tests run more than 100x faster than OS filesystem tests.
They also exercise atomic-rollback failure paths that real OS filesystems rarely trigger on demand.

## Before / After
```rust
// Before: touches real OS disk + wall clock in every test
std::fs::write(&tmp_path, b"payload")?;
let ts = std::time::SystemTime::now();

// After: explicit Fs + Clock traits -> in-memory SimFs with injected EIO fault
let mut fs = SimFs::default();
fs.inject_eio_at(2);
assert!(save_note(&mut fs, &FixedClock(0), "/note", b"second").is_err());
```

## Proof Method
1. The benchmark runs 500 write-and-verify iterations against a real temporary directory using `std::fs::write` and `read`.
2. The benchmark runs 500 iterations of `blood_examples::effects_and_simd::save_note` over `SimFs` with deterministic `EIO` rollback verification.
3. The test verifies that `SimFs` preserves original data during injected `EIO` faults.
4. The benchmark measures the µs/op speedup between OS filesystem tests and sans-IO simulation.

## Falsification Condition
This claim fails if `SimFs` is less than 20x faster than real OS filesystem writes.
This claim also fails if OS kernels eliminate syscall and VFS page-cache overhead.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 08-sans-io-deterministic-sim
```
