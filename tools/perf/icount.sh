#!/bin/bash
# usage: tools/perf/icount.sh <binA> <binB> <N> <workload>...   (workloads from tools/perf/out/<name>.js)
# Retired user-space instructions (deterministic, load-independent) of two thaw-js-node binaries; prints millions and B/A.
# Needs gcc and perf_event_open access to the own process tree (kernel.perf_event_paranoid <= 2).
D=$(cd "$(dirname "$0")" && pwd); A=$1; B=$2; N=$3; shift 3
[ -x "$D/out/icount" ] || { mkdir -p "$D/out"; gcc -O2 -o "$D/out/icount" "$D/icount.c" || exit 1; }
for w in "$@"; do
  a=$(PERF_N=$N TZ=UTC "$D/out/icount" "$A" "$D/out/$w.js" 2>&1 >/dev/null | awk '/INSTR/{print $2}')
  b=$(PERF_N=$N TZ=UTC "$D/out/icount" "$B" "$D/out/$w.js" 2>&1 >/dev/null | awk '/INSTR/{print $2}')
  python3 -c "print('%-12s %10.1fM %10.1fM  %.3f' % ('$w', $a/1e6, $b/1e6, $b/$a))"
done
