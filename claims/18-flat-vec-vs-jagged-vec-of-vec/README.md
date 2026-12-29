# Claim 18: Flat Contiguous `Vec<T>` + Offsets vs Jagged `Vec<Vec<T>>`

- **Pack:** `fast` (`hot`)
- **Rule:** `hot <file>::<item>::jagged_vec`
- **Hardware physics:** A jagged `Vec<Vec<T>>` allocates one heap block for each row. Reading the rows chases pointers across separate cache lines. A flat `data: Vec<T>` buffer with an `offsets: Vec<u32>` index uses two contiguous allocations. Sequential reads across those buffers saturate the hardware prefetcher.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 18`
