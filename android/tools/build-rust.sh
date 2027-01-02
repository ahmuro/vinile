#!/usr/bin/env bash
# Builds the Rust side for the phone and writes its Kotlin binding, where Gradle looks for them.
# `build-rust.sh emulator`: for the emulator instead (then `./gradlew -Pemulator assembleDebug`).
set -euo pipefail
cd "$(dirname "$0")/../rust"
. ../tools/env.sh
target=aarch64-linux-android abi=arm64-v8a
[ "${1:-}" != emulator ] || target=x86_64-linux-android abi=x86_64
main=../app/src/main
# (Side by side: the tool that writes the binding is built for this computer.)
cargo build -q --release --features bindgen --bin uniffi-bindgen &
CARGO_TARGET_DIR=target/phone cargo build --release --target $target --lib
wait $!
so=target/phone/$target/release/libvinile_mobile.so
mkdir -p $main/jniLibs/$abi $main/generated
cargo run -q --release --features bindgen --bin uniffi-bindgen -- generate --language kotlin --no-format --out-dir $main/generated $so
cp $so $main/jniLibs/$abi/
