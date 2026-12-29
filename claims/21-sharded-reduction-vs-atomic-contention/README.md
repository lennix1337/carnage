# Claim 21: Per-Thread Sharded Reduction vs Shared `AtomicU64` Contention

- **Pack:** `fast` (`hot`)
- **Hardware physics:** Concurrent `AtomicU64::fetch_add` calls on hot histogram buckets bounce cache lines across CPU cores. These transfers move 128 B lines across Apple M5 Ultra UltraFusion dies and 64 B lines on Zen 4 `ser9`. Each thread can accumulate counts into a thread-local `[u64; 256]` array instead. Merging the thread-local arrays once at the end eliminates all coherence traffic.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 21`
