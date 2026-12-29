# Claim 25: Blocked `4x16B` SIMD Byte Scan vs `str::chars()` UTF-8 Decoding

- **Pack:** `fast` (`hot`)
- **Rule:** `hot <file>::<fn>::chars_unwrap_in_loop`
- **Hardware physics:** `str::chars()` decodes variable-length UTF-8 byte sequences one scalar character at a time. A blocked `.as_bytes().chunks(255 * 64)` loop feeds four independent `[u8; 16]` SIMD accumulators with zero `unsafe` code. This layout reaches `71–108 GB/s`, near the L2 and SLC memory floor.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 25`
