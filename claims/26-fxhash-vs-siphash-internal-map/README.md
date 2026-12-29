# Claim 26: Fast Non-Crypto `FxHash` vs `std` SipHash-1-3 on Internal Integer Maps

- **Pack:** `fast` (`hot`)
- **Hardware physics:** `std::collections::HashMap` uses cryptographic SipHash-1-3 by default. This hasher protects the map against hash-flooding attacks from untrusted inputs. For trusted internal `u64` lookup tables, a single multiply-shift hash reduces lookup time by 6x to 7x.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 26`
