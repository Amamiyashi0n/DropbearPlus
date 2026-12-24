#!/usr/bin/env bash
# Legacy compatibility wrapper forwarding to scripts/windows/build-from-linux.sh.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$SCRIPT_DIR/build-from-linux.sh" "$@"
