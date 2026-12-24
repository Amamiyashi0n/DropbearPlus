#!/usr/bin/env bash
# Legacy Windows compatibility wrapper forwarding to scripts/build.sh.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$SCRIPT_DIR/../build.sh" "$@"
