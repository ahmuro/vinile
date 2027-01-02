# Vinile for Android

The phone's side of Vinile: it follows one computer, which copies its library and songs to it. So far
it can pair with a computer (by scanning the code in Settings → Phone there), sync, and show the
library. The player comes next.

- `rust/`: what the app calls in Rust (UniFFI), over the crates it shares with the desktop
  (`crates/library`, `crates/catalog`, `crates/sync`). Its own workspace, so the desktop's builds and packages don't
  see it.
- `app/`: the app itself, in Kotlin with Compose. `tools/`: the build scripts.

How the sync works, and what the app does for it, is in `docs/architecture.md` ("Sync with a phone").

To build it: Android SDK platform 35, build-tools 35.0.1, an NDK (r28 or newer, for 16 KB pages),
Java 17, and `rustup target add aarch64-linux-android`. Then:

    tools/build-rust.sh && . tools/env.sh && ./gradlew assembleDebug

That makes "Vinile dev", which can be installed next to the real one and keeps its songs in
`Music/Vinile-dev`. To try it without the camera or the desktop app:

    cargo run -p vinile-sync --example computer -- <folder> <folder with copies of songs>
    adb shell am start -n io.github.ahmuro.vinile.dev/app.vinile.MainActivity --es code VINILE:…
    adb logcat -s Vinile

(`--es do sync`, `again` or `unpair` press those buttons.)

In the emulator (an Intel image): `rustup target add x86_64-linux-android`, then
`tools/build-rust.sh emulator` and `./gradlew -Pemulator assembleDebug`. The app listens on the
emulator's own network, so the computer needs a way in:

    adb forward tcp:28466 tcp:28467
    adb shell toybox nc -s 127.0.0.1 -p 28467 -L toybox nc 10.0.2.16 28466

and then `127.0.0.1` as the address of the phone, after the two folders. (Without `-gpu host` the
emulator itself may crash.)

`tools/icons.py` writes `ui/Icons.kt` from the desktop's icons and Adwaita's.

Tests: `./gradlew testDebugUnitTest` for the Kotlin side, `cargo test` in `rust/` for what it calls,
against the computer's side over a real connection. Those of the shared crates also run on a phone
connected with USB debugging (from the repo's root):

    . android/tools/env.sh && cargo test --target aarch64-linux-android -p vinile-library

Not ours: the font in `app/src/main/res/font` is Adwaita Sans (SIL Open Font License), and some of
the icons in `ui/Icons.kt` are Adwaita's (LGPL 3 or CC BY-SA 3.0). Both are in
`app/src/main/assets/licenses`.
