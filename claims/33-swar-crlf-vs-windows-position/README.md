# Claim 33: `64 B` Chunked SIMD `\r\n` Framing Scan vs `slice.windows(2).position`

- **Scope:** `general`
- **Hardware physics:** A `windows(2).position` scan over protocol or HTTP buffers checks one byte pair per iteration. A 64-byte `as_chunks::<64>()` loop accumulates `hit |= u8::from(b == b'\r')` and verifies `\n` only on a match. LLVM auto-vectorizes this loop into NEON or AVX compares with zero `unsafe` code. This safe scan reaches `85–107 GB/s`. That throughput matches hand-written `unsafe` NEON and beats 4-way `u64` SWAR.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 33`
