# Vinile for Android (a proof, not an app yet)

It shows that the desktop's Rust code works on a phone, plays with Media3, and receives files from
the computer. Nothing here is meant to last as it is.

- `rust/`: the binding (UniFFI) over `crates/*`, the phone's end of a copy, and the tools `bench`
  and `send`. Its own workspace, so the desktop's builds and packages don't see it.
- `app/`: the Kotlin app. `tools/`: the build scripts.
- `waketest/`: a throwaway app that notes when the phone lets it wake up by itself.

To build it: Android SDK platform 35, build-tools 35.0.1, an NDK (r28 or newer, for 16 KB pages),
Java 17, and `rustup target add aarch64-linux-android`. Then:

    tools/build-rust.sh && . tools/env.sh && ./gradlew assembleDebug

Tests of the shared crates, on a phone connected with USB debugging (from the repo's root):

    . android/tools/env.sh && cargo test --target aarch64-linux-android -p vinile-library
