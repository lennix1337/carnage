# Claim 22: Row-Major Contiguous Scan vs Column-Strided 2D Walk

- **Pack:** `fast` (`hot`)
- **Hardware physics:** Walking a row-major 2D matrix or image column-by-column reads 4 bytes out of each 128 B cache line (97% wasted bandwidth) and defeats the hardware spatial prefetcher. Row-major slice iteration saturates cache lines and enables SIMD.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 22`
