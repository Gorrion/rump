#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

"$SCRIPT_DIR/linux/build-linux.sh"
"$SCRIPT_DIR/windows/build-windows.sh"

echo
echo "All release assets:"
ls -lh "$SCRIPT_DIR/../dist"
