# Claim 22: Row-Major Contiguous Scan vs Column-Strided 2D Walk

- **Pack:** `fast` (`hot`)
- **Hardware physics:** A column-by-column walk over a row-major 2D matrix or image reads only 4 bytes from each 128 B cache line. This stride wastes 97% of the cache-line bandwidth. The large stride also defeats the hardware spatial prefetcher. Row-major slice iteration uses every byte in each cache line. Contiguous row-major loads also enable SIMD vectorization.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 22`
