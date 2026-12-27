# tokio-rs/tokio (`tokio`, 503 files)

Warm 1-line `fn` body edit inside `tokio/src/util/rand.rs` (all features, 6 downstream crates skipped):

- **Baseline (`cargo +nightly check --workspace`):** `1,022.99 ms` (p50)
- **`carnage-driver` (resident nightly):** **`188.13 ms`** (p50, `5.30 ms` typeck + borrowck, **5.4x**)

## Run & Verify

```bash
cargo run --release --bin oss_bench -- tokio
```

Runs `cargo check --workspace` vs `carnage check`, injects a real type error to verify `carnage` rejects it, and asserts `carnage` is faster.
