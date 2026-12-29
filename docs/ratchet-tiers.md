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
tiers = ["fast", "safe", "promises"]

[workspace.metadata.carnage.promises.fast_check]
crates = ["carnage"]
latency = "check_elapsed_ms"
traffic = "edits_handled"
errors = "false_green_count"
saturation = "daemon_rss_mb"

# Leaf hot or TCB crate Cargo.toml
[package.metadata.carnage]
hot = ["analyze", "gate"] # or `hot = true` for pure leaf kernels
tcb = true                # zero-unsafe, dep-locked core crate
allowed_deps = ["syn", "quote", "proc-macro2"]
```

---

## The 4 Tiers

| Tier | Opt-In | What `carnage` Enforces |
|---|---|---|
| **1. `fast`** | Default | `.rmeta` rebuild leaks, `pub_fanout`, monolith file caps (`> 1,500` lines), build config (`.cargo/config.toml`, `.bazelrc`, `.mq.toml` gates), and `hot`-scoped hardware checks (128B shared-atomic alignment, zero loop allocs, unlocked compute, strided clock polling, unbuffered I/O in loops, slice/chunk indexing). |
| **2. `safe`** | `tiers = ["fast", "safe"]` or `tcb = true` | `#[allow]`/`#![allow]` escapes, `test_sleep`, `unbounded_channel`, `lock_unwrap`, `detached_spawn`, `file_budget` (`64 KiB`/`128 KiB`), `monolith_crate`, `dup_dep`, `build_script`, strict per-fn `sans_io`, plus StarLift-grade TCB hardening: 11 granular `unsafe` sub-metrics + `unsafe_ops_in_blocks`, `#![forbid(unsafe_code)]`, erased-error bans, dynamic `include!()` bans, and exact `cargo metadata` transitive dependency closure + native `*-sys`/`*-ffi` allowlists. |
| **3. `promises`** | `tiers = [..., "promises"]` | `[workspace.metadata.carnage.promises.<id>]` tree (`1..=7` root promises covering every workspace crate), all 4 Golden SRE signals (`latency`, `traffic`, `errors`, `saturation` — `STOP_INST` if missing), and high-cardinality metric label bans (`user`, `token`, `ip`, `session_id`, `email`, `path`, `format!()`). |
| **4. `proven`** | CI composition via `--tcb-crates` | `carnage analyze -w . --tcb-crates` outputs sorted `tcb = true` crates so CI composes `cargo +nightly miri test`, `cargo kani`, and `cargo mutants` strictly on the small TCB without silent empty-harness passes. |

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
