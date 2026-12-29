# Claim 23: Pre-Sized Single `Vec::with_capacity` vs Reallocation and Double-Copy Storm

- **Pack:** `fast` (`hot`)
- **Hardware physics:** Building a large payload with an unsized `Vec::new()` triggers exponential reallocations and 16 KiB or 4 KiB page faults. A second `out.extend_from_slice(&body)` copy adds redundant multi-megabyte `memcpy` traffic. Pre-computing the exact aligned size lets the program allocate a single buffer. In `spacetime`, this change reduced the 50 MP RAW `rake` LZ4 encode time from `175.31 ms` to `8.08 ms` (`21.70x` faster).
- **Verification:** `cargo run --release --bin claims_bench -- --filter 23`
