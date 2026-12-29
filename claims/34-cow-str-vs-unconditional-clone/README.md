# Claim 34: `Cow<'a, str>` Zero-Copy Borrow vs Unconditional `String` Allocation

- **Scope:** `general`
- **Hardware physics:** Normalizers, escapers, and header parsers often leave 95% of inputs unchanged. Returning `Cow<'a, str>` eliminates heap allocation and `memcpy` on the common clean path while preserving owned output when mutation is required.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 34`
