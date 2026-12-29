# Claim 24: Inline Stack Array `[T; 8]` vs Heap `Vec` for Tiny Hot Batches

- **Pack:** `fast` (`hot`)
- **Hardware physics:** Allocating a 1-to-8-element `Vec` inside a hot loop pays allocator lock and freelist overhead on every iteration. Each heap allocation also pollutes the L1d cache. A fixed `[T; 8]` stack buffer keeps the working state in registers and L1 stack memory. This stack layout produces zero heap traffic.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 24`
