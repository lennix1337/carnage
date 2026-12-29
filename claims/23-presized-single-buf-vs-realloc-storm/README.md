# Claim 23: Pre-Sized Single `Vec::with_capacity` vs Reallocation and Double-Copy Storm

- **Pack:** `fast` (`hot`)
- **Hardware physics:** Building a large payload via un-sized `Vec::new()` plus a second `out.extend_from_slice(&body)` copy triggers exponential reallocations, 16 KiB/4 KiB page faults, and redundant multi-megabyte `memcpy` traffic. Pre-computing exact aligned size and allocating one buffer cut `spacetime` 50 MP RAW `rake` LZ4 encode from `175.31 ms` to `8.08 ms` (`21.70x` faster).
- **Verification:** `cargo run --release --bin claims_bench -- --filter 23`
