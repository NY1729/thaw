#!/bin/sh
# usage: tools/perf/build.sh <npm-dir containing node_modules + esbuild> ; writes tools/perf/out/*.js
set -e
D=$(cd "$(dirname "$0")" && pwd); NM=${1:?npm dir}; mkdir -p "$D/out"
for f in "$D"/workloads/*.js; do
  n=$(basename "$f" .js)
  sed "s#__WORKLOAD__#$f#" "$D/driver.js" > "$D/out/$n.entry.js"
  NODE_PATH=$NM/node_modules "$NM/node_modules/.bin/esbuild" "$D/out/$n.entry.js" --bundle --platform=node --format=cjs \
    --outfile="$D/out/$n.js" --log-level=error 2>&1 || echo "bundle failed: $n"
done
