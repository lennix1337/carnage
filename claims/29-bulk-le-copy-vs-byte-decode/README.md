# Claim 29: Bulk Little-Endian Chunk Decode vs Per-Element `Vec::push`

- **Scope:** `general`
- **Hardware physics:** Decoding a 32 MiB sensor or wire plane one `u16::from_le_bytes` `Vec::push` at a time checks capacity and writes one element per iteration. Pre-allocating the output slice and decoding 8-element chunks (`from_ne_bytes` on little-endian hosts) compiles to vectorized bulk copies.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 29`
