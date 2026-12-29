# Claim 29: Bulk Little-Endian Chunk Decode vs Per-Element `Vec::push`

- **Scope:** `general`
- **Rule:** `hot <file>::<fn>::push_from_le_bytes`
- **Hardware physics:** A per-element `u16::from_le_bytes` loop with `Vec::push` decodes a 32 MiB sensor or wire plane one element at a time. Each iteration checks vector capacity and writes a single element. Pre-allocating the output slice removes per-element capacity checks. A 32-element block loop over `as_chunks::<64>()` and `as_chunks_mut::<32>()` reaches `117–126 GB/s` of memory traffic with zero `unsafe` code. This rate matches ~85–96% of the 1-core copy floor.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 29`
