# Claim 25: Blocked `4x16B` SIMD Byte Scan vs `str::chars()` UTF-8 Decoding

- **Pack:** `fast` (`hot`)
- **Rule:** `hot <file>::<fn>::chars_unwrap_in_loop`
- **Hardware physics:** Iterating `str::chars()` decodes variable-length UTF-8 byte sequences one scalar character at a time. Blocking `.as_bytes().chunks(255 * 64)` into four independent `[u8; 16]` SIMD accumulators hits `71–108 GB/s` (near the L2/SLC floor) with zero `unsafe`.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 25`
