#!/usr/bin/env bash
# Code shape: reports Blood and Objective-C file line counts. Takes directories to check; the whole repository by default.
set -euo pipefail
roots=()
for arg in "$@"; do roots+=("$(cd "$arg" && pwd)"); done
cd "$(dirname "$0")/.."
[ ${#roots[@]} -eq 0 ] && roots=("$PWD")
status=0
while IFS= read -r file; do
  total=$(wc -l < "$file" | tr -d ' ')
  case "$file" in
    *_tests.blood|*_bench.blood) limit=2000; kind="test" ;;
    *) limit=1800; kind="code" ;;
  esac
  if [ "$total" -gt "$limit" ]; then
    echo "warning: $file has $total $kind lines (limit $limit)"
  fi
done < <(for r in "${roots[@]}"; do git ls-files --cached --others --exclude-standard -- "$r/*.blood" "$r/**/*.blood" "$r/*.m" "$r/**/*.m"; done | sort -u)
exit $status
