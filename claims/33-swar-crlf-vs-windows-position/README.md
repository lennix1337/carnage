# Claim 33: `u64` SWAR `\r\n` Framing Scan vs `slice.windows(2).position`

- **Scope:** `general`
- **Hardware physics:** Scanning protocol or HTTP buffers with `windows(2).position` checks one byte pair per iteration. Scanning 8 bytes at a time via branchless `u64` SWAR masks for `\r` and confirming `\n` on hits cuts framing latency by 2.6x with zero `unsafe`.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 33`
