# Upstream Wishlist & Tracker

A running tracker of upstream `rustc`, Cargo, `rules_rust`, and LLVM/linker work that improves `carnage` or makes parts of `carnage` obsolete.

**How to maintain this list:**
- Mark an item `[x]` and move it to **Completed** once it lands on stable (or is verified fixed on our target toolchain) and `carnage` adopts or retires the workaround.
- Keep every impact figure tied to a measured baseline (Apple M5 Ultra, `rustc 1.101.0` stable / `1.103.0-nightly 6f5af70d5`).

**Status legend:**
- `[x]` **Complete** — verified landed / fixed
- `[ ]` **Nightly** — exists behind an unstable flag; track until stable
- `[ ]` **Open** — active upstream issue, MCP, RFC, or PR
- `[ ]` **Unclaimed** — no upstream proposal yet; validated by `carnage` prototype

---

## Completed

- [x] **Lazy HIR skip in `carnage-driver` (`skippable_lints` + shallow `hir_crate_items`)** — [crates/carnage-driver/src/main.rs](../crates/carnage-driver/src/main.rs)
  - *Impact:* Cut `tokio` `lower_to_hir` calls by **-73.4%** (`13,191 -> 3,512`), `fn` lowerings by **-99.92%** (`3,828 -> 3`), and warm interleaved p50 by **-40.4 to -70.1 ms (-8.9% to -12.9%)** with `0` false greens (`24/24` nightly tests, including nested `const` `E0499` and shallow-HIR inherent/trait/variance/closure/opaque regression tests).
- [x] **Cached `SDKROOT`, non-LTO `-C embed-bitcode=no`, and verified `ld64.lld` dev flags in `carnage`** — [check.rs](../crates/carnage/src/check.rs), [hot_runner.rs](../crates/carnage/src/hot_runner.rs), [init.rs](../crates/carnage/src/init.rs), [carnage-svh-driver](../crates/carnage-svh-driver/src/main.rs)
  - *Impact:* `SDKROOT` `OnceLock` cache cut `bench-app` `cargo build` by **-25.0 ms (-12.7%)** and 1-fn `cdylib` (`clang+rust-lld`) by **-25.3 ms (-15.9%)**. Non-LTO dev `-C embed-bitcode=no` cut `.rlib` size by **-41.4% to -41.9%** and 150-fn wall time by **-4.7 ms (-10.1 ms min)**. Verified LLD 23.1.8 dev flags (`-Wl,--no-deduplicate-strings`, `-Wl,-no-deduplicate-symbol-strings`, `-Wl,-ignore_optimization_hints`) cut `bench-app` links by **-6.0 ms (-3.8%)** (`352/352` workspace tests).
