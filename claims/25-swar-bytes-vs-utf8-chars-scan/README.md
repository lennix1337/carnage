# Claim 25: SWAR `u64` Byte Scan vs `str::chars()` UTF-8 Decoding

- **Pack:** `fast` (`hot`)
- **Hardware physics:** Iterating `str::chars()` decodes variable-length UTF-8 byte sequences one scalar character at a time. Scanning `.as_bytes().as_chunks::<8>()` with branchless `u64` SWAR masks checks 8 ASCII delimiter bytes per cycle with zero `unsafe`.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 25`
