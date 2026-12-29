# Empirical Pack Study: Two-Iteration Calibration Across 5 Real Workspaces (2.5M+ LOC)

Five calibration iterations across 2.5M+ LOC of real Rust workspaces cut false-positive rates by 32.8% to 100.0% and proved 35 hardware claims.

To select rules for `carnage` and remove noisy lints before shipping them, we ran a multi-iteration worktree study across five real Rust workspaces using `packs = ["fast", "safe", "live", "verify"]`:

1. **`starlift`** (53 crates, 2.33M LOC: hypervisor, GPU/D3D12/Metal, JIT, RBE, 36 TLA+ specs, 6 Loom models)
2. **`realm`** (12 crates: multiplayer DB/server/web/metrics/proto, the closest local proxy for SpacetimeDB-class services)
3. **`bazel.rs`** (16 crates: Starlark build engine and REAPI execution)
4. **`bazel.fskit.app`** (2 crates: macOS FSKit V3 app and `ffi/` `staticlib` C-ABI bridge)
5. **`carnage`** (2 crates: `carnage` itself and `blood-examples`)

---

## Iteration 1 -> Iteration 2 Measured Noise Reduction

Inspecting flagged lines from Iteration 1 reduced false positives by 32.8% to 100.0% across all five workspaces in Iteration 2.

| Workspace | Scan Time | Metric | Iter 1 | Iter 2 | Reduction | Root Cause Fixed |
|---|---:|---|---:|---:|---:|---|
| **`starlift`** | `694 ms` | `escape` | `572` | **`13`** | `-97.7%` | Restricted `escape` to 12 safety and policy lints. Dropped `too_many_arguments`, `dead_code`, and `unexpected_cfgs`. |
| **`starlift`** | `694 ms` | `proven` | `257` | **`1`** | `-99.6%` | Scoped `ignored_proof` to proof and property tests (dropped 192 GPU benchmarks). Matched `*.cfg` TLA+ loops and `loom::model::Builder`. |
| **`starlift`** | `694 ms` | `verify` | `853` | **`384`** | `-55.0%` | Deleted `nondet_hashmap` (85% FP on lookup-only maps). |
| **`starlift`** | `694 ms` | `perf` | `802` | **`539`** | `-32.8%` | Excluded cold error-return `Err(format!(...))` and `*_tests/` / `*_bench.rs`. |
| **`realm`** | `1,448 ms` | `escape` | `9` | **`0`** | `-100.0%` | Eliminated all 9 `too_many_arguments` false positives. |
| **`realm`** | `1,448 ms` | `tcb` | `22` | **`4`** | `-81.8%` | Ran `cargo metadata` with host `--filter-platform` first (eliminated `js-sys`, `web-sys`, and `windows-sys` noise). |
| **`realm`** | `1,448 ms` | `sans_io_strict` | `3` | **`0`** | `-100.0%` | Scoped `OnceLock` and `LazyLock` strictly to `static` items (not struct fields) and respected `#[cfg(test)]` on macros. |
| **`realm`** | `1,448 ms` | `--core-crates` | `11/12` | **`7/12`** | Exact | Excluded `allow_io = true` edge crates (`realm-bin`, `realm-web`, `realm-e2e`, `realm-nemesis`). |
| **`bazel.rs`** | `839 ms` | `escape` | `14` | **`0`** | `-100.0%` | Eliminated all 14 `#[starlark_module]` lint false positives. |
| **`bazel.rs`** | `839 ms` | `perf` | `151` | **`51`** | `-66.2%` | Dropped 100 cold error-path `format!` false positives. |
| **`bazel.rs`** | `839 ms` | `verify` | `63` | **`12`** | `-81.0%` | Dropped 51 lookup-only `HashMap` false positives. |
| **`bazel.rs`** | `839 ms` | `promise` | `1` | **`0`** | `-100.0%` | Required metric context before flagging 2-arg `.label(...)` (`workspace.label(...)` cleared). |
| **`bazel.fskit.app`** | `275 ms` | `ffi/` discovery | `0` (`1` crate) | **`77` unsafe (`2` crates)** | Fixed blind spot | Discovered `staticlib` and `cdylib` workspace members in `workspace.rs`. |
| **`bazel.fskit.app`** | `275 ms` | `tcb` | `130+` | **`3`** | `-97.7%` | Isolated the exact 3 active macOS native deps (`core-foundation-sys`, `libc`, `security-framework-sys`). |
| **`carnage`** | `245 ms` | `tcb` | `65` | **`0`** | `-100.0%` | Added `allow_native = ["libc", "mach2"]` separate from full `allowed_deps`. |
| **`carnage`** | `245 ms` | `total` | `284` | **`164`** | `-42.3%` | Kept real `daemon.rs` rebuild race, `ensure_daemon` sleep, `stress.rs` capacity, and 4 real `disallowed_types` escapes. |

