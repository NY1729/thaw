#!/bin/bash
# usage: run-shard.sh SHARD OUT.jsonl [jobs]   (shard names from shards.json; "all" runs every shard in turn)
# env: TEST262_DIR, THAW_JS_NODE, SHARDS_FILE (default shards.json; shards-intl.json for the intl402 run)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
sf=${SHARDS_FILE:-$here/shards.json}
names=$1; [ "$1" = all ] && names=$(python3 -I -c "import json,sys;print(' '.join(json.load(open('$sf'))))")
for s in $names; do
  args=$(python3 -I -c "
import json,sys,shlex
c=json.load(open('$sf'))['$s']
print('--dirs',shlex.quote(c['dirs']),'--exclude',shlex.quote(c.get('exclude','')))")
  start=$(date +%s)
  eval python3 -I "$here/run.py" --out "$2" $args --jobs "${3:-3}"
  echo "shard $s: $(( $(date +%s) - start )) s" >&2
done
