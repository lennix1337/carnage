# Claim 26: Fast Non-Crypto `FxHash` vs `std` SipHash-1-3 on Internal Integer Maps

- **Pack:** `fast` (`hot`)
- **Hardware physics:** `std::collections::HashMap` defaults to cryptographic SipHash-1-3 to defend against untrusted hash-flooding inputs. For trusted internal `u64` lookup tables, a single multiply-shift hash cuts lookup time by 6x to 7x.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 26`