---

## What Belongs in `carnage` (Empirically Proven Verdict)

Rules with 85% to 100% true signal remain in the four default packs, while noisy or unactionable rules are retired.

### High-Signal Rules (85–100% True Signal)

- **`fast`:** Tracks `.rmeta` velocity leaks (`19.2x` faster `carnage check` on `git-mq`), `pub_fanout`, `.mq.toml` gates, cold-filtered `perf::alloc_in_loop`, and profile-guided `hot` checks.
- **`safe`:** Enforces Blood-style default-`core` (`allow_io`, `allow_ffi`, `allow_native`), `staticlib`/`cdylib` crate discovery, `11` `unsafe` sub-metrics, `panic`, and `#![forbid(unsafe_code)]`. It also enforces `lock_unwrap` (caught `.lock().unwrap()` inside `Drop` in StarLift) and `detached_spawn` (caught thread leaks in 4 of 5 repos). Policy-only `escape` (including local `let` attributes) completes the pack.
- **`live`:** Enforces `prod_sleep_in_loop` (caught `17` busy-poll loops in `realm`, `27` in `starlift`, `7` in `bazel.rs`, `1` in `carnage`). It also enforces `work_under_lock` (caught a mutex held across TLS/network connect in `fskit` and a nested loop under lock in `bazel.rs`). `unbounded_channel` (0 FP on bounded Tokio channels) and metric-context cardinality checks complete the pack.
- **`verify`:** Enforces `nondet_clock` and `nondet_rng` in pure `core` (caught `D2Supervisor` bypassing `self.clock` in `realm`) and proof-scoped `ignored_proof`. It also detects pure-Rust witnesses (`proptest`, `stateright`, `shuttle`, `loom::model::Builder`, `turmoil`, `bolero`, `kani`) and optional `formal/`/`tla/`/`spec/` drift when present.

### Retired Rules (Low ROI or High Churn)

- **Retired `promises` as a standalone pack:** Arbitrary `Cargo.toml` promise strings prevented `0` real bugs across all workspaces. We transferred low-cardinality metric checks to the `live` pack.
- **Deleted `safe::dup_dep`:** Lockfile duplicates across transitive crates (`hashbrown`, `syn`) generated unactionable noise on every workspace.

---

## Iteration 3: Upgrading Mixed-Signal Rules to High-Precision Checks

Intra-procedural AST tracking eliminated false positives across three mixed-signal rules and locked all 21 pure `core` modules in `carnage` at zero violations.

Three rules produced real hits alongside false positives in Iteration 2.
Iteration 3 upgraded each rule with intra-procedural AST tracking and re-measured all 5 workspaces:

1. **`live::untrusted_capacity` (taint and bound tracking):** Tracks wire, RPC, and CLI sources (`as usize`, `u32`/`u64`/`i64` params, `req`/`header`/`digest`/`args`, `.parse()`, `from_*_bytes`). It clears explicit bounds (`if n > MAX { return }`, `assert!(n <= MAX)`, `.min()`, `.clamp()`, `% CONST`, `& CONST`, `u8`/`u16`).
   - `realm`: **`0`** false positives.
   - `bazel.rs`: **`0`** false positives.
   - `bazel.fskit.app`: **`1`** exact hit (`src/ros/bytestream_fetcher.rs::fetch`, the real remote RPC blob OOM).
   - `starlift` (2.33M LOC): **`79`** targeted guest, shader, DXBC, PNG, and texture header allocations.
   - `carnage`: **`0`** false positives (after recognizing `% 10` as bounded).
