# Upstream Wishlist and Tracker

This document tracks upstream `rustc`, Cargo, `rules_rust`, and LLVM linker work that improves `carnage` or retires a `carnage` workaround.

**How to maintain this list:**
- Move an item to **Completed** and mark it `[x]` after the fix lands and `carnage` updates.
- Confirm the fix on stable or on our target toolchain before retiring a workaround.
- Record every impact figure against a measured baseline (Apple M5 Ultra, `rustc 1.101.0` stable / `1.103.0-nightly 6f5af70d5`).

**Status legend:**
- `[x]` **Complete:** The upstream fix landed or passed verification on our target toolchain.
- `[ ]` **Nightly:** The feature exists behind an unstable flag. Track it until it reaches stable.
- `[ ]` **Open:** An active upstream issue, MCP, RFC, or PR tracks the work.
- `[ ]` **Unclaimed:** No upstream proposal exists yet. A `carnage` prototype validates the design.

---

## Completed

- [x] **Lazy HIR skip in `carnage-driver` (`skippable_lints` + shallow `hir_crate_items`):** [crates/carnage-driver/src/main.rs](../crates/carnage-driver/src/main.rs)
  - *Impact:* This change reduced `tokio` `lower_to_hir` calls by **-73.4%** (`13,191 -> 3,512`) and `fn` lowerings by **-99.92%** (`3,828 -> 3`). Warm interleaved p50 decreased by **-40.4 to -70.1 ms (-8.9% to -12.9%)** with `0` false greens. All `24/24` nightly tests pass, including nested `const` `E0499` and shallow-HIR inherent, trait, variance, closure, and opaque regression tests.
- [x] **Cached `SDKROOT`, non-LTO `-C embed-bitcode=no`, and verified `ld64.lld` dev flags in `carnage`:** [check.rs](../crates/carnage/src/check.rs), [hot_runner.rs](../crates/carnage/src/hot_runner.rs), [init.rs](../crates/carnage/src/init.rs), [carnage-svh-driver](../crates/carnage-svh-driver/src/main.rs)
  - *Impact:* The `SDKROOT` `OnceLock` cache reduced `bench-app` `cargo build` by **-25.0 ms (-12.7%)** and 1-fn `cdylib` (`clang+rust-lld`) by **-25.3 ms (-15.9%)**. Non-LTO dev `-C embed-bitcode=no` reduced `.rlib` size by **-41.4% to -41.9%** and 150-fn wall time by **-4.7 ms (-10.1 ms min)**. Verified LLD 23.1.8 dev flags (`-Wl,--no-deduplicate-strings`, `-Wl,-no-deduplicate-symbol-strings`, `-Wl,-ignore_optimization_hints`) reduced `bench-app` links by **-6.0 ms (-3.8%)**, and `352/352` workspace tests pass.
