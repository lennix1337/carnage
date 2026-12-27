# Macros and `@derive`

Blood runs `@derive` functions directly inside the compiler on typed definitions, with no separate host crate build and no token-stream parser dependency tree. On a warm 1-line body edit in Blood's three official derive examples (`derive-soa`, `derive-json`, `derive-cli`), Blood 0.0.24 checks in **24.44–42.14 ms**, while normal `cargo check` takes **121.73–126.94 ms**.

Rust pays twice for procedural derives: once to compile the proc-macro crate graph (`proc-macro2`, `quote`, `syn`, plus the derive crate) into a host dynamic library, and again on every edit when `rustc` loads that library and re-expands tokens across the entire crate.

[Runnable derive examples](../../examples/src/) · [Standalone benchmark](bench.rs) · [3-way parity results](../../docs/blood-parity.md)

---

Splitting procedural derives from declarative macros, and skipping untouched macro expansions during warm body checks, closes the gap in safe Rust without changing language semantics. On all three official Blood derive examples, resident `carnage-driver` checks a 1-line body edit in **11.03–12.79 ms** (**1.95x–3.29x** faster than Blood, **9.7x–11.2x** faster than `cargo check`).

| Official Blood Example | Rust Mechanism | Normal Rust (`cargo check`) | Blood 0.0.24 | `carnage-driver` | Speedup vs Blood / Cargo |
|---|---|---:|---:|---:|---:|
| **`derive-soa`** ([.blood](../../examples/blood/derive-soa.blood) · [.rs](../../examples/src/derive_soa.rs)) | `macro_rules! define_soa!` | 123.87 ms | 24.44 ms | **11.03 ms** | **2.22x** / **11.2x** |
| **`derive-json`** ([.blood](../../examples/blood/derive-json.blood) · [.rs](../../examples/src/derive_json.rs)) | `#[derive(Serialize, Deserialize)]` | 121.73 ms | 24.47 ms | **12.57 ms** | **1.95x** / **9.7x** |
| **`derive-cli`** ([.blood](../../examples/blood/derive-cli.blood) · [.rs](../../examples/src/derive_cli.rs)) | Plain typed parser (`parse_orbit`) | 126.94 ms | 42.14 ms | **12.79 ms** | **3.29x** / **9.9x** |

Here is where the time goes, and how to remove it.

Here is Blood's in-compiler `@derive` beside a zero-proc-macro Rust `macro_rules!` equivalent:

```blood
// Blood (examples/blood/derive-soa.blood) — runs inside the compiler
@derive(Copy, std.SoA)
struct Star { x: u8, y: u8 }
```

```rust
// Rust (examples/src/derive_soa.rs) — zero proc-macro crates, expands directly in rustc
define_soa! {
    pub struct Star => pub struct StarSoA { x: u8, y: u8 }
}
```

## The Waste, and How We Deal With It

### Separate proc-macro compilation (`syn` / `quote` / `proc-macro2`)
**Waste:** Every procedural `#[derive]` pulls in a host-side compiler pipeline (`proc-macro2`, `unicode-ident`, `quote`, `syn`, and the derive crate itself) that Cargo must compile and link into a shared library before it can even start checking the downstream crate.  
**Fix:** Reserve proc-macro derives for ecosystems that genuinely need attribute-rich reflection (like `serde` in [derive_json.rs](../../examples/src/derive_json.rs)), replace simple derives with declarative `macro_rules!` ([derive_soa.rs](../../examples/src/derive_soa.rs)) or direct typed code ([derive_cli.rs](../../examples/src/derive_cli.rs)), and cache compiled proc-macro dylibs across builds.  
**Why it is safe:** Declarative macros and plain Rust functions undergo the exact same type checking, borrow checking, and hygiene rules as hand-written code, while keeping `serde_derive` where its full field-attribute matrix is actually used.  
**Impact:** Eliminates host proc-macro crate compilation entirely for `derive-soa` (generating `StarSoA` columns at **1.07–1.44 ms** per 1M rows) and `derive-cli`, while keeping cold rebuilds minimal when only `serde_derive` remains.

