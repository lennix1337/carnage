# Claim 21: Per-Thread Sharded Reduction vs Shared `AtomicU64` Contention

- **Pack:** `fast` (`hot`)
- **Hardware physics:** Concurrent `AtomicU64::fetch_add` on hot histogram buckets bounces 128 B cache lines across Apple M5 Ultra UltraFusion dies (and 64 B lines on Zen 4 `ser9`). Accumulating into a thread-local `[u64; 256]` array and merging once eliminates all coherence traffic.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 21`
