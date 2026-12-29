# `carnage` Ratchet Tiers: Narrow Rust in Two Files

`carnage` enforces a fast, minimal-TCB, hardware-aware Rust workflow (**Narrow Rust**) with **two files** and **three commands**.
The legacy `tiers` key maps to the current [packs](packs.md) model.

- **Policy (`Cargo.toml`):** `[workspace.metadata.carnage]`, `[package.metadata.carnage]`, and `[workspace.lints.clippy]`.
- **Baseline and locks (`.carnage/ratchet.txt`):** A sorted, line-number-free allowlist and `# lock <category>=0` hard-zero locks.
- **Commands:** `carnage analyze` (inspect, `--card`, `--tcb-crates`), `carnage ratchet` (enforce, tighten, `--check`), and `carnage profile` (measure, `--apply`).

Falsifiable release benchmarks in [claims/README.md](../claims/README.md) back every enforced performance and soundness rule (`35/35 PROVEN`, tracked in [claims/history.jsonl](../claims/history.jsonl)).

---

## Configuration (Single Policy Surface in `Cargo.toml`)

Define workspace tiers, promises, and crate-level exemptions in `Cargo.toml`.

```toml
# Root Cargo.toml
[workspace.metadata.carnage]
tiers = ["fast", "safe", "promises", "proven"]

[workspace.metadata.carnage.promises.fast_check]
crates = ["carnage"]
latency = "check_elapsed_ms"
traffic = "edits_handled"
errors = "false_green_count"
saturation = "daemon_rss_mb"

# Leaf crates default to strict TCB in `safe` tier (0 unsafe, 0 OS I/O).
# Only opt out the thin I/O or FFI edge modules:
[package.metadata.carnage]
hot = ["core"]
allow_io = ["cli", "engine", "tui"]
allow_ffi = ["engine::dir_watch"]
allowed_deps = ["libc"] # Cargo package allowlist (native deps like libc/*-sys/*-ffi)
```

---

## The 4 Tiers

Each tier adds a cumulative set of checks to the ratchet.

| Tier | Opt-In | What `carnage` Enforces |
|---|---|---|
| **1. `fast`** | Default | `.rmeta` rebuild leaks, `pub_fanout`, monolith file caps (`> 1,500` lines), build config (`.cargo/config.toml`, `.bazelrc`, `.mq.toml` `[gates]` and `[[gates]]`), and `hot`-scoped hardware checks (128B shared-atomic alignment, zero loop allocs, unlocked compute, strided clock polling, unbuffered I/O in loops, slice/chunk indexing). |
| **2. `safe`** | `tiers = ["fast", "safe"]` or `tcb = true` | **Blood-style Default-TCB:** Every crate and module has zero `unsafe` and zero OS I/O by default unless exempted via `allow_ffi` or `allow_io`. Enforces `#[allow]` escapes, `test_sleep`, `unbounded_channel`, `lock_unwrap`, `detached_spawn`, `file_budget`, `monolith_crate`, `dup_dep`, `build_script`, strict `sans_io`, 11 granular `unsafe` sub-metrics plus `unsafe_ops_in_blocks`, `#![forbid(unsafe_code)]`, erased-error bans, dynamic `include!()` bans, and exact `cargo metadata` transitive dependency closure plus native (`libc`, `mach2`, `winapi`, `*-sys`, `*-ffi`) allowlists. |
| **3. `promises`** | `tiers = [..., "promises"]` | `[workspace.metadata.carnage.promises.<id>]` tree (`1..=7` root promises covering every workspace crate), all 4 Golden SRE signals (`latency`, `traffic`, `errors`, `saturation`, or `STOP_INST` if missing), and high-cardinality metric label bans (`user`, `token`, `ip`, `session_id`, `email`, `path`, `format!()`). |
| **4. `proven`** | `tiers = [..., "proven"]` | Pure sans-IO proof auditor. Requires at least one active property, model, or formal witness (`proptest!`, `quickcheck!`, `bolero`, `stateright`, `loom`, `shuttle`, `#[kani::proof]`) per TCB crate. Bans `#[ignore]` on proofs. Audits `formal/tla/*.tla` and `.cfg` against `formal/verify.sh` and `formal/**/*.lean` (`sorry`, `admit`, `axiom`). Requires a `.mq.toml` gate invoking `formal/verify.sh` and exposes `carnage analyze --tcb-crates` for scoped Miri, Kani, and mutants in CI. |

---

## Profile-Guided Hot Marking

Measure a release workload before you mark modules as hot.

```bash
# 1. Sample a real release workload (auto-sets CARGO_PROFILE_RELEASE_DEBUG=line-tables-only)
carnage profile -w . --bin my_bin -- <args...>

# 2. Apply scoped `hot = ["mod"]` to crates >= 5% self-time (never prunes without `--prune`)
carnage profile -w . --bin my_bin --apply -- <args...>

# 3. Get a < 2 KB pointer-only dispatch card for agents
carnage analyze -w . --card
```

---

## Hard-Zero Locks and Read-Only CI

Lock a category permanently in `.carnage/ratchet.txt` once its count reaches zero.

```text
# lock unsafe=0
# lock escape=0
```

- Tightening preserves every `# lock <cat>=0` directive.
- `carnage ratchet -w . --check`, `CI=1`, and `CARNAGE_RATCHET_READONLY=1` block all file writes, including `--update`.
- Violating a locked category fails `ratchet` and blocks `--update` unless you pass `--unlock` explicitly.

---

## Driver Health and `.mq.toml` Gates

`carnage` reports driver mismatches and enforces merge-queue ratchet gates.

- `carnage check` and `carnage test` warn on `stderr` when `carnage-driver` is missing or ABI-mismatched (for example, Homebrew `rustc` shadowing `rustup` nightly), even without `-v`.
- When `.mq.toml` exists, `audit_build_config` verifies that `[gates]` runs both `carnage check` or `carnage test` and `carnage ratchet --check`.
