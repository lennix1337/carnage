#!/usr/bin/env bash
set -euo pipefail

# Classify whether a pull_request diff touches only docs/ or *.md files.
# Fails closed (docs_only=false) for non-PR events, empty diffs, or fetch errors.
# Writes `docs_only=true|false` to $GITHUB_OUTPUT when set, and logs a clean summary.
# Usage: classify-docs-only.sh <event_name> <base_sha> [repo_dir]

event_name="${1:-}"
base_sha="${2:-}"
repo_dir="${3:-.}"

emit_result() {
  local docs_only="$1"
  local reason="$2"
  local count="$3"

  if [ -n "${GITHUB_OUTPUT:-}" ]; then
    printf 'docs_only=%s\n' "$docs_only" >> "$GITHUB_OUTPUT"
  else
    printf 'docs_only=%s\n' "$docs_only"
  fi

  if [ "$docs_only" = "true" ]; then
    printf '✓ Diff classification: docs-only (%s files) — skipping Rust build & tests\n' "$count" >&2
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
      {
        printf '### CI Summary\n\n'
        printf -- '- **Diff:** docs-only (%s files) — skipped Rust build and test stages\n' "$count"
      } >> "$GITHUB_STEP_SUMMARY"
    fi
  else
    printf '▸ Diff classification: code verification required (%s)\n' "$reason" >&2
  fi
}

if [ "$event_name" != "pull_request" ] || [ -z "$base_sha" ]; then
  emit_result "false" "event=${event_name:-unknown}" "0"
  exit 0
fi

base_ref="$base_sha"
if ! git -C "$repo_dir" cat-file -e "${base_sha}^{commit}" 2>/dev/null; then
  if git -C "$repo_dir" fetch --no-tags --depth=1 origin "$base_sha" >/dev/null 2>&1; then
    base_ref="FETCH_HEAD"
  else
    emit_result "false" "base commit unavailable; failing closed" "0"
    exit 0
  fi
fi

changed="$(git -C "$repo_dir" diff --name-only "$base_ref" HEAD 2>/dev/null || true)"
if [ -z "$changed" ]; then
  emit_result "false" "empty diff; failing closed" "0"
  exit 0
fi

file_count="$(printf '%s\n' "$changed" | wc -l | tr -d ' ')"
printf '::group::Changed files (%s)\n' "$file_count" >&2
printf '%s\n' "$changed" >&2
printf '::endgroup::\n' >&2

if ! printf '%s\n' "$changed" | grep -qvE '(^docs/|\.md$)'; then
  emit_result "true" "docs-only" "$file_count"
else
  emit_result "false" "${file_count} changed files include non-doc paths" "$file_count"
fi
