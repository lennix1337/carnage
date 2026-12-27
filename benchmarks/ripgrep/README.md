# BurntSushi/ripgrep (`globset`, 10 crates)

Warm 1-line `fn` body edit inside `crates/globset/src/glob.rs` (4 downstream crates skipped):

- **Baseline (`cargo +nightly check --workspace`):** `575.94 ms` (p50)
- **`carnage-driver` (resident nightly):** **`12.27 ms`** (p50, `0.77 ms` typeck + borrowck, **46.9x**)

## Run & Verify

```bash
cargo run --release --bin oss_bench -- ripgrep
```

Runs `cargo check --workspace` vs `carnage check`, injects a real type error to verify `carnage` rejects it, and asserts `carnage` is faster.
