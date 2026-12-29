# Claim 33: `64 B` Chunked SIMD `\r\n` Framing Scan vs `slice.windows(2).position`

- **Scope:** `general`
- **Hardware physics:** Scanning protocol or HTTP buffers with `windows(2).position` checks one byte pair per iteration. Scanning 64 bytes at a time via `as_chunks::<64>()` (`hit |= u8::from(b == b'\r')`) and confirming `\n` on hits auto-vectorizes to NEON/AVX compares, hitting `85–107 GB/s` (matching hand-written `unsafe` NEON and beating 4-way `u64` SWAR) with zero `unsafe`.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 33`
