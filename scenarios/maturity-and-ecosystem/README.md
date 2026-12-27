# Maturity and Ecosystem

On **maturity and ecosystem**, the tradeoff is not close. Blood `0.0.24` is a pre-alpha compiler with unaudited crypto/TLS and no stability guarantee before 1.0. Rust `1.101.0` ships a battle-tested borrow checker, audited crypto/TLS crates, crates.io, and a stable toolchain with IDE and debugger support.

Spoiler: bringing Blood's warm-loop speed into Rust beats switching languages.

[Audit script](audit.rs) · [Rust vs Blood map](../../docs/rust-vs-blood.md) · [Warm check scenario](../warm-check-fn-body/README.md)

---

Switching languages to save **~100 ms** on a warm `check` trades a small tooling cost for a massive risk surface. Every production dependency, TLS stack, debugger hook, and borrow-checker edge case would have to be rebuilt or trusted without years of field testing.

Instead, **[brs](../../crates/brs/)** keeps the entire Rust language, Cargo ecosystem, and `rustc` type checker intact while cutting the warm edit loop.

| Dimension | Blood `0.0.24` | Rust `1.101.0` + `brs` |
|---|---|---|
| **Stability** | Pre-alpha, no guarantee before 1.0 | Stable `rustc 1.101.0` and `cargo 1.101.0` |
| **Memory safety** | Early compiler implementation | Battle-tested `mir_borrowck` |
| **Crypto and TLS** | Unaudited | Audited crates (`rustls`, `ring`, `aws-lc-rs`) |
| **Dependencies** | Minimal ecosystem | Full crates.io graph |
| **Tooling** | Early IDE and debugger story | `rust-analyzer`, `clippy`, `lldb`, `gdb`, `miri` |
| **Warm `check`** | **28.52 ms** | **15.37 ms** (`brs-driver`) |

Here is why keeping Rust wins on each front,

## The Risk of Switching, and How We Keep Rust

### Borrow Checker Soundness
**Waste:** Switching to a pre-alpha compiler exposes production code to undiscovered type-system and soundness bugs.  
**Fix:** Run real `rustc` `tcx.typeck(def_id)` and `tcx.mir_borrowck(def_id)` on every edited body instead of reimplementing the type checker ([brs-driver](../../crates/brs-driver/src/main.rs)).  
**Why it is safe:** `rustc` enforces the exact same ownership, lifetime, and trait rules on every fast check that it enforces in `cargo build`.  
**Impact:** Keeps full borrow-checker soundness while checking a 1-line edit in **15.37 ms** (**8.3x** faster than `cargo check`).

*Prior art: [rustc mir_borrowck](https://rustc-dev-guide.rust-lang.org/borrow_check.html) and [Miri](https://github.com/rust-lang/miri) (drop-in: `brs` invokes `rustc`'s own queries instead of building a second checker).*

### Audited Crypto and TLS
**Waste:** Moving off Rust forces teams to either trust unaudited native crypto/TLS code or maintain fragile C bindings.  
**Fix:** Keep Cargo's dependency graph unchanged so projects continue building against audited crates like `rustls` and `ring` with zero source changes.  
**Why it is safe:** `brs` never rewrites upstream crate sources, never touches `target/`, and falls back to full `cargo` on any interface, macro, or build-script edit.  
**Impact:** Preserves **100%** compatibility with audited Rust crypto and TLS crates while eliminating warm-check overhead.

*Prior art: [rustls](https://github.com/rustls/rustls), [ring](https://github.com/briansmith/ring), and [cargo-audit](https://github.com/rustsec/rustsec/tree/main/cargo-audit) (drop-in: no fork or alternate package manager required).*

### crates.io and Supply Chain
**Waste:** A pre-alpha language lacks mature libraries for HTTP, serialization, async I/O, CLI parsing, and observability.  
**Fix:** Replay Cargo's exact resolved flags and upstream `.rmeta` artifacts ([check.rs](../../crates/brs/src/check.rs)) so `crates.io` dependencies work out of the box.  
**Why it is safe:** `Cargo.lock` remains the single source of truth for resolved crate versions, checksums, and features.  
**Impact:** Unlocks warm-check speedups on real `crates.io` projects like `ripgrep` (**24.9x**), `clap` (**9.4x**), `ratatui` (**6.7x**), and `tokio` (**3.2x**).

*Prior art: [crates.io](https://crates.io/), [cargo-vet](https://mozilla.github.io/cargo-vet/), and [cargo-deny](https://embarkstudios.github.io/cargo-deny/) (drop-in: `brs` layers on top of standard Cargo workspaces).*

### Stable Toolchain, IDEs, and Debuggers
**Waste:** Leaving Rust forfeits `rust-analyzer`, `rustfmt`, `clippy`, `lldb`/`gdb` pretty-printers, and DWARF debug info tuned over a decade.  
**Fix:** Keep `brs` as an optional fast loop beside standard `cargo`, leaving final builds, tests, and debug symbols to `rustc` and `cargo`.  
**Why it is safe:** The final binary always comes from normal `cargo build`, so IDE diagnostics, debuggers, and CI pipelines require zero migration.  
**Impact:** Teams get Blood-class edit latency today with **0** migration cost and **100%** toolchain continuity.

*Prior art: [rust-analyzer](https://rust-analyzer.github.io/), [clippy](https://github.com/rust-lang/rust-clippy), and [cargo](https://doc.rust-lang.org/cargo/) (drop-in: existing editor and debugger configs keep working unchanged).*

---

## Workspace Audit Snapshot

Run [audit.rs](audit.rs) with `rustc` alone (zero external dependencies) to inspect the local toolchain, `unsafe` block surface, and test count:

```sh
rustc --edition 2021 --crate-type bin scenarios/maturity-and-ecosystem/audit.rs -o /tmp/audit_mat && /tmp/audit_mat
```

Measured output on this workspace:

| Metric | Value |
|---|---|
| `rustc` | `rustc 1.101.0 (4fe83d837 2026-12-22)` |
| `cargo` | `cargo 1.101.0 (6b5fa4792 2026-12-16)` |
| `unsafe` blocks in `crates/` | **24** (across 4/11 `.rs` files) |
| Workspace tests passing | **38** |

See the full scenario matrix in [docs/rust-vs-blood.md](../../docs/rust-vs-blood.md).