- [x] **Clippy aspect pipelined metadata in Bazel** — [bazelbuild/rules_rust#4379](https://github.com/bazelbuild/rules_rust/issues/4379)
  - *Impact:* Clippy aspect actions consume `.rmeta` metadata instead of waiting on full `.rlib` codegen when `pipelined_compilation=true`.
  - *Verified (2026-12-29):* Fixed on `rules_rust` HEAD (`b37ebbf`) via `depend_on_metadata = True` in `rust/private/clippy.bzl` and covered by `clippy_aspect_uses_dep_metadata_test`.
- [x] **Direct `rust-lld` invocation on `aarch64-apple-darwin`** — [rust-lang/rust#163947](https://github.com/rust-lang/rust/issues/163947)
  - *Impact:* Unblocks direct `$SYSROOT/bin/rustc` linking with bundled LLD 23.1.8 (no `rustup` proxy required) for `carnage` and Bazel.
  - *Verified (2026-12-29):* Did not reproduce on `rustc 1.103.0-nightly (6f5af70d5)` when passing `-Z unstable-options -C linker-features=+lld -C link-self-contained=+linker` (`RC=0` under clean `env -i PATH=/usr/bin:/bin`).
- [x] **`carnage-driver` nightly `1.103` API + sound `cfg_*!` / comment stubbing** — [crates/carnage-driver/src/stub.rs](../crates/carnage-driver/src/stub.rs)
  - *Impact:* Local prerequisite for tracking nightly `rustc_private`. Doubles `tokio` (503 files) stub size reduction (`8.7% -> 18.6%`, `3351.6 -> 2990.6 KB`) and cuts warm interleaved p50 `313.31 -> 295.75 ms` (`-5.6%`) with `0` false greens (`22/22` tests, including `async !Send` `E0277` and `deny(missing_docs)` guards).

---

## Nightly / Unstable (Track Until Stable)

| Done | Item | Issue / PR | Measured / Expected Impact | Replaces in `carnage` |
|:---:|---|---|---|---|
| [ ] | **Per-profile `rustflags` (`-Z profile-rustflags`)** | [rust-lang/cargo#10271](https://github.com/rust-lang/cargo/issues/10271), [#15125](https://github.com/rust-lang/cargo/issues/15125) | **Measured:** dev-only `-C prefer-dynamic` cut `globset` cold test **-42.2%** (`3174 -> 1835 ms`) and warm test **-30.7%** (`943 -> 654 ms`); `otool -L` confirmed `--release` stays static. | Unblocks safe macOS dev dynamic linking in [init.rs](../crates/carnage/src/init.rs) |
| [ ] | **Cranelift dev backend (`-Z codegen-backend=cranelift`)** | [rustc_codegen_cranelift](https://github.com/rust-lang/rustc_codegen_cranelift), Goals `#397` / `#639` | **Measured:** `globset` cold test **-38.5%** (`3174 -> 1951 ms`), warm test **-25.2%** (`943 -> 706 ms`). On tiny 1-fn dylibs, LLVM `-O0` (`81.5 ms`) still beats Cranelift (`96.2 ms`). | Auto-Cranelift hook in `carnage-svh-driver` + `init.rs` |
| [ ] | **Content checksum freshness (`-Z checksum-freshness`)** | [rust-lang/cargo#14136](https://github.com/rust-lang/cargo/issues/14136) | **Measured:** `globset` warm check `287 -> 163 ms`, warm test `943 -> 641 ms`; avoids spurious `mtime` rebuilds across git/worktrees. | Foundation for Cargo early cutoff (`#17439`) |
| [ ] | **Parallel frontend (`--jobs-frontend` / `-Z threads`)** | [rust-lang/rust#113349](https://github.com/rust-lang/rust/issues/113349), [#59667](https://github.com/rust-lang/rust/issues/59667) | **Measured:** cold `globset` test **-35.8%** (`3906 -> 2508 ms`). **Caveat:** regresses small warm checks (`globset` `144 -> 241 ms`) and warm `tokio` (`810 -> 900 ms`). | Cold-build throughput (do not force `=8` on small warm checks) |
| [ ] | **`rust-lld` default linker + `ld64.lld` sharded perf** | [rust-lang/rust#39915](https://github.com/rust-lang/rust/issues/39915), [#71515](https://github.com/rust-lang/rust/issues/71515), [#71520](https://github.com/rust-lang/rust/issues/71520), [#165557](https://github.com/rust-lang/rust/issues/165557), [llvm#222068](https://github.com/llvm/llvm-project/issues/222068) | Cuts fallback and dev relink times without external linker setup; pair with `-Wl,--no-deduplicate-strings -Wl,-no-deduplicate-symbol-strings -Wl,-ignore_optimization_hints` on macOS `ld64.lld` dev links (`-Wl,-no_deduplicate` is a no-op; `-Wl,-no_uuid` breaks macOS `dyld`). | Linker scaffolding in `carnage init` / `ratchet` |
| [ ] | **Split metadata (`-Z embed-metadata=no` / `-Z split-metadata`)** | [compiler-team#851](https://github.com/rust-lang/compiler-team/issues/851), [cargo#15495](https://github.com/rust-lang/cargo/issues/15495), [#17359](https://github.com/rust-lang/cargo/issues/17359) | Stops duplicating `.rmeta` inside `.rlib`/`.dylib`; halves metadata disk writes and decouples interface from codegen artifacts. | Separate `.rmeta` handling in `carnage_header` |
| [ ] | **Dead-function elimination (`-Z dead-fn-elimination`)** | [compiler-team#976](https://github.com/rust-lang/compiler-team/issues/976) *(Accepted MCP)* | Skips codegen for unreachable items via MIR call-graph BFS (`is_codegened_item`). Directly accelerates scoped `#[test]` builds. | Full-crate test codegen overhead |
| [ ] | **Mostly-unused dep hinting (`-Z hint-mostly-unused`)** | [rust-lang/rust#144055](https://github.com/rust-lang/rust/issues/144055) | Packages deps as MIR-only and defers codegen to referenced items. Auto-detectable via `used_pub / total_pub` in `carnage analyze`. | Heavy cold codegen of fat deps |
| [ ] | **Proc-macro expansion cache (`-Z cache-proc-macros`)** | [rust-lang/rust#151364](https://github.com/rust-lang/rust/issues/151364), PR [#145354](https://github.com/rust-lang/rust/pull/145354) | Caches derive expansions in the incremental dep-graph (~10% on `serde`). | Proc-macro re-expansion overhead |
| [ ] | **Build telemetry (`-Z build-analysis`)** | [rust-lang/cargo#15844](https://github.com/rust-lang/cargo/issues/15844) | Persists per-unit timings, rebuild causes, and artifact sizes to JSONL. | Feeds measured rebuild-cost ranking into `carnage ratchet` |
| [ ] | **Compile-time dep pre-warming (`--compile-time-deps`)** | [rust-lang/cargo#14434](https://github.com/rust-lang/cargo/issues/14434) | Materializes `build.rs` `OUT_DIR` and proc-macro dylibs without building workspace libs. | Cold-start `cargo check` capture in `carnage daemon` |
| [ ] | **Hashed symbol mangling (`-C symbol-mangling-version=hashed`)** | [compiler-team#705](https://github.com/rust-lang/compiler-team/issues/705) | Shrinks `.dynstr` in `-C prefer-dynamic` dev builds and patch `.dylib`s. | `dyld` / `dlsym` symbol table overhead |
| [ ] | **Fix `.rcgu.o` leak under `-C split-debuginfo=unpacked`** | [rust-lang/rust#161824](https://github.com/rust-lang/rust/issues/161824) | Keeps `unpacked` (skips slow macOS `dsymutil`) without leaking randomized `.rcgu.o` files in `target/debug/deps`. | Disk bloat in macOS dev fallbacks |

---

## Open Proposals, MCPs, RFCs & PRs (Join & Contribute)

| Done | Item | Issue / PR | Measured / Verified Impact | Replaces in `carnage` |
|:---:|---|---|---|---|
| [ ] | **Relink, do not rebuild (interface-only SVH)** | [compiler-team#790](https://github.com/rust-lang/compiler-team/issues/790) *(Accepted MCP)*, [rust#168154](https://github.com/rust-lang/rust/issues/168154) | **Prototype verified:** Single-process `rustc_private` SVH + per-symbol driver (0 `syn`, 30/30 adversarial PASS, 0 `E0460`, 0 false greens) paired with Cargo early cutoff cut `bench-ws` check **2.71x** (`479 -> 177 ms`), build **1.65x** (`521 -> 316 ms`), `ripgrep` check **1.98x** (`624 -> 315 ms`), build **1.52x** (`1387 -> 913 ms`). Exact `rustc` leak sites: `encoder.rs:2754` (`compute_hir_hash`), `encoder.rs:573–638` (`SourceFile`), `encoder.rs:210–421` (`BytePos`). | [`.rmeta` Early Cutoff](techniques/rmeta-early-cutoff.md) (`carnage_header` + `carnage-svh-driver`) |
| [ ] | **Cargo early cutoff & output checksums** | [rust-lang/cargo#17439](https://github.com/rust-lang/cargo/issues/17439), [#17626](https://github.com/rust-lang/cargo/issues/17626) | **Prototype verified:** `+179/-23` LOC patch across 4 Cargo files (`fingerprint/mod.rs`, `job_queue/job.rs`, `job_queue/mod.rs`, `compiler/mod.rs`) dropped rebuilt crates `6 -> 1` (check) / `6 -> 2` (build) on `bench-ws` and `5 -> 1` / `5 -> 2` on `ripgrep` with `0` false greens. | Cargo bypass in `carnage check` |
| [ ] | **Resident `rustc` daemon (`-Z daemon`)** | [compiler-team#1059](https://github.com/rust-lang/compiler-team/issues/1059), [rust#168197](https://github.com/rust-lang/rust/issues/168197) | Keeps `rustc` resident over a Unix socket. **Fleet finding:** must also persist AST/HIR (not just skip process startup) to beat the 295.8 ms `tokio` floor. | [AST Isolation Gate](techniques/ast-isolation-gate.md) (`carnage daemon` + `carnage-driver`) |
| [ ] | **Hollow `.rlib` pipelining in Bazel** | [bazelbuild/rules_rust#4582](https://github.com/bazelbuild/rules_rust/pull/4582) *(Open PR)*, [#3977](https://github.com/bazelbuild/rules_rust/issues/3977) | Uses `rustc -Z no-codegen --emit=link` for Buck2-style hollow `.rlib`s without `.rmeta` action collisions. | Custom `rules_rust` header action wiring |
| [ ] | **Early metadata pipelining (`-Z early-metadata`)** | `PowderworksCode/headstart` *(external prototype; needs MCP)* | Emits `.early-rmeta` after interface checks, before body typeck/borrowck (reported up to 54% faster clean `cargo check`). | Cold multi-crate serialization |
| [ ] | **Wasm proc-macro sandboxing** | [compiler-team#1017](https://github.com/rust-lang/compiler-team/issues/1017), [#475](https://github.com/rust-lang/compiler-team/issues/475) | Makes proc-macro expansions deterministic and soundly cacheable across runs and RBE. | Fail-closed proc-macro bailouts |
| [ ] | **Exec-crate global monomorphization & MIR-only `.rlib`s** | [compiler-team#1058](https://github.com/rust-lang/compiler-team/issues/1058), [#738](https://github.com/rust-lang/compiler-team/issues/738) | Defers `.rlib` monomorphization to the final binary and splits frontend from `-Z codegen-only`. | Redundant dev generic codegen |
| [ ] | **Polymorphic codegen experiment** | [rust-lang/goals#758](https://github.com/rust-lang/goals/issues/758) *(replaces [#124962](https://github.com/rust-lang/rust/issues/124962))* | Shares type-agnostic generic codegen via hidden layout/vtable args, shrinking monomorphization fan-out. | Manual `foo` -> `foo_inner` extraction |
| [ ] | **`rustc_public` v0.1 (StableMIR)** | [compiler-team#949](https://github.com/rust-lang/compiler-team/issues/949) | SemVer-stable crates.io API for MIR, types, and ABI layouts. | Eliminates nightly `rustc_private` ABI breakage in `carnage-driver` |
| [ ] | **Experimental TPDE `-O0` backend (`-Z llvm-tpde`)** | [rust-lang/goals#802](https://github.com/rust-lang/goals/issues/802), [tpde2/tpde](https://github.com/tpde2/tpde) | 10–20x faster `-O0` backend than LLVM with per-function LLVM fallback (ELF x86_64/arm64 today). | Slow LLVM `-O0` fallback compiles (e.g., `asm!` crates) |
| [ ] | **Wild incremental linker (Mach-O + `UnlinkAndReplace`)** | [wild-linker/wild#757](https://github.com/wild-linker/wild/issues/757) *(AMFI SIGKILL fixed in [#2375](https://github.com/wild-linker/wild/issues/2375)/[#2391](https://github.com/wild-linker/wild/pull/2391))* | Incremental section patching + atomic `unlink`/replace avoids macOS AMFI `SIGKILL` on relinks. | Slow fallback relinks |
| [ ] | **Unified test binary & pipelined test runs** | [rust-lang/cargo#13450](https://github.com/rust-lang/cargo/issues/13450), [#12327](https://github.com/rust-lang/cargo/issues/12327) | Links 1 workspace test binary instead of `N` binaries and runs tests while other targets link. | `hot_runner` test aggregation |
| [ ] | **Sound pure-test caching** | [RFC 3558](https://github.com/rust-lang/rfcs/blob/main/text/3558-libtest-json.md) ([rust#49359](https://github.com/rust-lang/rust/issues/49359)), [cargo#10673](https://github.com/rust-lang/cargo/issues/10673) | Standardizes JSON test events; pairing with `carnage`'s Sans-IO purity graph unblocks `#10673`. | `compute_changed_test_filter` (`executed=1 cached=N`) |
| [ ] | **ThinLTO incremental cache + DTLTO** | [rust-lang/rust#168049](https://github.com/rust-lang/rust/issues/168049), [llvm#126654](https://github.com/llvm/llvm-project/pull/126654) | Reuses ThinLTO `.o` files without frontend incremental comp; shrinks the ~10–45 s `--release` `lto = "thin"` tax after crate splitting. | Release link cost of small crates |
| [ ] | **Per-unit `build-dir` & lock-free artifact sharing** | [cargo#15010](https://github.com/rust-lang/cargo/issues/15010), [#16147](https://github.com/rust-lang/cargo/issues/16147), [#17287](https://github.com/rust-lang/cargo/issues/17287), [#17508](https://github.com/rust-lang/cargo/issues/17508) | Shared `<pkg>-<hash>/` artifact cache across worktrees without lock deadlocks. | Duplicate cold builds across git worktrees |
| [ ] | **Bazel `dylib` targets & persistent incremental workers** | [rules_rust#4175](https://github.com/bazelbuild/rules_rust/issues/4175), [#412](https://github.com/bazelbuild/rules_rust/issues/412) | Sub-50 ms hermetic Bazel dev loops via `dylib` tests and persistent workers. | Local-only `carnage daemon` |

---

## Unclaimed Upstream Gaps (Proven by `carnage` Prototypes)

No active upstream MCP or PR covers these four bottlenecks yet. Each has a verified local prototype and measurements on Apple M5 Ultra:

1. [ ] **Move `SourceFile` and `Span` tables into `CrateRootUnhashed` (or `.rmeta.spans` sidecar)**
   - *Gap:* `#851` separates `.rmeta` from `.rlib`, but `.rmeta` still encodes `SourceFile` checksums (`encoder.rs:573–638`) and inline `BytePos` spans (`encoder.rs:210–421`, cascading across ~55% of `.rmeta`). Even a comment edit changes ~2,000 bytes and breaks content-addressed early cutoff in Bazel and Cargo `#17439`.
   - *Upstream hook:* `CrateRootUnhashed` already exists at `compiler/rustc_metadata/src/rmeta/mod.rs:334` (`encoder.rs:845`). Moving `source_map` + out-of-band spans there and dropping `compute_hir_hash` (`encoder.rs:2754`) makes `.rmeta` bit-identical across comment and concrete-body edits.
2. [ ] **Per-file AST/HIR persistence inside `-Z daemon` (`#168197`)**
   - *Gap:* On 503-file `tokio`, sound sibling stubbing hits a **295.8 ms** floor (`expand` ~122 ms, `resolve` ~45 ms, `tcx.hir_body_owners()` whole-crate AST->HIR lowering **58–99 ms**, while `typeck + mir_borrowck` is only **5–9 ms**).
   - *Upstream hook:* Persist parsed/expanded sibling ASTs and lowered HIR/`DefId` tables in RAM inside `-Z daemon`, invalidating only the edited file unless a `macro_rules!` or `mod` structure changes.
3. [ ] **Compiler-native per-symbol `.rmeta` dependency manifests**
   - *Gap:* `#790` and `#17439` still rebuild every downstream crate when an unused `pub fn` signature changes.
   - *Prototype proof:* Emitting BLAKE3-128 per-symbol hashes (`symhashes.json`, `6–11 ms`) and exact `TyCtxt`-observed upstream `DefId` manifests (`symdeps.json`, `0.06–0.55 ms`) passed **30/30 adversarial soundness tests** (`0` false greens, covering `async !Send` across `.await`, glob conflicts, blanket trait impls, `pub use` re-exports, multi-hop `A->B->C`, `#[export_name]`, proc-macro fail-closed) and cut unused `pub fn` edits on `ripgrep` (`560.5 -> 339.2 ms`, `5 -> 1` crates) and `bench-ws` (`469.4 -> 177.4 ms`, `6 -> 1` crates). Replaces [pub-symbol-pruning.md](techniques/pub-symbol-pruning.md).
4. [ ] **W^X-safe dev jump slots + in-process `MAP_JIT` single-`DefId` Cranelift lowering**
   - *Gap:* [rust-lang/rust#6381](https://github.com/rust-lang/rust/issues/6381) (hot code replacement) is inactive. On macOS arm64, `dlopen` of any newly written `.dylib` hits a **~75–80 ms AMFI first-load floor** (`144.6 ms` with `rustc --emit=obj` + `cc -shared`).
   - *Prototype proof:* Lowering `tcx.optimized_mir(def_id)` (`0.27 ms`) directly into `cranelift-jit` `MAP_JIT` memory (`0.24 ms`) and swapping an `AtomicPtr` slot (`0.014 ms`) cut non-scalar hot-patching (struct deref, pointer loop, branch, shared host `AtomicU64` static) from `144.6 ms` to **0.587 ms patch-only (246.5x)** and **9.184 ms end-to-end (15.7x)** with `0 SIGKILL`, `0 dlopen`, `0 ld`, and `0` false greens (`E0308` and `E0499` rejected). Replaces [jit-hot-patching.md](techniques/jit-hot-patching.md).

---

## Source-Audit Queue (Code-Backed PR & `carnage` Candidates)

Discovered by direct line-level audit of `rust-lang/cargo`, `rust-lang/rust`, and `llvm/llvm-project` (2026-12-29):

### Approved Local Draft PRs (Ready to Open After `gh auth login`)
- [ ] **`rust-lang/cargo#17439` (`early-cutoff`):** Unstable `-Z early-cutoff` for unchanged `.rmeta` artifacts (R1 `APPROVE`, 81 tests + `fmt` + `clippy`).
- [ ] **`rust-lang/cargo#15125` (`fix-15125-profile-rustflags`, unblocks `#10271`):** Propagates base profile and `build-override` `rustflags` to target `cfg` discovery (R4 `APPROVE`, 245 tests + `fmt` + `clippy`).
- [ ] **`rust-lang/cargo` (`cargo-depinfo-skip-discarded`, `dep_info.rs:367–402`):** Dir-cache + `!allow_package` fast-skip cuts `try_canonicalize` by **-94.3%** (`513 -> 29`) and accelerates `translate_dep_info` **2.22–2.46x** (R6 `APPROVE`, 87 tests + `fmt` + `clippy`).
- [ ] **`rust-lang/cargo` (`cargo-single-pass-json-stderr`, `compiler/mod.rs:2241–2700`):** Single-pass JSON stderr parser with `#[cold]` multi-pass fallback cuts 10,000-line parse time **3.70x** (`393.7 -> 106.3 ms`) (R6 `APPROVE`, 84 tests + `fmt` + `clippy`).
- [ ] **`rust-lang/cargo` (`cargo-cache-target-spec-json`, `target_info.rs:320–346`):** Caches `--print=target-spec-json` via `Rustc::cached_output` with `RUSTC_BOOTSTRAP` and `.json` content hashing (R6 `APPROVE`, 73 tests + `fmt` + `clippy`).
- [ ] **`rust-lang/rust#168154` (`fix-168154-rmeta-hash`, part of `compiler-team#790`):** Moves `source_map` to `CrateRootUnhashed` (`+27/-7` compiler lines + `run-make` test, R2 `APPROVE`, 42 stage-1 tests + `./x fmt --check`).
- [ ] **`rust-lang/rust` (`rustc-o0-codegen-waste`, `context.rs:235–256`, `write.rs:907`):** Reuses `ModuleLlvm`'s `TargetMachine` and guards `LLVMRustRunFatLtoCleanup` (`+28/-14` lines, **-5.3%** 256-CGU `-O0` CPU `475 -> 450 ms`, R5 `APPROVE`, 48 stage-1 tests + `./x fmt --check`).
- [ ] **`rust-lang/rust` (`rustc-cgu-incr-merge`, `partitioning.rs:333–455`):** `DefPathHash` hash-bucketed incremental CGU merging cuts 270-module body-edit `.rcgu.o` rebuilds from **12–15 -> 1** (`0` add/remove cliff, R5 `APPROVE`, 46 `codegen-units` + `cgu-merge-stability` + 168 `incremental` tests + `./x fmt --check`).

### Remaining Upstream Candidates (Not Yet Drafted)
- [ ] **`rustc`: split `hir_crate_items` header vs body walk (`rustc_middle/src/hir/map.rs:376, 1361`)** — Stops `hir_free_items`, impls, traits, and variances from lowering all 503 files' bodies (`58–99 ms` on `tokio`).
- [ ] **`rustc`: raw byte-range copy in `OnDiskCache::serialize` (`rustc_incremental/src/persist/save.rs:75–85`)** — Avoids decoding and re-encoding 99.8% untouched `Green` queries (`up to 88 ms` on warm `tokio`).
- [ ] **`rustc`: separate SVH from interface-only `.rmeta` hash (`compiler-team#790` MCP required)** — `compute_hir_hash` (`encoder.rs:2765`) cannot be replaced with a `GlobalAsm`-only hash without an MCP because `tests/run-make/proc-macro-upstream-changes-crate-hash` requires concrete helper bodies to update SVH.
- [ ] **`cargo`: throttle SQLite `auto_gc` (`workspace/gc.rs:54–92`)** — Avoids a `MutateExclusive` lock + SQLite write transaction on every warm check (`5–20 ms`).
- [ ] **`lld`: parallelize `Writer::buildFixupChains` (`lld/MachO/Writer.cpp:1417–1461`)** — Parallel page-independent fixup chain construction.

### Remaining `carnage` Wins
- [ ] **Override `collect_and_partition_mono_items` in `carnage-driver`** — Single query hook (`partitioning.rs:1348`) for 1-fn or 1-`#[test]` codegen with stock nightly `rustc`.

---

## Falsified Priors (Tested & Rejected)

Recorded so we do not re-investigate dead ends:
- **`-Wl,-no_deduplicate` in `ld64.lld` (`lld/MachO/Options.td:466–469`):** No-op alias for `--icf=none` (already default). Use `-Wl,--no-deduplicate-strings -Wl,-no-deduplicate-symbol-strings -Wl,-ignore_optimization_hints` instead.
- **`-Wl,-no_uuid` in `ld64.lld` on macOS arm64:** Produces unrunnable binaries (`dyld: missing LC_UUID load command`, `SIGABRT`). Never emit on macOS.
- **`ld64.lld` `lib.rmeta` `unopenable` scan (`lld/MachO/InputFiles.cpp:2777–2854`):** Falsified on macOS. 31/31 real Rust `.rlib`s wrap `lib.rmeta` in valid 64-bit Mach-O objects (`0xfeedfacf`), so `unopenable` never triggers (`0.85 ms` noise across 29 `.rlib`s on LLD 23.1.8).
- **Naive `ExportList` removal in `llvm/lib/LTO/LTO.cpp:240–250`:** Unsafe. Legacy `ThinLTOCodeGenerator.cpp:482` still gates `thinLTOInternalizeModule()` on `!ExportList.empty()`, so dropping it risks cache collisions.
- **GlobalISel `-O0` flags on AArch64 LLVM 23 (`-enable-cse-in-irtranslator=false`, `-global-isel=0 -fast-isel=1`):** Slower (`+2.3%` to `+9.3%`) or noise on `med-150fn` and `globset`.
- **Unconditional `--offline` on satisfied `Cargo.lock`:** Min latency was slower on both `bench-ws` (`45.4 -> 52.2 ms`) and `globset` (`52.9 -> 59.0 ms`) and adds uncached-crate risk.
- **`-Z unpretty=expanded` pre-expanded sibling cache:** Fails macro hygiene (`E0433 ::alloc`, `E0658`) and runs **slower** on `tokio` (`280–320 ms` vs `224 ms`) because expanded `#[derive]`/`pin_project!` macros inflate source size and double `hir_lower` (`57.7 -> 120.8 ms`).
- **Stubbing sibling `async fn` bodies:** Unsound. Erases `.await` captures and turns `!Send` futures into `Send`, causing false greens on `tokio::spawn(sibling_async_fn())`. Locked by a regression test in `crates/carnage-driver`.
- **Out-of-process Cranelift IR cache (`rust-lang/goals#639`):** Regressed multi-core builds by 5% due to IPC and serialization overhead. Confirms keeping hot state in-process.
- **Global `--jobs-frontend=8` on small warm crates:** Regressed warm `globset` check (`143.7 -> 241.1 ms`) and warm `tokio` (`809.6 -> 899.9 ms`). Use parallel frontend for cold builds, not small warm edits.
- **In-place code-byte patching (`-Z patchable-function-entry`) on macOS arm64:** Violates W^X and AMFI code signing. Use data-pointer `AtomicPtr` jump slots + `MAP_JIT` instead.
