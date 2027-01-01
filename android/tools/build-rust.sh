#!/usr/bin/env bash
# Builds the Rust side for the phone and writes its Kotlin binding, where Gradle looks for them.
set -euo pipefail
cd "$(dirname "$0")/../rust"
. ../tools/env.sh
main=../app/src/main
CARGO_TARGET_DIR=target/phone cargo build --release --target aarch64-linux-android --lib --bins
so=target/phone/aarch64-linux-android/release/libvinile_mobile.so
mkdir -p $main/jniLibs/arm64-v8a $main/generated
cargo run -q --release --features bindgen --bin uniffi-bindgen -- generate --language kotlin --no-format --out-dir $main/generated $so
cp $so $main/jniLibs/arm64-v8a/
