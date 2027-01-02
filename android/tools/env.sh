# Source this to build Rust for the phone: `. android/tools/env.sh`, then
# `cargo test --target aarch64-linux-android -p vinile-radio` (tests run on the phone through adb).
# ANDROID_API is the oldest Android the code will run on (29 = Android 10).
: "${ANDROID_API:=29}"
: "${ANDROID_HOME:=$HOME/Android/Sdk}"
: "${ANDROID_NDK_HOME:=$(ls -d "$ANDROID_HOME"/ndk/*/ 2>/dev/null | sort -V | tail -1)}"
ANDROID_NDK_HOME=${ANDROID_NDK_HOME%/}
_bin=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin
_tools=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
export ANDROID_HOME ANDROID_NDK_HOME ANDROID_API
export CC_aarch64_linux_android=$_bin/aarch64-linux-android$ANDROID_API-clang
export CXX_aarch64_linux_android=$_bin/aarch64-linux-android$ANDROID_API-clang++
export AR_aarch64_linux_android=$_bin/llvm-ar
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$CC_aarch64_linux_android
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUNNER=$_tools/adb-run.sh
# The same for the emulator.
export CC_x86_64_linux_android=$_bin/x86_64-linux-android$ANDROID_API-clang
export CXX_x86_64_linux_android=$_bin/x86_64-linux-android$ANDROID_API-clang++
export AR_x86_64_linux_android=$_bin/llvm-ar
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER=$CC_x86_64_linux_android
