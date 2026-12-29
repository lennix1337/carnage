# Claim 30: Lock-Free Seqlock vs `RwLock` and `Mutex` for Read-Heavy Snapshots

- **Scope:** `apple-silicon`
- **Hardware physics:** On Apple M5 Ultra's 128 B L2 coherence domain, `std::sync::RwLock` is **3x to 4x slower than `Mutex`** for short read-heavy critical sections because every reader writes to the shared reader-count atomic. For small `Copy` snapshots (clock, metrics, camera/config state), a `#[repr(align(128))]` Seqlock performs zero atomic writes on the read path, beating `RwLock` by **16x** and `Mutex` by **5x**. (Only use Seqlocks for `Copy` data with atomic fields; use `Mutex` or `ArcSwap` for heap-owning structs.)
- **Verification:** `cargo run --release --bin claims_bench -- --filter 30`