2. **`verify::nondet_hash_iter` (replaces deleted `nondet_hashmap`):** Ignores O(1) lookups (`.get`, `.insert`, `.contains_key`), commutative reductions (`.count`, `.any`, `.all`, `.sum`), `BTree*` collects, and immediately sorted `Vec` collects. It flags only order-observing `HashMap` or `HashSet` iteration in `core` crates.
   - `bazel.rs`: `51 -> 14` (`-72.5%`), catching `cquery.rs::checksum_of` hashing a `HashMap` iteration.
   - `starlift`: `469 -> 140` (`-70.1%`), catching Cranelift IR pass nondeterminism (`arm64_ldapr`, `arm64_rcpc2`).
   - `bazel.fskit.app`: `7` hits (`persist_build_views`, `tcb/core.rs`).
   - `realm`: `10` hits (seat and session maps).
3. **`live::await_under_lock` and `work_under_lock` cleanup:** Removed `.to_string()` and `stdout`/`stderr` stdio locks from `work_under_lock`, and added synchronous-guard `.await` detection (`await_under_lock`).
   - Caught `bazel.fskit.app` `src/ros/bytestream_fetcher.rs::get_or_connect::await_under_lock` with `0` false positives across all 5 workspaces.
4. **Dogfooding all 4 packs on `carnage`:** Enabled `packs = ["fast", "safe", "live", "verify"]` in the root `Cargo.toml` with module-scoped `allow_io`, `allow_ffi`, and `allow_native`. This locked all 21 pure `core` modules (`10` in `carnage`, `11` in `blood-examples`) at `0` `sans_io_strict`, `0` `tcb`, and `0` `verify` violations. It also fixed `daemon.rs::start_hot_runner_build` (`sync_channel(1)` and a tracked `JoinHandle`).

---

## Iteration 4: VectorWare Speed Layout and TigerStyle `core` Rules (Claims 18–20)

Claims 18 through 20 proved 8.54x to 162.77x speedups on Apple M5 Ultra (`claims_bench` 20/20 `PROVEN`), producing six calibrated AST rules and one deleted rule.

We added the new AST rules to existing packs and calibrated them across all 5 workspaces:

- **Claims 18–20 (Apple M5 Ultra):**
  - Claim 18 (flat `Vec<u32>` + offsets vs jagged `Vec<Vec<u32>>`): **`8.54x`** faster (`21.70 ms -> 2.54 ms`).
  - Claim 19 (1 `Arc` per coarse chunk vs `Arc::clone` per item): **`162.77x`** faster (`71.07 ms -> 0.44 ms`).
  - Claim 20 (boxed rare enum variant `16B` vs unboxed `264B`): **`22.05x`** faster (`41.25 ms -> 1.87 ms`, `16.5x` smaller).
- **Calibrated and kept (85–100% precision):**
  - `hot::large_enum_variant`: `8` real enums across 2.33M LOC `starlift` (`MicroOp`, `SimdOp`, `MemoryEffect`), `5` protocol enums in `realm`, and `0` in `bazel.rs`, `fskit`, and `carnage`.
  - `hot::vendor_simd`: Narrowed scope from `core::arch::*` (`29` hits on `starlift`, mostly `asm!` and CPUID) to `arch::{x86,x86_64,aarch64,arm,wasm32,riscv64}`. This produced **`1`** exact hit (`crc32_ieee_slice4_hw`, `-96.6%`).
  - `hot::jagged_vec`: Fixed `<module>` double-counting (`starlift` `135 -> 99`, `bazel.rs` `13 -> 9`, `fskit` `4 -> 3`, `carnage` `1`).
  - `hot::arc_clone_in_loop`: Excluded `spawn`-moving loops (`carnage` `1 -> 0`, `fskit` `3 -> 1`, `realm` `6 -> 3`, `starlift` `19 -> 16`).
  - `core::long_fn` (> 120 lines in pure `core`): `3` in `carnage`, `4` in `fskit`, `28` in `bazel.rs`, and `30` in `realm`.
  - `verify` static witnesses: Added `#[no_panic]`, `verus!`/`vstd`, and `#[flux::sig]`/`flux_rs`.
- **Deleted (below 85% precision):**
  - Deleted `core::bool_state_bag` because it fired on orthogonal GPU descriptors and DTOs (`205` in `starlift`, `13` in `bazel.rs`, ~75% false positives).

---

## Iteration 5: Apple M5 Ultra Silicon Floor and `spacetime` Application (Claims 21–35)

