#!/usr/bin/env bash
# Compatibility wrapper forwarding to the unified cross-platform build driver scripts/build.sh.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$SCRIPT_DIR/build.sh" "$@"
