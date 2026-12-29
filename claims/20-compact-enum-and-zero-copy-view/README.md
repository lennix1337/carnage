# Claim 20: Compact Enums (Boxed Rare Variants) vs Unboxed Variant Bloat

- **Pack:** `fast` (`hot`)
- **Rule:** `hot <file>::<enum>::large_enum_variant`
- **Hardware physics:** A Rust `enum` occupies the size of its largest variant. One inline rare variant of type `[u8; 256]` expands every hot `Tick(u64)` entry from 16 bytes to 264 bytes. This bloat reduces the effective cache capacity by 16x. Boxing the rare variant keeps each hot entry compact.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 20`
