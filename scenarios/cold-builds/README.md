# Cold Builds

On a **cold build** of small zero-dependency code, Blood (`blood 0.0.24`) and Rust (`cargo` + `rustc`) are essentially tied. Blood runs a cold `test` in **815-839 ms**, and Rust runs a cold `test` in **813 ms** ([rust-vs-blood.md](../../docs/rust-vs-blood.md)). Rust slows down as soon as a project pulls in a large crates.io dependency graph, because Cargo compiles every transitive crate, builds and runs proc-macros, lowers MIR through LLVM, and links the final binary.

[Standalone benchmark](bench.rs) · [Full use-case map](../../docs/rust-vs-blood.md)

---

Cold builds have no warm cache to reuse. Every byte of source code must be parsed, type-checked, lowered to machine code, and linked into an executable.

| Cold `test` (small zero-dep code) | Rust (`cargo` + `rustc`) | Blood (`blood 0.0.24`) | Bench |
|---|---:|---:|---|
| **Cold `test`** | **813 ms** | 815-839 ms | [bench.rs](bench.rs) |

On small zero-dep crates, process startup, std metadata loading, and linking dominate both toolchains equally. The gap opens on real crates.io workspaces with hundreds of transitive dependencies.

## The Waste, and How We Deal With It

### Repeated Dependency Compilation
**Waste:** A clean `target/` directory on CI or a fresh checkout compiles every unchanged crates.io dependency from scratch on every machine.  
**Fix:** Share compiled crate artifacts across builds and machines through a content-addressed compiler cache keyed on source, flags, and toolchain hash.  
**Why it is safe:** Compiler outputs are deterministic for a given input graph, compiler version, and target triple, so a cache hit matches a fresh local compilation.  
**Impact:** Turns clean rebuilds of unchanged dependency graphs into cache downloads instead of full CPU-bound compilation.

*Prior art: [sccache](https://github.com/mozilla/sccache) (drop-in via `RUSTC_WRAPPER`, caches crate compilation across local workspaces and CI buckets).*

### LLVM Codegen for Debug and Test Builds
**Waste:** LLVM spends most of cold-build CPU time on IR optimization passes even when building unoptimized dev or test binaries that will run once and be discarded.  
**Fix:** Use a fast, linear-time code generator backend such as Cranelift for dev and test builds, reserving LLVM for `--release`.  
**Why it is safe:** Cranelift implements the same Rust semantics and ABI contract for debug builds while skipping LLVM's heavy optimization pipeline.  
**Impact:** Cuts codegen time on large dependency graphs while leaving release performance on LLVM unchanged.

*Prior art: [rustc_codegen_cranelift](https://github.com/rust-lang/rustc_codegen_cranelift) (nightly `-Z codegen-backend=cranelift`, trades peak runtime speed for faster cold dev/test builds).*

### Proc-Macro Builds and Serial Frontend Work
**Waste:** Proc-macro crates compile as separate host dylibs (often pulling in `syn`, `quote`, and `proc-macro2`) and serialize the critical path before downstream crates can even start expanding, while `rustc` runs frontend phases mostly on one thread per crate.  
**Fix:** Enable parallel frontend compilation in `rustc` and keep proc-macro dependency trees minimal or precompiled in CI caches.  
**Why it is safe:** Parallel query evaluation inside `rustc` preserves the same HIR, type-checking, and borrow-checking results as single-threaded execution.  
**Impact:** Uses more CPU cores during frontend parsing, name resolution, and type-checking, reducing wall time on wide crates.

*Prior art: [cargo -Z threads](https://doc.rust-lang.org/cargo/reference/unstable.html) (nightly parallel `rustc` frontend with `-Z threads=N`) and [watt](https://github.com/dtolnay/watt) (precompiled WebAssembly proc-macros to avoid rebuilding `syn`/`quote`).*

### Link Time on Large Binaries
**Waste:** System linkers perform slow single-threaded symbol resolution and relocation processing on large Rust binaries and test executables packed with monomorphized generics and debug info.  
**Fix:** Swap the system linker for a modern parallel linker designed for high-core-count machines.  
**Why it is safe:** Drop-in linkers consume the same object files and emit standard ELF/Mach-O/PE executables without changing program semantics.  
**Impact:** Cuts final link wall time from seconds down to fractions of a second on large crates.io binaries and test suites.

*Prior art: [mold](https://github.com/rui314/mold) (mature parallel linker for Linux/Unix) and [wild](https://github.com/davidlattimore/wild) (fast incremental-capable linker written in Rust).*

---

## Running the Benchmark

Compile and run [bench.rs](bench.rs) with only `std`:

```sh
rustc --edition 2021 --crate-type bin scenarios/cold-builds/bench.rs -o /tmp/bench_cold
/tmp/bench_cold
```

Each iteration creates a fresh temporary `--target-dir`, runs `cargo check` and `cargo test`, records wall time, and deletes the temporary directory so every run is a true cold build.

## Fast Dev Linking (Cargo & Bazel)

Pair `lld`/`mold` with dynamic linking in dev so relinking stays sub-second:

- **Cargo (`.cargo/config.toml`):**
  ```toml
  [target.aarch64-apple-darwin]
  rustflags = ["-C", "link-arg=-fuse-ld=lld", "-C", "prefer-dynamic"]
  ```
  *(Or wrap heavy dev-only dependencies in a `crate-type = ["dylib"]` crate, like Bevy's `dynamic_linking` feature.)*

- **Bazel (`.bazelrc` with `rules_rust`):**
  ```bash
  build --compilation_mode=fastbuild
  build:dev-dynamic --dynamic_mode=fully
  build:dev-dynamic --@rules_rust//rust/settings:experimental_use_cc_common_link=true
  ```
