#!/usr/bin/env bash
# Cargo's runner for the phone: copies a test program there, runs it, and removes it.
# Extra files can be sent with ADB_PUSH="a b"; they land next to the program.
set -euo pipefail
prog=$1; shift
dir=/data/local/tmp/vinile-$$
trap 'adb shell rm -rf "$dir" </dev/null >/dev/null 2>&1' EXIT
adb shell mkdir -p "$dir/tmp" </dev/null
adb push "$prog" ${ADB_PUSH:-} "$dir/" </dev/null >/dev/null
args=$(printf ' %q' "$@")
adb shell "cd $dir && TMPDIR=$dir/tmp RUST_BACKTRACE=1 ./$(basename "$prog")$args" </dev/null
