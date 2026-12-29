# CARNAGE.md — Fast-Iteration Checklist

## Setup (Optional 1-Command Nightly Driver)
- `carnage install-driver` — install nightly `carnage-driver` for 15–30 ms RAM checks + compiler call graph
- `carnage status -w .` — confirm `driver=ready` (and inspect cache hits)

## Workspace configuration
Add these tables to the root `Cargo.toml`.
Use `workspace = true` under `[lints]` in each member.
Run `cargo build --profile profiling` for release code with debug symbols.

```toml
[workspace.lints.clippy]
await_holding_lock = "deny"
cast_possible_truncation = "warn"
indexing_slicing = "warn"
undocumented_unsafe_blocks = "deny"

[profile.profiling]
inherits = "release"
debug = true
strip = false

[workspace.metadata.carnage]
packs = ["fast", "safe", "live", "verify"]
```

Blood treats libraries as core by default under `safe`.
Grant only the capabilities a member needs in its `Cargo.toml`.

```toml
[package.metadata.carnage]
allow_io = ["transport"]
allow_ffi = ["bindings"]
```

## Inner Loop
- `carnage daemon -w . &` — start the resident worker
- `carnage check -w .` — run warm function-body type/borrow check
- `carnage test -w .` — run Cranelift hot-patched, scoped tests
- `carnage status -w .` — inspect cache hits and driver status (`driver=ready`)
- `carnage stop -w .` — stop the resident worker

## Code Layout Rules
- Put hot logic in concrete functions (non-generic, non-`#[inline]`, non-`const`, non-`async`, non-`impl Trait`).
- Keep generic, `#[inline]`, `const`, and `async fn` wrappers thin by delegating into concrete `*_inner` helpers.
- Enforce sans-IO: pass filesystem, network, and clock access behind narrow traits (`Fs`, `Clock`, `Net`).
- Do not use `std::fs::File`, `std::net::TcpStream`, or `std::time::SystemTime` in core crates (enforced by `clippy.toml`).

## Verification & Safety
- Edits to signatures, visibility, generics, `const fn`, `async fn`, `#[inline]`, `impl Trait`, macros, `static`/`const`, or syntax fail closed to `cargo`.
- Run `cargo test --workspace` before committing.
