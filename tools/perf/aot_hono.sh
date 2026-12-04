#!/bin/sh
# usage: aot_hono.sh <thaw-binary> <appdir containing app.ts + node_modules/hono> ; builds the AOT Hono app and prints req/s + RSS
T=$1; D=$2; cd "$D" || exit 1
$T build app.ts -o app.bin >/dev/null 2>&1 || { echo build failed; exit 1; }
for i in 1 2 3 4 5; do /usr/bin/time -f "rss_kb=%M wall=%e" ./app.bin; done 2>&1
