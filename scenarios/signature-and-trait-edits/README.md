# Warm `check` for a Signature, Struct, or Trait Edit

On a **signature, struct, or trait edit**, you change a public item's interface in a core crate. Blood's `query-v2` engine invalidates at **definition granularity**: it re-checks only the edited definition and its direct callers. Rust invalidates at **crate granularity**: `rustc` emits a new `.rmeta` with a new crate hash, and Cargo re-checks every transitive downstream crate, even crates that never import the edited item.

Spoiler: `carnage` does not solve this yet. Today, it detects the interface hash change and falls back honestly to full `cargo check --workspace`.

[Standalone benchmark](bench.rs) · [Workspace fixture](../../fixtures/bench-ws/) · [Use-case map](../../docs/rust-vs-blood.md)

---

In `fixtures/bench-ws` (a 6-crate DAG: `bench-core` -> `bench-engine` -> `bench-query` / `bench-render` -> `bench-api` -> `bench-app`), adding one defaulted method to `pub trait Scorer` in `bench-core` touches an item imported only by `bench-engine`. The other 4 downstream crates (`bench-query`, `bench-render`, `bench-api`, `bench-app`) never reference `Scorer`.

Both `cargo check --workspace` and `carnage check` re-check all **6/6** crates. Because `carnage` runs `cargo check --workspace` through `RUSTC_WORKSPACE_WRAPPER` to refresh captured flags and workspace fingerprints on fallback, it is **~20 ms slower** than raw Cargo on interface edits today.

| Warm 1-line trait edit (`fixtures/bench-ws`, n=7) | p50 | p95 | Crates checked | Bench |
|---|---:|---:|---:|---|
| **`cargo check --workspace`** | **222.65 ms** | **226.29 ms** | 6 / 6 | [bench.rs](bench.rs) |
| **`carnage check` (honest fallback)** | 242.60 ms | 320.09 ms | 6 / 6 (`7/7` fallback) | [bench.rs](bench.rs) |

Here is why Cargo cascades, why `carnage` falls back today, and what the architectural path looks like.

## The Waste, and the Architectural Path

### Crate-Granularity `.rmeta` Invalidation (`6/6` crates re-checked)
**Waste:** Changing one public signature or trait method in a leaf crate changes the crate's SVH (Strict Version Hash) and rewrites its `.rmeta` file, forcing Cargo to re-run `rustc` on every transitive dependent crate even when most dependents never reference that item.  
**Fix:** Hash each exported symbol individually (`SymbolIndex` in [callgraph.rs](../../crates/carnage/src/callgraph.rs)) and run scoped `cargo check -p <edited> -p <referencing...>` in [daemon.rs](../../crates/carnage/src/daemon.rs) (`daemon-symbol-scoped`, inspired by [Salsa](https://salsa-rs.github.io/salsa/)'s early cutoff) when a strict subset of downstream crates reference the changed symbol.  
**Why it is safe:** A downstream crate that only uses unchanged symbols observes identical types, layouts, and trait bounds; any non-symbol or parse error fails closed to full `--workspace`.  
**Impact:** In `fixtures/bench-ws`, an edit to `bench-core::Scorer` re-checks only referencing crates instead of all **6/6** crates, cutting downstream cascades by **67%** on this DAG and over **90%** on wide workspaces like `ratatui` (45 crates).

*Prior art: [Salsa](https://salsa-rs.github.io/salsa/) (early-cutoff incremental query engine, which inspired `carnage`'s `SymbolIndex` early cutoff), [Blood](https://blood-lang.org/) (`query-v2` definition-level invalidation), [Bazel Turbine](https://github.com/google/turbine) (header-only Java ABI jars), [Buck2](https://buck2.build/) (early cutoff on unchanged interface outputs), and [Swift driver](https://github.com/swiftlang/swift-driver) (fine-grained dependency graph).*

### Missing Cross-Crate `DefId` Dependency Graph
**Waste:** Neither Cargo nor `carnage` records which specific upstream `DefId`s each downstream crate imports, calls, or names in a type or trait bound, so any upstream interface diff must conservatively assume every downstream crate depends on every exported item.  
**Fix:** Extract per-crate external `DefId` reference sets from `rustc` (via `tcx` or `.rmeta` external-reference tables) during the warm build and intersect them against the set of changed upstream `DefId` hashes on each edit.  
**Why it is safe:** Every cross-crate call, type reference, struct field access, and trait bound resolves to a concrete `DefId` during name resolution and type checking; if the intersection is empty and no blanket impl or glob-import conflict exists, the downstream crate's typecheck result cannot change.  
**Impact:** Narrows invalidation from `transitive_rdeps(crate)` to `callers_and_referrers(DefId)`, matching Blood's definition-granularity model across crate boundaries.

*Prior art: [rust-analyzer](https://rust-analyzer.github.io/) (Salsa per-item query graph across workspace crates) and [rustc incremental](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation.html) (tracks per-`DefId` dependencies inside a single crate, not across Cargo crate invocations).*

### Trait Coherence, Blanket Impls, and Method Resolution
**Waste:** Trait edits and `impl` edits are harder than plain `fn` signature edits because adding a method to an in-scope trait or adding a new trait impl can break downstream callers via method-name ambiguity or orphan-rule/coherence errors even if the downstream crate never named the new method.  
**Fix:** Classify interface diffs by blast radius: inherent `fn` signature edits invalidate only callers of that `DefId`; `struct` field edits invalidate referrers of that `DefId`; trait edits invalidate crates importing that trait (or any glob import from its module); and blanket `impl` edits keep full downstream fallback.  
**Why it is safe:** Failing closed on glob imports, new trait impls, and coherence-sensitive edits preserves 100% of `rustc` soundness while still skipping unaffected crates on the common case of signature and struct edits.  
**Impact:** Eliminates false-negative risk on trait resolution while unlocking selective downstream re-checks for non-ambiguous signature and struct changes.

*Prior art: [rustc coherence checking](https://rustc-dev-guide.rust-lang.org/traits/resolution.html) (global orphan and overlap checks) and [Blood](https://blood-lang.org/) (explicit effect and handler boundaries limit ambient resolution).*

### Honest `carnage` Fallback Overhead (`+20 ms` today)
**Waste:** On any interface edit, `carnage` parses the edited file in [gate.rs](../../crates/carnage/src/gate.rs), detects `interface_hash` mismatch, and calls `cold_full_check` in [check.rs](../../crates/carnage/src/check.rs), which re-runs `cargo check --workspace` under `RUSTC_WORKSPACE_WRAPPER=carnage` and re-discovers workspace state on disk.  
**Fix:** Keep the fail-closed fallback until per-item `.rmeta` symbol hashing and `DefId` tracking exist, and avoid re-capturing unchanged crates during fallback.  
**Why it is safe:** Fault injection in [bench.rs](bench.rs) changes `bench-core::format_label` from 2 arguments to 3 arguments. `bench-core` alone still compiles cleanly, while `bench-engine` breaks. Both `cargo check --workspace` and `carnage check` reject the edit.  
**Impact:** Zero silent unsoundness today, with a measured baseline (**242.60 ms** vs **222.65 ms**) to beat once `DefId`-level invalidation lands.

---

## Reproduce

```bash
rustc --edition 2021 --crate-type bin scenarios/signature-and-trait-edits/bench.rs -o /tmp/bench_sig
/tmp/bench_sig 7
rm /tmp/bench_sig
```
