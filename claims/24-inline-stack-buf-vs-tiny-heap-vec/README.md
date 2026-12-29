# Claim 24: Inline Stack Array `[T; 8]` vs Heap `Vec` for Tiny Hot Batches

- **Pack:** `fast` (`hot`)
- **Hardware physics:** Allocating a 1 to 8 element `Vec` inside a hot loop pays allocator lock/freelist overhead and pollutes L1d cache on every iteration. A fixed stack buffer `[T; 8]` keeps working state in registers and L1 stack memory with zero heap traffic.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 24`