*Prior art: [watt](https://github.com/dtolnay/watt) (precompiles proc-macro crates to WASM and runs them in a tiny interpreter to avoid compiling `syn`/`quote`/`proc-macro2` from source), [Blood](https://blood-lang.org/) (runs `@derive` functions directly inside the compiler), and [miniserde](https://github.com/dtolnay/miniserde) / [nanoserde](https://github.com/not-fl3/nanoserde) (lightweight serialization without `syn`).*

### Unnecessary proc-macro derives for structural codegen
**Waste:** Reach-for-proc-macro habits push simple structural transforms (columnar SoA wrappers, typed CLI flag parsers, URL builders) into external proc-macro crates, forcing every workspace member to pay dylib build time and opaque macro diagnostics.  
**Fix:** Use hygienic `macro_rules!` for structural type generation (`define_soa!` in [derive_soa.rs](../../examples/src/derive_soa.rs)) and plain match-based parsers for small command schemas (`parse_orbit` in [derive_cli.rs](../../examples/src/derive_cli.rs)).  
**Why it is safe:** `macro_rules!` is built into `rustc`, enforces call-site hygiene on local bindings, expands deterministically with zero external dependencies, and produces standard `rustc` type errors on invalid fields.  
**Impact:** Compiles inside `rustc` with **0** proc-macro crates, **0** extra host link steps, and zero runtime overhead over hand-written structs.

*Prior art: [`macro_rules!`](https://doc.rust-lang.org/reference/macros-by-example.html) (drop-in, built into stable `rustc`), [`rustc` declarative derives](https://github.com/rust-lang/rust/issues/143549) (tracking `macro_rules!` `#[derive]` in `rustc` so libraries can ship derives without proc-macro crates), and `rustc` built-in derives (`Copy`, `Clone`, `Debug`, `PartialEq`, `Eq`, `Default`).*

### Full-crate token re-expansion on every warm edit
**Waste:** Even after `serde_derive` is already compiled in `target/`, editing a single line inside `record()` in [derive_json.rs](../../examples/src/derive_json.rs) or `pack()` in [derive_soa.rs](../../examples/src/derive_soa.rs) makes `cargo check` re-parse the whole crate, reload the proc-macro dylib, and re-expand every `#[derive]` and `macro_rules!` invocation in every untouched sibling file (**121.73–126.94 ms**).  
**Fix:** Hash crate interfaces separately from concrete function bodies ([gate.rs](../../crates/carnage/src/gate.rs)), stub unchanged concrete sibling bodies in RAM ([stub.rs](../../crates/carnage-driver/src/stub.rs)), and run `tcx.typeck(def_id)` and `tcx.mir_borrowck(def_id)` only on the edited function in resident [carnage-driver](../../crates/carnage-driver/src/main.rs).  
**Why it is safe:** Editing the body of a concrete function cannot alter any `#[derive]` input struct, attribute, or generated trait impl; any edit touching a struct definition, attribute, or macro invocation fails the interface hash check and falls back to full `cargo check`.  
**Impact:** Drops warm 1-line body checks from **121.73 ms** to **12.57 ms** on `derive_json.rs` (**9.7x**), from **123.87 ms** to **11.03 ms** on `derive_soa.rs` (**11.2x**), and from **126.94 ms** to **12.79 ms** on `derive_cli.rs` (**9.9x**).

*Prior art: [Blood](https://blood-lang.org/) (`query-v2` definition-level incremental checking), [rust-analyzer](https://rust-analyzer.github.io/) (Salsa-memoized macro expansion across edits, skips borrowck), and [watt](https://github.com/dtolnay/watt) (deterministic sandboxed WASM proc-macro execution enabling cacheable expansions).*

### Untyped token-stream round-tripping
**Waste:** Rust's `proc_macro::TokenStream` interface erases type information before invoking a derive, forcing proc macros to re-parse Rust syntax with `syn`, emit flat tokens with `quote`, and hand them back to `rustc` to parse a second time.  
**Fix:** Where a derive only needs field names and types declared at the call site, keep the schema inside a declarative macro (`define_soa!`) so `rustc` parses the AST once; where full serde attributes are needed, isolate derived data types into small leaf modules so edits to business logic never trigger derive re-expansion.  
**Why it is safe:** Separating data declarations from behavior preserves identical public types and `Serialize`/`Deserialize` impls while shrinking the surface area that invalidates macro expansion.  
**Impact:** Keeps `#[derive(Serialize, Deserialize)]` re-expansion off the hot edit path and avoids duplicating syntax parsing for structural derives.

*Prior art: [Blood](https://blood-lang.org/) (typed in-compiler `@derive`), [Zig `comptime`](https://ziglang.org/documentation/master/#comptime) (compile-time reflection over resolved types), and [`rustc` declarative derives](https://github.com/rust-lang/rust/issues/143549) (avoiding `syn`/`quote` round-trips for standard derive patterns).*

---

## Reproducing the Numbers

Run the standalone benchmark to measure full cold rebuild (including `proc-macro2`/`quote`/`syn`/`serde_derive`) against warm `cargo check` edits on `examples/src/derive_json.rs` and `examples/src/derive_soa.rs`:

```bash
rustc --edition 2021 --crate-type bin scenarios/macros-and-derive/bench.rs -o /tmp/bench_macros
/tmp/bench_macros 3
rm -f /tmp/bench_macros
```

Verify all 24 Blood-parity tests (including `derive_soa`, `derive_json`, and `derive_cli`):

```bash
cargo test -p blood-examples
```
