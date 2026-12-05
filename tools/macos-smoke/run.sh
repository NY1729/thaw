#!/usr/bin/env bash
# macOS smoke: builds smoke.ts with the release thaw binary and compares its output (hello, Buffer and typed arrays,
# Error.stack frames with function names, node:path/os/fs host symbols). Usage: run.sh [path/to/thaw]
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
thaw="${1:-$here/../../target/release/thaw}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
"$thaw" build "$here/smoke.ts" -o "$tmp/smoke"
"$tmp/smoke" > "$tmp/out.txt"
diff -u "$here/expected.txt" "$tmp/out.txt"
echo "macos smoke ok"
