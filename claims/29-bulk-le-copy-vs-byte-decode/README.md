# Claim 29: Bulk Little-Endian Chunk Decode vs Per-Element `Vec::push`

- **Scope:** `general`
- **Rule:** `hot <file>::<fn>::push_from_le_bytes`
- **Hardware physics:** Decoding a 32 MiB sensor or wire plane one `u16::from_le_bytes` `Vec::push` at a time checks capacity and writes one element per iteration. Pre-allocating the output slice and decoding 32-element `as_chunks::<64>()` / `as_chunks_mut::<32>()` blocks hits `117–126 GB/s` traffic (~85–96% of 1-core copy floor) with zero `unsafe`.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 29`
