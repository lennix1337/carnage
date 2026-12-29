# Claim 18: Flat Contiguous `Vec<T>` + Offsets vs Jagged `Vec<Vec<T>>`

- **Pack:** `fast` (`hot`)
- **Rule:** `hot <file>::<item>::jagged_vec`
- **Hardware physics:** A jagged `Vec<Vec<T>>` allocates one heap block per row and chases pointers across cache lines. A flat `data: Vec<T>` plus `offsets: Vec<u32>` uses two contiguous buffers and saturates the hardware prefetcher.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 18`
