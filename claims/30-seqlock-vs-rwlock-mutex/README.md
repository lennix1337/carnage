# Claim 30: Lock-Free Seqlock vs `RwLock` and `Mutex` for Read-Heavy Snapshots

- **Scope:** `apple-silicon`
- **Hardware physics:** On Apple M5 Ultra's 128 B L2 coherence domain, `std::sync::RwLock` runs **3x to 4x slower than `Mutex`** on short read-heavy critical sections. Every reader writes to the shared reader-count atomic. For small `Copy` snapshots such as clock, metrics, camera, or config state, a `#[repr(align(128))]` Seqlock performs zero atomic writes on the read path. This Seqlock beats `RwLock` by **16x** and beats `Mutex` by **5x**. Use a Seqlock only for `Copy` data with atomic fields. Use `Mutex` or `ArcSwap` for heap-owning structs.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 30`
