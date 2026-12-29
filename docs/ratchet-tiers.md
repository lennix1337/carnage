# `carnage` Ratchet Tiers — Narrow Rust in Two Files

`carnage` enforces a high-velocity, minimal-TCB, hardware-aware Rust workflow (**Narrow Rust**) with **two files** and **three orthogonal commands**:

- **Policy (`Cargo.toml`):** `[workspace.metadata.carnage]`, `[package.metadata.carnage]`, and `[workspace.lints.clippy]`.
- **Baseline & Locks (`.carnage/ratchet.txt`):** Sorted, line-number-free allowlist plus `# lock <category>=0` hard-zero locks.
- **Commands:** `carnage analyze` (inspect / `--card` / `--tcb-crates`), `carnage ratchet` (enforce / tighten / `--check`), `carnage profile` (measure / `--apply`).

Every performance and soundness claim enforced here is backed by a falsifiable release benchmark in [claims/README.md](../claims/README.md) (`17/17 PROVEN`, tracked over time in [claims/history.jsonl](../claims/history.jsonl)).

---

## Configuration (Single Policy Surface in `Cargo.toml`)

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

| Tier | Opt-In | What `carnage` Enforces |
|---|---|---|
| **1. `fast`** | Default | `.rmeta` rebuild leaks, `pub_fanout`, monolith file caps (`> 1,500` lines), build config (`.cargo/config.toml`, `.bazelrc`, `.mq.toml` `[gates]` and `[[gates]]`), and `hot`-scoped hardware checks (128B shared-atomic alignment, zero loop allocs, unlocked compute, strided clock polling, unbuffered I/O in loops, slice/chunk indexing). |
| **2. `safe`** | `tiers = ["fast", "safe"]` or `tcb = true` | **Blood-style Default-TCB:** every crate and module is zero-`unsafe` and sans-IO by default unless exempted via `allow_ffi` or `allow_io`. Enforces `#[allow]` escapes, `test_sleep`, `unbounded_channel`, `lock_unwrap`, `detached_spawn`, `file_budget`, `monolith_crate`, `dup_dep`, `build_script`, strict `sans_io`, 11 granular `unsafe` sub-metrics + `unsafe_ops_in_blocks`, `#![forbid(unsafe_code)]`, erased-error bans, dynamic `include!()` bans, and exact `cargo metadata` transitive dependency closure + native (`libc`, `mach2`, `winapi`, `*-sys`, `*-ffi`) allowlists. |
| **3. `promises`** | `tiers = [..., "promises"]` | `[workspace.metadata.carnage.promises.<id>]` tree (`1..=7` root promises covering every workspace crate), all 4 Golden SRE signals (`latency`, `traffic`, `errors`, `saturation` — `STOP_INST` if missing), and high-cardinality metric label bans (`user`, `token`, `ip`, `session_id`, `email`, `path`, `format!()`). |
| **4. `proven`** | `tiers = [..., "proven"]` | Pure sans-IO proof auditor: requires at least one non-empty, non-disabled property/model/formal witness (`proptest!`, `quickcheck!`, `bolero`, `stateright`, `loom`, `shuttle`, `#[kani::proof]`) per TCB crate, bans `#[ignore]` on proofs, audits `formal/tla/*.tla` + `.cfg` against `formal/verify.sh` (missing/unrun specs) and `formal/**/*.lean` (`sorry`/`admit`/`axiom`), requires a `.mq.toml` gate invoking `formal/verify.sh`, and exposes `carnage analyze --tcb-crates` for scoped Miri/Kani/mutants in CI. |

---

## Profile-Guided Hot Marking

Avoid guessing which modules are hot. Measure first:

```bash
# 1. Sample a real release workload (auto-sets CARGO_PROFILE_RELEASE_DEBUG=line-tables-only)
carnage profile -w . --bin my_bin -- <args...>

# 2. Apply scoped `hot = ["mod"]` to crates >= 5% self-time (never prunes without `--prune`)
carnage profile -w . --bin my_bin --apply -- <args...>

# 3. Get a < 2 KB pointer-only dispatch card for agents
carnage analyze -w . --card
```

---

## Hard-Zero Locks & Read-Only CI

Once a category hits zero, lock it permanently in `.carnage/ratchet.txt`:

```text
# lock unsafe=0
# lock escape=0
```

- Tightening preserves all `# lock <cat>=0` directives.
- `carnage ratchet -w . --check` (or `CI=1` / `CARNAGE_RATCHET_READONLY=1`) refuses every write, including `--update`.
- Violating a locked category fails `ratchet` and blocks `--update` unless `--unlock` is passed explicitly.

---

## Driver Health & `.mq.toml` Gates

- `carnage check` and `carnage test` warn on `stderr` whenever `carnage-driver` is missing or ABI-mismatched (for example, Homebrew `rustc` shadowing `rustup` nightly), even without `-v`.
- When `.mq.toml` exists, `audit_build_config` verifies `[gates]` runs both `carnage check`/`test` and `carnage ratchet --check`.
