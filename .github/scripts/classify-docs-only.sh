#!/usr/bin/env bash
set -euo pipefail

# Classify whether a pull_request diff touches only docs/ or *.md files.
# Fails closed (docs_only=false) for non-PR events, empty diffs, or fetch errors.
# Usage: classify-docs-only.sh <event_name> <base_sha> [repo_dir]

event_name="${1:-}"
base_sha="${2:-}"
repo_dir="${3:-.}"

if [ "$event_name" != "pull_request" ] || [ -z "$base_sha" ]; then
  echo "docs_only=false"
  exit 0
fi

base_ref="$base_sha"
if ! git -C "$repo_dir" cat-file -e "${base_sha}^{commit}" 2>/dev/null; then
  if git -C "$repo_dir" fetch --no-tags --depth=1 origin "$base_sha" >/dev/null 2>&1; then
    base_ref="FETCH_HEAD"
  else
    echo "docs_only=false"
    exit 0
  fi
fi

changed="$(git -C "$repo_dir" diff --name-only "$base_ref" HEAD 2>/dev/null || true)"
if [ -n "$changed" ] && ! printf '%s\n' "$changed" | grep -qvE '(^docs/|\.md$)'; then
  echo "docs_only=true"
else
  echo "docs_only=false"
fi
