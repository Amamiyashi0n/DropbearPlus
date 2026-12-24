#!/usr/bin/env bash
# Convenience wrapper for Linux builds; forwards to unified scripts/build.sh.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ $# -eq 0 ]]; then
  exec "$SCRIPT_DIR/../build.sh" --target linux-x64
fi
has_target=0
for arg in "$@"; do
  if [[ "$arg" == "--target" || "$arg" == "-t" || "$arg" == "--test-only" || "$arg" == "-h" || "$arg" == "--help" ]]; then
    has_target=1
    break
  fi
done
if [[ "$has_target" -eq 1 ]]; then
  exec "$SCRIPT_DIR/../build.sh" "$@"
fi
exec "$SCRIPT_DIR/../build.sh" --target linux-x64 "$@"
