#!/bin/sh
# usage: tools/perf/pgo.sh [thaw] ; `thaw prepare` with runtime archives optimised from a training run (PGO).
# Training is offline: the micro workloads, the parity corpus and tools/perf/pgo. LLVM_PROFDATA must be at least rustc's LLVM.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd); cd "$root"
thaw=${1:-$root/target/release/thaw}
work=${PGO_DIR:-$root/target/pgo}
profdata=${LLVM_PROFDATA:-${LLVM_SYS_221_PREFIX:+$LLVM_SYS_221_PREFIX/bin/}llvm-profdata}
rm -rf "$work/raw" "$work/train"; mkdir -p "$work/raw" "$work/train"

# The runner calls into the runtime archives, which `thaw build` links and cargo does not: hand them to its link.
export CARGO_TARGET_DIR="$work/gen"
gen="-Cprofile-generate=$work/raw"
RUSTFLAGS=$gen cargo build --profile thaw-rt -p thaw-std -p thaw-runtime -p thaw-arena -p thaw-jit -p thaw-intl
libs=; for lib in std runtime arena jit intl; do libs="$libs -Clink-arg=$work/gen/thaw-rt/libthaw_$lib.a"; done
RUSTFLAGS=$gen cargo rustc --profile thaw-rt -p thaw-js --bin thaw-js-node -- \
    -Clink-arg=-Wl,--allow-multiple-definition -Clink-arg=-Wl,--start-group $libs -Clink-arg=-Wl,--end-group
unset CARGO_TARGET_DIR
for f in tools/perf/workloads/m_*.js; do
    { echo 'const w = {}; ((exports) => {'; cat "$f"; echo '})(w);'; grep -v "require('__WORKLOAD__')" tools/perf/driver.js; } > "$work/train/$(basename "$f")"
done
cp tools/parity/corpus/*.js tools/perf/pgo/*.js "$work/train/"
for f in "$work"/train/*.js; do
    LLVM_PROFILE_FILE="$work/raw/%m-%p.profraw" timeout 120 "$work/gen/thaw-rt/thaw-js-node" "$f" >/dev/null 2>&1 || echo "training run failed: $(basename "$f")"
done
"$profdata" merge -o "$work/merged.profdata" "$work"/raw/*.profraw

rm -rf "$(dirname "$thaw")/thaw-libs" # prepared without the profile would count as current
RUSTFLAGS="-Cprofile-use=$work/merged.profdata" "$thaw" prepare
