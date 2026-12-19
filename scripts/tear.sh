#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

if ! command -v bunx >/dev/null 2>&1; then
  printf 'error: bunx is required to run Tear models (install Bun from https://bun.sh)\n' >&2
  exit 1
fi

exec bunx --bun @anomaly/tear test tools/tear-models "$@"
