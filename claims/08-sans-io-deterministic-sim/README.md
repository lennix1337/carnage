# Claim 08: Sans-IO Capability Traits Run Fault-Injection Tests 100x+ Faster Than OS I/O

- **Tier:** `safe` (Explicit Capabilities / `sans_io`)
- **Origin:** Blood typed effects (`needs { Fs, Clock }`) + [effects_and_simd.rs](../../examples/src/effects_and_simd.rs)
- **Status:** Tracked programmatically in `claims_bench` (`08-sans-io-deterministic-sim`)

## Hypothesis
Passing narrow `Fs` and `Clock` traits lets tests inject deterministic `SimFs` + `EIO` disk faults purely in memory, running orders of magnitude faster than real OS filesystem tests while exercising atomic-rollback failure paths that OS filesystems rarely trigger on demand.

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
1. Runs 500 iterations of writing + verifying a note against a real temp directory (`std::fs::write` + `read`) vs 500 iterations of `blood_examples::effects_and_simd::save_note` over `SimFs` with deterministic `EIO` rollback verification.
2. Verifies `SimFs` preserves original data on injected `EIO` faults.
3. Measures real µs/op speedup between OS filesystem tests and sans-IO simulation.

## Falsification Condition (When This Stops Holding)
This claim fails if `SimFs` is less than 20x faster than real OS filesystem writes, or if OS kernels eliminate syscall + VFS page-cache overhead.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 08-sans-io-deterministic-sim
```