Applying Claims 21 through 35 accelerated `spacetime` pipelines by 1.84x to 21.7x and reduced warm `carnage analyze` latency by 23x to 41x.

We measured the full Apple M5 Ultra memory hierarchy (`10S+20P` cores, 64-core Metal 4 GPU, `L1D 198–207 GB/s`, `L2 134 GB/s`, `1c-DRAM 82–89 GB/s`, `30c-CPU dynamic-steal 453–486 GB/s`, `Metal GPU Shared 1,033–1,063 GB/s`).
We raised 9 existing claims to the silicon floor in 100% safe Rust and proved Claim 35 (`35-hoisted-div-and-reciprocal-multiply`).
We then applied the floor claims to `spacetime` (`wt/floor-claims` `7815345`).

- **Measured `spacetime` impact (exact parity verified):**
  - `rake` 50 MP LZ4 encode/decode: **`20.87 ms -> 3.78–7.11 ms`** (`2.9x–5.5x`, and `21.7x` on real 95.4 MiB Sony A1 II) and **`8.53 ms -> 2.13–3.09 ms`** (`2.8x–4.0x`).
  - `vision::metrics` 4K CPU culling pass: **`32.04 ms -> 12.4–15.0 ms`** (`2.1x–2.6x` across `build_luma`, `exposure_stats`, `sharpness_grid`, `roi_blur_and_anisotropy`, and `compute_dhash_oriented`).
  - `fast_tiff` 12K→2K row downsample: `u16` **`15.54 ms -> 8.46 ms`** (`1.84x`) and `u8` **`18.55 ms -> 8.61 ms`** (`2.15x`) with bit-exact checksums.
  - `arw` odd-aligned 50 MP strip decode: **`2.06 ms -> 1.64 ms`** (`122 GB/s` traffic).
- **Upstreamed into `carnage` (`rules_tiered/floor_rules.rs` and `analyze.rs`):**
  - `hot::unaligned_atomic_array`: Flags `[Atomic*; N]` (`N > 1`) sharing 128 B Apple Silicon L2 lines (caught `fast-jpeg/src/lib.rs::pending`).
  - `hot::push_from_le_bytes`: Flags `v.push(u16|u32|u64::from_le_bytes(...))` in loops (caught `src/arw.rs::copy_u16le`).
  - `hot::chars_unwrap_in_loop`: Flags `.chars().next().unwrap()` in loops (caught `src/xmp.rs::unescape_xml`).
  - `hot::div_in_nested_loop`: Flags runtime variable `/` or `%` inside nested loops (caught `src/vision/metrics.rs::sharpness_grid` and `src/fast_tiff.rs`).
  - `mq::carnage_gate` fix: Exempts release-only `.mq.toml` verification gates that already enforce `carnage ratchet --check`. That fix made `spacetime` pass `carnage ratchet --check` (`798 -> 650`, `panic 73 -> 72`).
  - **Analyzer hardware floor (`analyze/cache.rs` and compile-time host triple):** Eliminated `rustc -vV` (`~40 ms`) on cold and warm runs and precomputed per-crate context hashes. Added BLAKE3 content-addressed metadata and per-file AST caching under `~/.cache/carnage/<ws-hash>/` with zero writes to the workspace or `target/`. Warm `carnage analyze` and `carnage ratchet --check` fell to within `2–10 ms` of the `~4–6 ms` macOS process-spawn floor (`carnage --help`):
    - `bloody-rust`: **`279.5 ms -> 6.9–8.4 ms`** (`33x–40x` faster)
    - `spacetime`: **`353.7 ms -> 10.8–15.2 ms`** (`23x–33x` faster)
    - `bazel.rs`: **`484.4 ms -> 15.2–17.3 ms`** (`28x–32x` faster)
    - `bazel.fskit.app`: **`355.1 ms -> 8.6–8.9 ms`** (`40x–41x` faster)
  - **Claim 35 `u32` Granlund-Montgomery reciprocal (`cases_hw2.rs`):** Replaced `u64` scalar multiply with `u32` NEON vector multiply (`shift = 16 + d.ilog2()`). This raised Claim 35 from **`5.29x` (`0.79 ms`) to `15.22x` (`0.27 ms`, `36.6 GB/s` traffic)** with bit-exact parity across all `u16` divisors.
