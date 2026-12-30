#!/usr/bin/env bash
set -euo pipefail

# Restore immutable Registry-Only CoW Seeds using a cached carnage binary.
# No-op when the cached binary is absent (cache miss).
# Usage: restore-seed.sh <profile> [workspace ...]

profile="${1:?missing profile}"
shift

bin="${CARNAGE_CI_BIN:-$HOME/.cache/carnage/ci-bin/carnage}"
if [ ! -x "$bin" ]; then
  exit 0
fi

args=()
if [ "$#" -eq 0 ]; then
  args+=(-w ".")
else
  for ws in "$@"; do
    args+=(-w "$ws")
  done
fi

exec "$bin" seed restore "${args[@]}" --profile "$profile"
