#!/usr/bin/env bash
# Code shape: warns when a Rust file passes 800 non-test lines, fails past 1,500 (1,000 for test files).
# Lines from the first `#[cfg(test)]` on are test lines. Takes directories to check; the whole repository by default.
set -euo pipefail
roots=()
for arg in "$@"; do roots+=("$(cd "$arg" && pwd)"); done
cd "$(dirname "$0")/.."
[ ${#roots[@]} -eq 0 ] && roots=("$PWD")
status=0
while IFS= read -r file; do
  total=$(wc -l < "$file" | tr -d ' ')
  case "$file" in
    */tests/*|*/benches/*) limit=1000; count=$total; kind="test" ;;
    *) cut=$(grep -n -m1 '^#\[cfg(test)\]' "$file" | cut -d: -f1 || true)
       count=$(( ${cut:-$((total + 1))} - 1 )); limit=1500; kind="code" ;;
  esac
  if [ "$count" -gt "$limit" ]; then
    echo "error: $file has $count $kind lines (limit $limit)"; status=1
  elif [ "$kind" = code ] && [ "$count" -gt 800 ]; then
    echo "warning: $file has $count non-test lines (keep under 800)"
  fi
done < <(for r in "${roots[@]}"; do git ls-files --cached --others --exclude-standard -- "$r/*.rs" "$r/**/*.rs"; done | sort -u)
exit $status