- [x] **Clippy aspect pipelined metadata in Bazel:** [bazelbuild/rules_rust#4379](https://github.com/bazelbuild/rules_rust/issues/4379)
  - *Impact:* Clippy aspect actions consume `.rmeta` files when `pipelined_compilation=true` instead of awaiting full `.rlib` codegen.
  - *Verified (2026-12-29):* `rules_rust` HEAD (`b37ebbf`) sets `depend_on_metadata = True` in `rust/private/clippy.bzl`. The `clippy_aspect_uses_dep_metadata_test` test covers this behavior.
- [x] **Direct `rust-lld` invocation on `aarch64-apple-darwin`:** [rust-lang/rust#163947](https://github.com/rust-lang/rust/issues/163947)
  - *Impact:* This fix enables direct `$SYSROOT/bin/rustc` linking with bundled LLD 23.1.8 for `carnage` and Bazel without a `rustup` proxy.
  - *Verified (2026-12-29):* The bug did not reproduce on `rustc 1.103.0-nightly (6f5af70d5)` with `-Z unstable-options -C linker-features=+lld -C link-self-contained=+linker`. A clean `env -i PATH=/usr/bin:/bin` invocation returned `RC=0`.
- [x] **`carnage-driver` nightly `1.103` API + sound `cfg_*!` / comment stubbing:** [crates/carnage-driver/src/stub.rs](../crates/carnage-driver/src/stub.rs)
  - *Impact:* This update provides the local prerequisite for nightly `rustc_private`. It doubles `tokio` (503 files) stub size reduction (`8.7% -> 18.6%`, `3351.6 -> 2990.6 KB`). It also reduces warm interleaved p50 (`313.31 -> 295.75 ms`, `-5.6%`) with `0` false greens. All `22/22` tests pass, including `async !Send` `E0277` and `deny(missing_docs)` guards.

---

## Nightly / Unstable (Track Until Stable)

| Done | Item | Issue / PR | Measured / Expected Impact | Replaces in `carnage` |
|:---:|---|---|---|---|
| [ ] | **Per-profile `rustflags` (`-Z profile-rustflags`)** | [rust-lang/cargo#10271](https://github.com/rust-lang/cargo/issues/10271), [#15125](https://github.com/rust-lang/cargo/issues/15125) | **Measured:** Dev-only `-C prefer-dynamic` reduced `globset` cold test by **-42.2%** (`3174 -> 1835 ms`) and warm test by **-30.7%** (`943 -> 654 ms`). `otool -L` confirmed that `--release` stays static. | Enables safe macOS dev dynamic linking in [init.rs](../crates/carnage/src/init.rs) |
| [ ] | **Cranelift dev backend (`-Z codegen-backend=cranelift`)** | [rustc_codegen_cranelift](https://github.com/rust-lang/rustc_codegen_cranelift), Goals `#397` / `#639` | **Measured:** Cranelift reduced `globset` cold test by **-38.5%** (`3174 -> 1951 ms`) and warm test by **-25.2%** (`943 -> 706 ms`). On tiny 1-fn dylibs, LLVM `-O0` (`81.5 ms`) still beats Cranelift (`96.2 ms`). | Auto-Cranelift hook in `carnage-svh-driver` and `init.rs` |
| [ ] | **Content checksum freshness (`-Z checksum-freshness`)** | [rust-lang/cargo#14136](https://github.com/rust-lang/cargo/issues/14136) | **Measured:** This flag reduced `globset` warm check (`287 -> 163 ms`) and warm test (`943 -> 641 ms`). It avoids spurious `mtime` rebuilds across git worktrees. | Foundation for Cargo early cutoff (`#17439`) |
| [ ] | **Parallel frontend (`--jobs-frontend` / `-Z threads`)** | [rust-lang/rust#113349](https://github.com/rust-lang/rust/issues/113349), [#59667](https://github.com/rust-lang/rust/issues/59667) | **Measured:** Cold `globset` test improved by **-35.8%** (`3906 -> 2508 ms`). **Caveat:** It slows small warm checks (`globset` `144 -> 241 ms`) and warm `tokio` (`810 -> 900 ms`). | Cold-build throughput (do not force `=8` on small warm checks) |
| [ ] | **`rust-lld` default linker + `ld64.lld` sharded perf** | [rust-lang/rust#39915](https://github.com/rust-lang/rust/issues/39915), [#71515](https://github.com/rust-lang/rust/issues/71515), [#71520](https://github.com/rust-lang/rust/issues/71520), [#165557](https://github.com/rust-lang/rust/issues/165557), [llvm#222068](https://github.com/llvm/llvm-project/issues/222068) | Reduces fallback and dev relink times without external linker setup. Add `-Wl,--no-deduplicate-strings -Wl,-no-deduplicate-symbol-strings -Wl,-ignore_optimization_hints` on macOS `ld64.lld` dev links. Note that `-Wl,-no_deduplicate` is a no-op and `-Wl,-no_uuid` breaks macOS `dyld`. | Linker scaffolding in `carnage init` and `carnage ratchet` |
| [ ] | **Split metadata (`-Z embed-metadata=no` / `-Z split-metadata`)** | [compiler-team#851](https://github.com/rust-lang/compiler-team/issues/851), [cargo#15495](https://github.com/rust-lang/cargo/issues/15495), [#17359](https://github.com/rust-lang/cargo/issues/17359) | Stops duplicating `.rmeta` inside `.rlib` and `.dylib` files. It halves metadata disk writes and separates interface artifacts from codegen artifacts. | Separate `.rmeta` handling in `carnage_header` |
| [ ] | **Dead-function elimination (`-Z dead-fn-elimination`)** | [compiler-team#976](https://github.com/rust-lang/compiler-team/issues/976) *(Accepted MCP)* | Skips codegen for unreachable items through MIR call-graph BFS (`is_codegened_item`). This change accelerates scoped `#[test]` builds. | Full-crate test codegen overhead |
| [ ] | **Mostly-unused dep hinting (`-Z hint-mostly-unused`)** | [rust-lang/rust#144055](https://github.com/rust-lang/rust/issues/144055) | Packages dependencies as MIR-only and defers codegen to referenced items. `carnage analyze` can detect candidates through `used_pub / total_pub`. | Heavy cold codegen of large dependencies |
| [ ] | **Proc-macro expansion cache (`-Z cache-proc-macros`)** | [rust-lang/rust#151364](https://github.com/rust-lang/rust/issues/151364), PR [#145354](https://github.com/rust-lang/rust/pull/145354) | Caches derive expansions in the incremental dependency graph (~10% faster on `serde`). | Proc-macro re-expansion overhead |
| [ ] | **Build telemetry (`-Z build-analysis`)** | [rust-lang/cargo#15844](https://github.com/rust-lang/cargo/issues/15844) | Writes per-unit timings, rebuild causes, and artifact sizes to JSONL. | Supplies measured rebuild-cost ranking to `carnage ratchet` |
| [ ] | **Compile-time dep pre-warming (`--compile-time-deps`)** | [rust-lang/cargo#14434](https://github.com/rust-lang/cargo/issues/14434) | Builds `build.rs` `OUT_DIR` files and proc-macro dylibs without building workspace libraries. | Cold-start `cargo check` capture in `carnage daemon` |
| [ ] | **Hashed symbol mangling (`-C symbol-mangling-version=hashed`)** | [compiler-team#705](https://github.com/rust-lang/compiler-team/issues/705) | Shrinks `.dynstr` in `-C prefer-dynamic` dev builds and patch `.dylib` files. | `dyld` and `dlsym` symbol table overhead |
| [ ] | **Fix `.rcgu.o` leak under `-C split-debuginfo=unpacked`** | [rust-lang/rust#161824](https://github.com/rust-lang/rust/issues/161824) | Keeps `unpacked` (which skips slow macOS `dsymutil`) without leaking randomized `.rcgu.o` files in `target/debug/deps`. | Disk bloat in macOS dev fallbacks |

---

## Open Proposals, MCPs, RFCs, and PRs (Join and Contribute)

| Done | Item | Issue / PR | Measured / Verified Impact | Replaces in `carnage` |
|:---:|---|---|---|---|
| [ ] | **Relink, do not rebuild (interface-only SVH)** | [compiler-team#790](https://github.com/rust-lang/compiler-team/issues/790) *(Accepted MCP)*, [rust#168154](https://github.com/rust-lang/rust/issues/168154) | **Prototype verified:** We paired a single-process `rustc_private` SVH and per-symbol driver with Cargo early cutoff. It used 0 `syn`, passed 30/30 adversarial tests, and had 0 `E0460` errors and 0 false greens. It accelerated `bench-ws` check **2.71x** (`479 -> 177 ms`) and build **1.65x** (`521 -> 316 ms`). It accelerated `ripgrep` check **1.98x** (`624 -> 315 ms`) and build **1.52x** (`1387 -> 913 ms`). Exact `rustc` leak sites: `encoder.rs:2754` (`compute_hir_hash`), `encoder.rs:573–638` (`SourceFile`), and `encoder.rs:210–421` (`BytePos`). | [`.rmeta` Early Cutoff](techniques/rmeta-early-cutoff.md) (`carnage_header` + `carnage-svh-driver`) |
| [ ] | **Cargo early cutoff & output checksums** | [rust-lang/cargo#17439](https://github.com/rust-lang/cargo/issues/17439), [#17626](https://github.com/rust-lang/cargo/issues/17626) | **Prototype verified:** A `+179/-23` LOC patch across 4 Cargo files (`fingerprint/mod.rs`, `job_queue/job.rs`, `job_queue/mod.rs`, `compiler/mod.rs`) reduced rebuilt crates on `bench-ws` (`6 -> 1` check, `6 -> 2` build). On `ripgrep`, it reduced rebuilt crates (`5 -> 1` check, `5 -> 2` build) with `0` false greens. | Cargo bypass in `carnage check` |
| [ ] | **Resident `rustc` daemon (`-Z daemon`)** | [compiler-team#1059](https://github.com/rust-lang/compiler-team/issues/1059), [rust#168197](https://github.com/rust-lang/rust/issues/168197) | Keeps `rustc` resident over a Unix socket. **Fleet finding:** The daemon must also persist AST and HIR rather than only skipping process startup to beat the 295.8 ms `tokio` floor. | [AST Isolation Gate](techniques/ast-isolation-gate.md) (`carnage daemon` + `carnage-driver`) |
| [ ] | **Hollow `.rlib` pipelining in Bazel** | [bazelbuild/rules_rust#4582](https://github.com/bazelbuild/rules_rust/pull/4582) *(Open PR)*, [#3977](https://github.com/bazelbuild/rules_rust/issues/3977) | Uses `rustc -Z no-codegen --emit=link` for Buck2-style hollow `.rlib` files without `.rmeta` action collisions. | Custom `rules_rust` header action wiring |
| [ ] | **Early metadata pipelining (`-Z early-metadata`)** | `PowderworksCode/headstart` *(external prototype, needs MCP)* | Emits `.early-rmeta` after interface checks and before body typeck or borrowck (reported up to 54% faster clean `cargo check`). | Cold multi-crate serialization |
| [ ] | **Wasm proc-macro sandboxing** | [compiler-team#1017](https://github.com/rust-lang/compiler-team/issues/1017), [#475](https://github.com/rust-lang/compiler-team/issues/475) | Makes proc-macro expansions deterministic and soundly cacheable across local runs and RBE. | Fail-closed proc-macro exits |
| [ ] | **Exec-crate global monomorphization & MIR-only `.rlib`s** | [compiler-team#1058](https://github.com/rust-lang/compiler-team/issues/1058), [#738](https://github.com/rust-lang/compiler-team/issues/738) | Defers `.rlib` monomorphization to the final binary and splits the frontend from `-Z codegen-only`. | Redundant dev generic codegen |
| [ ] | **Polymorphic codegen experiment** | [rust-lang/goals#758](https://github.com/rust-lang/goals/issues/758) *(replaces [#124962](https://github.com/rust-lang/rust/issues/124962))* | Shares type-agnostic generic codegen through hidden layout and vtable arguments, shrinking monomorphization fan-out. | Manual `foo` -> `foo_inner` extraction |
| [ ] | **`rustc_public` v0.1 (StableMIR)** | [compiler-team#949](https://github.com/rust-lang/compiler-team/issues/949) | Provides a SemVer-stable crates.io API for MIR, types, and ABI layouts. | Eliminates nightly `rustc_private` ABI breakage in `carnage-driver` |
| [ ] | **Experimental TPDE `-O0` backend (`-Z llvm-tpde`)** | [rust-lang/goals#802](https://github.com/rust-lang/goals/issues/802), [tpde2/tpde](https://github.com/tpde2/tpde) | Runs 10–20x faster than LLVM `-O0` with per-function LLVM fallback (ELF x86_64/arm64 today). | Slow LLVM `-O0` fallback compiles (such as `asm!` crates) |
| [ ] | **Wild incremental linker (Mach-O + `UnlinkAndReplace`)** | [wild-linker/wild#757](https://github.com/wild-linker/wild/issues/757) *(AMFI SIGKILL fixed in [#2375](https://github.com/wild-linker/wild/issues/2375)/[#2391](https://github.com/wild-linker/wild/pull/2391))* | Incremental section patching and atomic `unlink`/replace avoid macOS AMFI `SIGKILL` on relinks. | Slow fallback relinks |
| [ ] | **Unified test binary & pipelined test runs** | [rust-lang/cargo#13450](https://github.com/rust-lang/cargo/issues/13450), [#12327](https://github.com/rust-lang/cargo/issues/12327) | Links 1 workspace test binary instead of `N` binaries and runs tests while other targets link. | `hot_runner` test aggregation |
| [ ] | **Sound pure-test caching** | [RFC 3558](https://github.com/rust-lang/rfcs/blob/main/text/3558-libtest-json.md) ([rust#49359](https://github.com/rust-lang/rust/issues/49359)), [cargo#10673](https://github.com/rust-lang/cargo/issues/10673) | Standardizes JSON test events. Combining it with the `carnage` Sans-IO purity graph enables `#10673`. | `compute_changed_test_filter` (`executed=1 cached=N`) |
| [ ] | **ThinLTO incremental cache + DTLTO** | [rust-lang/rust#168049](https://github.com/rust-lang/rust/issues/168049), [llvm#126654](https://github.com/llvm/llvm-project/pull/126654) | Reuses ThinLTO `.o` files without frontend incremental compilation. It shrinks the ~10–45 s `--release` `lto = "thin"` cost after crate splitting. | Release link cost of small crates |
| [ ] | **Per-unit `build-dir` & lock-free artifact sharing** | [cargo#15010](https://github.com/rust-lang/cargo/issues/15010), [#16147](https://github.com/rust-lang/cargo/issues/16147), [#17287](https://github.com/rust-lang/cargo/issues/17287), [#17508](https://github.com/rust-lang/cargo/issues/17508) | Shares a `<pkg>-<hash>/` artifact cache across worktrees without lock deadlocks. | Duplicate cold builds across git worktrees |
| [ ] | **Bazel `dylib` targets & persistent incremental workers** | [rules_rust#4175](https://github.com/bazelbuild/rules_rust/issues/4175), [#412](https://github.com/bazelbuild/rules_rust/issues/412) | Achieves sub-50 ms hermetic Bazel dev loops through `dylib` tests and persistent workers. | Local-only `carnage daemon` |

---

## Unclaimed Upstream Gaps (Proven by `carnage` Prototypes)

No active upstream MCP or PR covers these four bottlenecks yet. Each gap has a verified local prototype and measurements on Apple M5 Ultra.

1. [ ] **Move `SourceFile` and `Span` tables into `CrateRootUnhashed` (or a `.rmeta.spans` sidecar)**
   - *Gap:* `#851` separates `.rmeta` from `.rlib`, but `.rmeta` still encodes `SourceFile` checksums (`encoder.rs:573–638`) and inline `BytePos` spans (`encoder.rs:210–421`). Those spans cascade across ~55% of `.rmeta`. Even a comment edit changes ~2,000 bytes and breaks content-addressed early cutoff in Bazel and Cargo `#17439`.
   - *Upstream hook:* `CrateRootUnhashed` already exists at `compiler/rustc_metadata/src/rmeta/mod.rs:334` (`encoder.rs:845`). Moving `source_map` and out-of-band spans there while removing `compute_hir_hash` (`encoder.rs:2754`) makes `.rmeta` bit-identical across comment and concrete function body edits.
2. [ ] **Per-file AST/HIR persistence inside `-Z daemon` (`#168197`)**
   - *Gap:* On 503-file `tokio`, sound sibling stubbing hits a **295.8 ms** floor. The breakdown includes `expand` (~122 ms), `resolve` (~45 ms), and `tcx.hir_body_owners()` whole-crate AST->HIR lowering (**58–99 ms**). By contrast, `typeck + mir_borrowck` takes only **5–9 ms**.
   - *Upstream hook:* Persist parsed and expanded sibling ASTs plus lowered HIR and `DefId` tables in RAM inside `-Z daemon`. Invalidate only the edited file unless a `macro_rules!` or `mod` structure changes.
3. [ ] **Compiler-native per-symbol `.rmeta` dependency manifests**
   - *Gap:* `#790` and `#17439` still rebuild every downstream crate when an unused `pub fn` signature changes.
   - *Prototype proof:* The prototype emits BLAKE3-128 per-symbol hashes (`symhashes.json`, `6–11 ms`) and exact `TyCtxt`-observed upstream `DefId` manifests (`symdeps.json`, `0.06–0.55 ms`). It passed **30/30 adversarial soundness tests** with `0` false greens. Those tests cover `async !Send` across `.await`, glob conflicts, blanket trait impls, `pub use` re-exports, multi-hop `A->B->C`, `#[export_name]`, and proc-macro fail-closed behavior. It reduced unused `pub fn` edits on `ripgrep` (`560.5 -> 339.2 ms`, `5 -> 1` crates) and `bench-ws` (`469.4 -> 177.4 ms`, `6 -> 1` crates). This work replaces [pub-symbol-pruning.md](techniques/pub-symbol-pruning.md).
4. [ ] **W^X-safe dev jump slots + in-process `MAP_JIT` single-`DefId` Cranelift lowering**
   - *Gap:* Upstream hot code replacement ([rust-lang/rust#6381](https://github.com/rust-lang/rust/issues/6381)) has no active implementation. On macOS arm64, `dlopen` of a newly written `.dylib` hits a **~75–80 ms AMFI first-load floor** (`144.6 ms` with `rustc --emit=obj` + `cc -shared`).
   - *Prototype proof:* The prototype lowers `tcx.optimized_mir(def_id)` (`0.27 ms`) into `cranelift-jit` `MAP_JIT` memory (`0.24 ms`) and swaps an `AtomicPtr` slot (`0.014 ms`). Non-scalar hot-patching covers a struct deref, a pointer loop, a branch, and a shared host `AtomicU64` static. Latency decreased from `144.6 ms` to **0.587 ms patch-only (246.5x)** and **9.184 ms end-to-end (15.7x)**. The run triggered `0 SIGKILL`, `0 dlopen`, `0 ld`, and `0` false greens, and it rejected `E0308` and `E0499`. This work replaces [jit-hot-patching.md](techniques/jit-hot-patching.md).

---

## Source-Audit Queue (Code-Backed PR and `carnage` Candidates)

A direct line-level audit of `rust-lang/cargo`, `rust-lang/rust`, and `llvm/llvm-project` on 2026-12-29 identified these candidates.

### Approved Local Draft PRs (Ready to Open After `gh auth login`)
- [ ] **`rust-lang/cargo#17439` (`early-cutoff`):** Adds unstable `-Z early-cutoff` for unchanged `.rmeta` artifacts (R1 `APPROVE`, 81 tests + `fmt` + `clippy`).
- [ ] **`rust-lang/cargo#15125` (`fix-15125-profile-rustflags`, enables `#10271`):** Propagates base profile and `build-override` `rustflags` to target `cfg` discovery (R4 `APPROVE`, 245 tests + `fmt` + `clippy`).
- [ ] **`rust-lang/cargo` (`cargo-depinfo-skip-discarded`, `dep_info.rs:367–402`):** A directory cache and `!allow_package` fast skip reduce `try_canonicalize` by **-94.3%** (`513 -> 29`) and accelerate `translate_dep_info` **2.22–2.46x** (R6 `APPROVE`, 87 tests + `fmt` + `clippy`).
- [ ] **`rust-lang/cargo` (`cargo-single-pass-json-stderr`, `compiler/mod.rs:2241–2700`):** A single-pass JSON stderr parser with a `#[cold]` multi-pass fallback accelerates 10,000-line parsing **3.70x** (`393.7 -> 106.3 ms`) (R6 `APPROVE`, 84 tests + `fmt` + `clippy`).
- [ ] **`rust-lang/cargo` (`cargo-cache-target-spec-json`, `target_info.rs:320–346`):** Caches `--print=target-spec-json` through `Rustc::cached_output` with `RUSTC_BOOTSTRAP` and `.json` content hashing (R6 `APPROVE`, 73 tests + `fmt` + `clippy`).
- [ ] **`rust-lang/rust#168154` (`fix-168154-rmeta-hash`, part of `compiler-team#790`):** Moves `source_map` to `CrateRootUnhashed` (`+27/-7` compiler lines + `run-make` test, R2 `APPROVE`, 42 stage-1 tests + `./x fmt --check`).
- [ ] **`rust-lang/rust` (`rustc-o0-codegen-waste`, `context.rs:235–256`, `write.rs:907`):** Reuses the `ModuleLlvm` `TargetMachine` and guards `LLVMRustRunFatLtoCleanup` (`+28/-14` lines, **-5.3%** 256-CGU `-O0` CPU `475 -> 450 ms`, R5 `APPROVE`, 48 stage-1 tests + `./x fmt --check`).
- [ ] **`rust-lang/rust` (`rustc-cgu-incr-merge`, `partitioning.rs:333–455`):** `DefPathHash` hash-bucketed incremental CGU merging reduces 270-module body-edit `.rcgu.o` rebuilds from **12–15 -> 1** (`0` add/remove cliff, R5 `APPROVE`, 46 `codegen-units` + `cgu-merge-stability` + 168 `incremental` tests + `./x fmt --check`).

### Remaining Upstream Candidates (Not Yet Drafted)
- [ ] **`rustc`: split `hir_crate_items` header vs body walk (`rustc_middle/src/hir/map.rs:376, 1361`):** Stops `hir_free_items`, impls, traits, and variances from lowering all 503 files' bodies (`58–99 ms` on `tokio`).
- [ ] **`rustc`: raw byte-range copy in `OnDiskCache::serialize` (`rustc_incremental/src/persist/save.rs:75–85`):** Avoids decoding and re-encoding 99.8% untouched `Green` queries (`up to 88 ms` on warm `tokio`).
- [ ] **`rustc`: separate SVH from interface-only `.rmeta` hash (`compiler-team#790` MCP required):** Replacing `compute_hir_hash` (`encoder.rs:2765`) with a `GlobalAsm`-only hash requires an MCP. `tests/run-make/proc-macro-upstream-changes-crate-hash` requires concrete function bodies to update SVH.
- [ ] **`cargo`: throttle SQLite `auto_gc` (`workspace/gc.rs:54–92`):** Avoids a `MutateExclusive` lock and SQLite write transaction on every warm check (`5–20 ms`).
- [ ] **`lld`: parallelize `Writer::buildFixupChains` (`lld/MachO/Writer.cpp:1417–1461`):** Constructs page-independent fixup chains in parallel.

### Remaining `carnage` Wins
- [ ] **Override `collect_and_partition_mono_items` in `carnage-driver`:** Uses a single query hook (`partitioning.rs:1348`) for 1-fn or 1-`#[test]` codegen with stock nightly `rustc`.

---

## Falsified Priors (Tested and Rejected)

This list records tested hypotheses that failed so contributors do not repeat dead ends.

- **`-Wl,-no_deduplicate` in `ld64.lld` (`lld/MachO/Options.td:466–469`):** This flag is a no-op alias for the default `--icf=none`. Use `-Wl,--no-deduplicate-strings -Wl,-no-deduplicate-symbol-strings -Wl,-ignore_optimization_hints` instead.
- **`-Wl,-no_uuid` in `ld64.lld` on macOS arm64:** This flag produces unrunnable binaries (`dyld: missing LC_UUID load command`, `SIGABRT`). Never emit this flag on macOS.
- **`ld64.lld` `lib.rmeta` `unopenable` scan (`lld/MachO/InputFiles.cpp:2777–2854`):** Testing falsified this hypothesis on macOS. All 31/31 real Rust `.rlib` files wrap `lib.rmeta` in valid 64-bit Mach-O objects (`0xfeedfacf`). As a result, `unopenable` never triggers (`0.85 ms` noise across 29 `.rlib` files on LLD 23.1.8).
- **Naive `ExportList` removal in `llvm/lib/LTO/LTO.cpp:240–250`:** This removal is unsafe. Legacy `ThinLTOCodeGenerator.cpp:482` still gates `thinLTOInternalizeModule()` on `!ExportList.empty()`, so removing it risks cache collisions.
- **GlobalISel `-O0` flags on AArch64 LLVM 23 (`-enable-cse-in-irtranslator=false`, `-global-isel=0 -fast-isel=1`):** These flags ran slower (`+2.3%` to `+9.3%`) or stayed within noise on `med-150fn` and `globset`.
- **Unconditional `--offline` on a satisfied `Cargo.lock`:** Minimum latency increased on `bench-ws` (`45.4 -> 52.2 ms`) and `globset` (`52.9 -> 59.0 ms`). It also adds risk for uncached crates.
- **`-Z unpretty=expanded` pre-expanded sibling cache:** This approach breaks macro hygiene (`E0433 ::alloc`, `E0658`) and runs **slower** on `tokio` (`280–320 ms` vs `224 ms`). Expanded `#[derive]` and `pin_project!` macros inflate source size and double `hir_lower` (`57.7 -> 120.8 ms`).
- **Stubbing sibling `async fn` bodies:** This shortcut is unsound. It erases `.await` captures and converts `!Send` futures to `Send`, causing false greens on `tokio::spawn(sibling_async_fn())`. A regression test in `crates/carnage-driver` prevents this bug.
- **Out-of-process Cranelift IR cache (`rust-lang/goals#639`):** IPC and serialization overhead slowed multi-core builds by 5%. This result confirms keeping hot state in-process.
- **Global `--jobs-frontend=8` on small warm crates:** This setting slowed warm `globset` check (`143.7 -> 241.1 ms`) and warm `tokio` (`809.6 -> 899.9 ms`). Use the parallel frontend for cold builds, not for small warm edits.
- **In-place code-byte patching (`-Z patchable-function-entry`) on macOS arm64:** This technique violates W^X and AMFI code signing. Use data-pointer `AtomicPtr` jump slots with `MAP_JIT` instead.
