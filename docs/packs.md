# Carnage packs

Choose the checks in the workspace root `Cargo.toml`.

```toml
[workspace.metadata.carnage]
packs = ["fast", "safe", "live", "verify"]
```

| Pack | What to review |
| --- | --- |
| `fast` | Build costs and `hot` functions (`jagged_vec`, `large_enum_variant`, `arc_clone_in_loop`, `vendor_simd`, `alloc_in_loop`, `unpadded_shared_atomic`, `unaligned_atomic_array`, `push_from_le_bytes`, `chars_unwrap_in_loop`, `div_in_nested_loop`). |
| `safe` | Unsafe code, direct I/O, dependencies, build scripts, and pure-`core` functions over 120 lines (`core::long_fn`). |
| `live` | Unbounded channels, tainted capacity allocations, sleeps in loops, work or `.await` under sync locks, and high-cardinality metric labels. |
| `verify` | Clocks, RNG, and unordered `HashMap`/`HashSet` iteration in pure `core` code, missing proofs (`proptest`, `stateright`, `shuttle`, `loom`, `kani`, `no_panic`, `verus`, `flux`), and ignored proofs. |

Run `carnage analyze -w .` for findings. Use `carnage analyze -w . --core-crates` to list whole core crates.
Use `carnage ratchet -w . --check` to compare findings with the baseline.

## Per-rule toggles

Every rule belongs to a pack and can also be toggled individually in `[workspace.metadata.carnage]` or `[package.metadata.carnage]`.

```toml
[workspace.metadata.carnage]
packs = ["fast", "safe"]
enable = ["unaligned_atomic_array", "push_from_le_bytes", "live::await_under_lock"]
disable = ["index_in_hot_loop", "core::long_fn"]
```

- `enable = [...]` turns on specific rules even when their pack or `hot = true` is off.
- `disable = [...]` suppresses specific rules inside active packs.
- Names accept either the short rule (`"div_in_nested_loop"`) or pack-qualified (`"hot::div_in_nested_loop"`, `"core::long_fn"`, `"mq::carnage_gate"`).
- Crate-level `enable` overrides workspace-level `disable` for that crate.

## Blood core policy

With `safe`, Carnage treats libraries as core by default.
Binary-only crates need `core = true` or `tcb = true` to appear in `--core-crates`.
Module grants remove a library from that list. Carnage still checks the remaining modules.
Grant only the capabilities a member needs in its `Cargo.toml`.

```toml
[package.metadata.carnage]
allow_io = ["transport"]
allow_ffi = ["bindings"]
allow_native = ["libc", "mach2"]
```

- `allow_io` exempts the named modules from strict I/O and determinism checks.
- `allow_ffi` exempts the named modules from core unsafe checks. Other modules retain those checks.
- Set `allow_io` or `allow_ffi` to `true` for a crate-wide grant.
- Explicit `core = true` rejects I/O and FFI grants. The legacy name is `tcb = true`.
- `allow_native` suppresses only `native_dep` for the listed package names. An explicit `allowed_deps` list still applies.

Carnage audits transitive dependencies for core crates and safe libraries without a crate-wide I/O or FFI grant.
It checks packages ending in `-sys` or `-ffi`, plus `libc`, `mach2` and `winapi`.
Duplicate versions do not produce `dup_dep` findings.

Carnage requests offline Cargo metadata for the host first. It retries without the platform filter if necessary.
Both attempts respect an existing lockfile. A required dependency audit fails if Cargo cannot resolve the graph.

## Production checks

Carnage excludes test and benchmark paths from production checks.
These include `tests/`, `*_tests/`, `benches/`, `tests.rs`, `*_test.rs`, `*_tests.rs`, `bench.rs` and `*_bench.rs`.
Files such as `src/test_helper.rs` remain production code.

The `live` pack checks production loops for sleeps and flags work while a lock guard remains active.
It accepts capacity bounds such as `items.len()` and `n.min(MAX)`.
It flags metric labels such as `user_id` and dynamically formatted label values.

The `perf` rule skips loop formatting inside returns, `Err`, and error callbacks.
It still checks the receiver of `map_err`, `with_context` and `ok_or_else`.

For `.mq.toml` merge-queue configs, Carnage checks for `carnage ratchet --check` (`mq::carnage_ratchet`) and `carnage check`/`test` (`mq::carnage_gate`).
Release-only final gates (`cargo build --release` / `cargo test --release` paired with `carnage ratchet --check`, with no dev `cargo check`/`test`) satisfy `mq::carnage_gate` automatically.

## Verification

The `verify` pack flags clock, random number, and unordered `HashMap`/`HashSet` iteration calls outside I/O modules.
It permits `HashMap` and `HashSet` lookups, commutative reductions (`.count`, `.any`, `.all`, `.sum`), `BTree*` collects, and sorted `Vec` collects.
It flags ignored proofs, including `#[kani::proof]`. Ordinary ignored tests alone do not trigger this rule.

Start with pure Rust tests. Use `proptest` for input properties, `stateright` for state models, `shuttle` or `loom` for concurrent schedules, or `#[no_panic]`, `verus!`, and `#[flux::sig]` for static proofs.
One recognized test or proof can cover the workspace, including from a dedicated integration test crate.
Carnage scans the source. Run the tests with `cargo test --workspace`.

Formal artifacts are optional. Carnage checks `formal/tla/`, `formal/verify.sh` and Lean files under `formal/`.
If `formal/` is absent, Carnage checks both `tla/` and `spec/` when present.
Pair each `.tla` file with a matching `.cfg`. Reference each model in that directory’s `verify.sh`.

The legacy key `tiers` still works. `proven` enables `verify`.
Only the legacy `promises` pack adds workspace promise checks to `live`.
