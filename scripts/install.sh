#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="${BRS_INSTALL_DIR:-$HOME/.local/bin}"
mkdir -p "$BIN_DIR"

echo "==> Building carnage (stable)..."
cargo build --release --manifest-path "$ROOT/Cargo.toml"
cp "$ROOT/target/release/carnage" "$BIN_DIR/carnage"
echo "    installed $BIN_DIR/carnage"

if rustup toolchain list | grep -q '^nightly'; then
    echo "==> Building brs-driver (nightly rustc_private)..."
    SYSROOT="$(rustc +nightly --print sysroot)"
    LINKER_FLAG=""
    if [[ "$(uname -s)" == "Darwin" && -x /usr/bin/clang ]]; then
        LINKER_FLAG="-C linker=/usr/bin/clang"
    fi
    RUSTFLAGS="$LINKER_FLAG -L $SYSROOT/lib -C link-arg=-Wl,-rpath,$SYSROOT/lib" \
        cargo +nightly build --release --manifest-path "$ROOT/crates/brs-driver/Cargo.toml"
    cp "$ROOT/crates/brs-driver/target/release/brs-driver" "$BIN_DIR/brs-driver"
    echo "    installed $BIN_DIR/brs-driver"
else
    echo "==> Skipping brs-driver (nightly toolchain not installed)."
    echo "    To enable the 12 ms targeted rustc_driver fast path:"
    echo "    rustup toolchain install nightly --profile minimal --component rustc-dev"
fi

echo "==> Done. Run: carnage doctor"
