# Developing Vinile

Building, testing, and checking changes without touching your real music, history or accounts. The reasons behind the design are in [design.md](design.md); the code's layout is in [architecture.md](architecture.md).

## Toolchain and build

- Rust ≥ 1.90 (edition 2024). If the toolchain is installed without the rustup proxies on the `PATH`, put it there first:

  ```sh
  export PATH=~/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH
  ```

- System packages: see the [README](../README.md#requirements).
- Commands (add `--offline` when the dependencies are already in `~/.cargo`):

  ```sh
  cargo build --release -p vinile                          # the app
  cargo build --release -p vinile-gpu                      # the graphics-card helper (large: burn, wgpu)
  cargo build --release -p vinile-playback --examples      # null_sink and the playback tools
  cargo clippy --workspace --all-targets --release          # must stay clean
  cargo test --workspace --release
  ```

- Release builds use thin LTO. Dev builds optimise dependencies (`opt-level = 2`), so decoding and analysis aren't unbearably slow there.

## Packages

`packaging/` builds packages from GitHub: the latest commit on `main` unless told otherwise. Each file works on its own, without a clone (how to install them is in the [README](../README.md#install-a-package)).

- **`packaging/arch/PKGBUILD`:** `vinile-git` and `vinile-gpu-git`, versioned `<Cargo version>.r<commits>.g<hash>` by `pkgver()`. makepkg writes that version back into the file, so build from a copy, not in the clone.
  - Follows Arch's Rust guidelines: `cargo fetch --locked` in `prepare`, `--frozen` builds, and the workspace's tests in `check`. The helper goes in `/usr/lib/vinile/`.
  - `VINILE_GIT=file:///path/to/clone` builds that clone's current branch instead of GitHub. makepkg's output (`src/`, `pkg/`, the git mirror `vinile/`, the packages) is ignored by git, should it run in `packaging/arch/`.
- **`packaging/fedora/vinile.spec`** with **`build-rpm.sh`:** the script clones the repository (`VINILE_GIT`, default GitHub) at `VINILE_REF` (default `main`). It makes the source tarball as GitHub serves it for that commit (`vinile-<commit>/`, the spec's `Source0`) and a `cargo vendor` tarball, then runs `rpmbuild` with the spec from the same commit and `_topdir` in `./vinile-rpm/`.
  - The spec uses Fedora's macros for vendored crates (`%cargo_prep -v vendor`, `%cargo_build`, `%cargo_license`, `%cargo_vendor_manifest`).
  - The release is `0.<commits>.git<hash>`, so each newer commit is an upgrade. Arguments to the script go to `rpmbuild`, such as `--without check` to skip the tests.
  - Its `License:` lists the crates' licences. When the dependencies change, refresh it from what `%cargo_license_summary` prints in the build log.
  - **Memory:** Fedora's build settings (one codegen unit, full debug info) make each program's last compile step take 9 GB or more. So the spec runs one job per 4 GB of memory (`%constrain_build -m 4096`), and `%check` runs the tests without building the example programs (`--tests`). On 16 threads and 32 GB it takes about 22 minutes.
  - **Not on Fedora:** build in a Podman container (checked with Fedora 45). The image holds the build dependencies, and the packages land in `.dev-data/fedora/vinile-rpm/RPMS/`. The memory cap keeps a runaway build off your desktop. For commits not on GitHub yet, add `-v <clone>:/src:ro -e VINILE_GIT=/src`.
    ```sh
    podman build -t vinile-fedora-build:45 -f - packaging/fedora <<'EOF'
    FROM registry.fedoraproject.org/fedora:45
    RUN dnf -y install rpm-build cargo-rpm-macros git-core 'dnf5-command(builddep)'
    COPY vinile.spec /tmp/vinile.spec
    RUN dnf -y builddep /tmp/vinile.spec
    EOF
    mkdir -p .dev-data/fedora
    podman run --rm --memory 24g --memory-swap 28g -v "$PWD/packaging/fedora":/pkg:ro -v "$PWD/.dev-data/fedora":/work -w /work \
      vinile-fedora-build:45 /pkg/build-rpm.sh
    ```
- **`packaging/flatpak/io.github.ahmuro.Vinile.yml`:** a Flatpak on the GNOME runtime, built from GitHub's `main` (`flatpak-builder --user --install --force-clean build-dir io.github.ahmuro.Vinile.yml`; its steps were checked by hand with `flatpak build`, the file itself hasn't been through flatpak-builder yet). It needs the Rust and LLVM SDK extensions: the SDK has no libclang, which the PipeWire bindings need.
  - **In a sandbox** (Vinile checks for `/.flatpak-info`), its PipeWire connection says `media.category = Manager`: PipeWire's session manager otherwise gives a sandboxed app only read rights on the sound card, and the volume slider sets the card's volume. Closing the window while playing asks the Background portal.
  - **Different from the packages:** data lives in `~/.var/app/io.github.ahmuro.Vinile/`, so a Flatpak starts fresh (the Welcome page's restore brings a backup over). Secrets go to oo7's file keyring through the Secret portal. Global shortcuts and notifications go through the portals under the sandbox's app id. The Flatpak and an installed Vinile share the app id, so whichever starts second opens the first.
  - **Checked** (GNOME 51 runtime): the self-test, the GPU helper on the runtime's Mesa, the music folder through `--filesystem=xdg-music`, device volume, playing on in the background, and pausing on unplug.
  - **Not ready for Flathub:** the build downloads the crates (Flathub builds offline, from a `cargo-sources.json` made by flatpak-cargo-generator), it needs a release to build from and screenshots, and the reviewers would want the reasons for `xdg-music` read-write (playlists) and the `Manager` category (device volume, for bit-perfect playback).
- **Which commit a build is from** shows in Settings → General → About, in `vinile --version`, and on the first line of the log. `crates/app/build.rs` finds it, with no help from the packages: it asks git in a clone (Arch, Flatpak), and reads `crates/app/commit.txt` in an archive of a commit (Fedora, GitHub's tarballs), where git fills it in (`export-subst` in `.gitattributes`). Source with uncommitted changes says so; tests, examples and docs don't count. Without git's data only the version shows.
- **Changes not on GitHub yet:** the builds only take commits. Commit the changes (in a scratch clone, if they aren't ready: `git diff HEAD | git -C <clone> apply`, then commit there) and point the build at that clone: `VINILE_GIT` for the PKGBUILD (as a `file://` URL) and for `build-rpm.sh`, and `path:` instead of `url:` and `branch:` in the Flatpak manifest.

## Tests

- **Unit tests** in most crates. The queue (`vinile-playback`), playlists, radio, the cover view's layout and textures, and the library's models are pure logic and covered directly.
- **Library integration tests** (`crates/library/tests/library.rs`) run against `sample-tracks/`: 26 real files covering the tag cases listed in [design.md](design.md#testing-approach).
  - The folder is copyrighted material and stays out of git; tests that need it are skipped without it.
  - Tests of what happens when something can't be written make their own small WAV files, so they always run.
  - Tests copy what they change into temporary folders.
  - One test hashes every sample file before and after a full scan.
- **Replacement tests** make FLAC versions of sample MP3s with `ffmpeg`, and are skipped when it isn't installed.
- **Sync tests** (`crates/sync/tests/`): a computer and a phone in temporary folders, joined by a connection that can break.
  - `rules.rs` has each rule by itself. `breaks.rs` cuts a sync at every message and crashes either side at every step, for each kind of change.
  - `random.rs` plays out random lives: edits on both sides and by other programs, cuts, crashes, clocks apart, restored backups. It runs 120 of them; `VINILE_SYNC_RUNS=5000` runs more (45 s on 16 cores), `VINILE_SYNC_FROM` others, and `VINILE_SYNC_SEED` one that failed.
  - `network.rs` pairs and syncs over real connections on this computer, with someone in between who cuts, stalls, slows down and changes what passes, and with strangers at the door. One test needs mDNS on the loopback interface, so it only runs when asked: `cargo test -p vinile-sync --test network -- --ignored`.
  - After every sync they check that no file in the computer's music folder changed except playlists.
  - To try Settings → Phone by hand, `cargo run -p vinile-sync --example phone -- <folder>` is a pretend phone on this computer: `pair VINILE:…` takes what `zbarimg` reads from a screenshot of the code, and `sync`, `play`, `like` and `list` do what its user would. Use a scratch profile (`--data-dir`) on a copy of some music: what it does is written in that library.
  - The other way round, `cargo run -p vinile-sync --example computer -- <folder> <folder with copies of songs>` is a pretend computer, to try the Android app with (`android/README.md`).
  - The long ones start one process per core: as threads of one process they spend most of their time waiting for each other.
- **Real playlists:** `cargo test -p vinile-playlists -- --ignored` round-trips the `.m3u8` files of your music folder (read-only: `VINILE_MUSIC_DIR`, or the desktop's Music folder from `xdg-user-dir`) and checks that they come out byte for byte.

## Testing safely

The app reads real things: the music folder, the keyring, the sound server. Follow these rules for every test run:

1. **Never use the real profile.** Pass `--data-dir <dir>`, which keeps settings, database and cache under `<dir>/config`, `<dir>/data` and `<dir>/cache`. A start without it also renames the old `sonance` folders and moves the keyring entries saved under the old name (once, on the first start after the rename).
2. **Never play to the speakers.**
   - Start the silent sink: `target/release/examples/null_sink &`. It creates `vinile-check-sink` and disappears when the process ends.
   - Pass `--output-target vinile-check-sink`.
   - Stop it with `pkill -x null_sink`. Never use `pkill -f`, which matches the shell running it.
3. **The self-test writes playlists and audio files**, so it runs only with an explicit `--music` folder that isn't your library (Vinile refuses otherwise). Make it a scratch copy of `sample-tracks/`. Use a new `--data-dir` each time as well: the history a run leaves behind makes the replacement and duplicate checks of the next one fail.
4. **Profiles that read your real music folder** must have, in `config/settings.json`:
   - `"auto_repair_playlists": false` (rename repair would rewrite real playlists);
   - `"scrobble": false` and `"now_playing": false`;
   - no `liked_playlist`.
5. **The keyring is shared.** Secrets are stored per app ID, not per data folder, so a test profile sees your real keys and sign-ins. In a test window, never press Disconnect or Remove key, and never paste a working key.
   - **Check runs are offline** (`--selftest`, `--playcheck`, `--mixcheck`), whatever the profile says. They hold online pictures, online lyrics, scrobbling and Now playing off for the run (`Settings::hold_offline`), and the HTTP client refuses every request (`http::go_offline`). The settings file and backups keep the profile's own values. Both checks report it ("offline: …").
   - **Other test runs are not:** a screenshot or a test window with these settings on sends with your accounts. The settings file is `<dir>/config/settings.json`; a `settings.json` placed anywhere else is ignored, and the defaults have them on.
6. **Don't restore settings from a real backup into a test profile.** Restoring rows is fine; restoring settings could turn on scrobbling.
7. **Reading the real database:** copy it with SQLite's backup API from a read-only URI (`file:…/library.db?mode=ro`) into a temporary folder. Work on the copy, then delete it.
8. **Device volume:** only touch it with nothing playing, and put back the exact value it had.

Only the Vinile you listen with (no `--data-dir`, no `--output-target`, no developer option) is single instance and offers itself to the desktop. Every other run is a separate program beside it (GApplication's `NON_UNIQUE`) that leaves your desktop alone: no MPRIS (so it never takes the media keys), no notifications, no shortcuts in any app, no tray icon (unless `--tray` asks for it). To check single instance, use `--unique-as <id>` with an id of its own.

Shortcuts in any app and notifications need the launcher entry (`io.github.ahmuro.Vinile.desktop`) installed: the portal refuses an app id it can't find ("App info not found", then "An app id is required"), and GNOME Shell drops notifications from apps it doesn't know. So they only work in an installed Vinile.

To try them from a build without a package, install the launcher for your user only, pointing at the build:

```sh
sed -e "s|^Exec=vinile$|Exec=$PWD/target/release/vinile|" crates/app/data/io.github.ahmuro.Vinile.desktop > ~/.local/share/applications/io.github.ahmuro.Vinile.desktop
cp crates/app/data/icons/hicolor/scalable/apps/io.github.ahmuro.Vinile.svg ~/.local/share/icons/hicolor/scalable/apps/
cp crates/app/data/icons/hicolor/symbolic/apps/io.github.ahmuro.Vinile-symbolic.svg ~/.local/share/icons/hicolor/symbolic/apps/
```

Remove those three files once Vinile is installed as a package.

## Developer options

All options except `--music` and `--version` are for development. Options that need the library wait for the start-up scan.

| Option | What it does |
|---|---|
| `--music <dir>` | This music folder instead of the settings' one or `XDG_MUSIC_DIR` |
| `--version`, `-V` | Print the version and the commit it was built from, and quit (nothing is opened or written) |
| `--data-dir <dir>` | Settings, database and cache under `<dir>` |
| `--output-target <node>` | Play into this PipeWire node (the silent sink) |
| `--page <spec>` | Open a page: `home`, `search`, `recents`, `tracks`, `albums`, `artists`, `genres`, `explore`, `mix:<id>`, `album:<id or title>`, `artist:…`, `genre:…`, `playlist:…`, `settings[:playback\|library\|analysis\|online\|backup]`, `insights[:listening\|quality\|tidy\|replaced]` |
| `--search <query>` | Open Search with this query |
| `--panel <info\|queue\|lyrics\|info+lyrics>` | Open a right panel |
| `--scroll <px>` | Scroll the page this far |
| `--size <W>x<H>` | Window size, e.g. `1440x900` |
| `--screenshot <png>` | Save a screenshot after `--screenshot-delay` ms (default 1200), then quit |
| `--frames <N>` | Also save the next N painted frames (`<png>-fK.png`), to catch blinks and jumps |
| `--reload-after <ms>` | Rebuild the library snapshot this long after the page opened (what an edit does) |
| `--click <label or tooltip>` | Press that button, or flip the switch with that title, 800 ms after the page opens; `--click-twice` presses it again 800 ms later |
| `--dialog <kind>` | `new-playlist`, `delete-playlist`, `already-there` (adding tracks the first playlist has), `menu`, `menu-sub` (the track menu, with its Add to playlist submenu), `popover`, `popover-sub` (the menu a `--click` opened), `card` (a card of the last 30 days) |
| `--autoplay` | Play the first playlist (or all tracks) |
| `--radio <spec>` | Start a radio once analysis is loaded: `track:<title>`, `album:…`, `artist:…`, `genre:…`, `playlist:…`, `mood:<id>` |
| `--cover <album> [--cover-back]` | Play an album and open the cover view, optionally turned over |
| `--selftest` | The self-test (scratch `--music` folder only) |
| `--playcheck` | The play check, on any data folder |
| `--mixcheck` | The mix check, on any data folder |
| `--unique-as <id>` | Run as a single instance under this app id: a second start with the same id only brings the first one's window back |
| `--keywalk <n>` | Press Tab (Shift+Tab with `--keywalk-back`) `n` times (one press every 40 ms, a second after the page opened) and print where the focus is after each: widget, style classes, tooltip, text, place, and the page's scroll position. `--keywalk-key` presses other keys instead, or a sequence: `--keywalk-key "Tab*24,Down*30,Up*40"`. Keys go through the page list's handler and then the focused widget's key bindings, as a real press does (a list's arrows, Home, Page Up). With `--screenshot` (delay about `n × 40 + 1600` ms: a focus ring turned on from code, as here, goes away after a few seconds), a picture of the focus ring on the last stop |
| `--close-after <ms>` | Close the window this long after the page opened (what the close button does; with Keep playing on, the window goes and the music plays on) |
| `--tray` | Show the tray icon in this run too (with Keep playing and the tray icon on in its settings) |
| `--welcome` | Show the first-run setup as on a fresh profile (with `--data-dir` only). With `--screenshot`, a fresh profile gives a picture of step 1 |
| `--welcome-step <2\|3>` | …and go straight on from step 1 (with the folder found) to this step |
| `--welcome-backup <zip>` | …with this backup chosen in step 2 (`--click Restore` restores it). Use a backup of a scratch profile on a copy of `sample-tracks`: a restore can write playlists into the music folder |

Example screenshot:

```sh
target/release/vinile --data-dir <profile> --output-target vinile-check-sink \
  --page insights:quality --size 1440x900 --screenshot /tmp/shot.png --screenshot-delay 2500
```

## Check runs

Each check run prints `ok` or `FAIL` per check, ends with `PASSED` or `FAILED`, and quits.

- **Self-test** (`--selftest`) drives the same `App` methods the menus and drag-and-drop use, then checks the `.m3u8` files on disk after each step. It covers:
  - Playlist edits: create, insert, append, move, remove, rename, delete, Undo, and the question about tracks that are there already (each of its buttons).
  - Sidebar order, the Liked playlist (including outside edits), every kind of page, Explore and mix pages, Save as playlist, Continue playing.
  - Replaced files through the folder watcher (ffmpeg makes the new files), Insights' answers keeping their scroll position.
  - Radio and similarity, when the profile has analysis results.
  - The app icon and the app's own icons, built into the program.
  - Settings → Phone with a pretend phone inside the program: pairing with the code, a sync over a slow connection that is stopped and goes on, changes coming back, less music chosen, many songs gone, a phone that isn't found, unpairing. `SELFTEST_ONLY=phone` runs only these.
  - A card to share is refused in the music folder.
  - The first-run setup: it covers the app and its player bar, Continue leads to its choices, skipping it shows the app for good.

  To set it up (the settings file must be in `config/`, or it's ignored):

  ```sh
  S=$(mktemp -d)
  cp -r sample-tracks "$S/music"
  mkdir -p "$S/data/config"
  echo '{"online_images":false,"online_lyrics":false,"scrobble":false,"now_playing":false,"analysis":false,"auto_backup":false}' \
    > "$S/data/config/settings.json"
  target/release/vinile --music "$S/music" --data-dir "$S/data" --output-target vinile-check-sink --selftest
  ```

- **Play check** (`--playcheck`; some checks depend on what the profile holds) plays through the real engine into the chosen output and writes nothing to the music folder. It covers:
  - The queue: the played list, jumps, Next in queue, the start race.
  - Autoplay, the bar's title and where it leads, the sidebar's clicks and double-clicks on every playlist.
  - The bit-perfect words, the cover view (including GSK redraw comparisons), the order chip.
  - Insights (mixed albums, scroll kept on rebuilds), Settings' sticky bar.
  - Insights' Listening tab: every range, playing the top songs, and Home's line in December and January (the rest of the year that one is skipped).
  - The cards to share: each kind and shape, also with long names and with a single entry, is saved whole, and its text is readable (contrast of at least 4.5) and doesn't overlap. Copy isn't pressed: it would change your clipboard.
  - The top edge drags the window on every page, however far it is scrolled; Recents' filters in its bar.
  - Play buttons that turn into Pause: search's top result, cards, track rows.
  - The accent colour: from the artwork, picked by hand, and back, at once on the open page.
  - Backups: saved, read back, every track matched, restored onto itself adding nothing, the weekly rotation.
  - The suspend inhibitor (held while playing, let go when paused), and closing the window with Keep playing on (the music plays on until the window is brought back).

  `PLAYCHECK_SHOTS=<dir>` also saves screenshots of the main moments.
- **Mix check** (`--mixcheck`) checks every generated playlist's rules: discovery is unplayed, flow beats a shuffle, and the same mix comes back when read back or made again. Right after a play check on the same profile, "same day, same seed" can fail once, because the new plays change the inputs; run it again.

- **Performance** (by hand; the numbers are in [design.md](design.md#interface)). A synthetic library of 20,000 tracks with five years of plays:

  ```sh
  python3 -I tools/big_library.py music .dev-data/big-music          # about 2.5 min, 2.8 GB
  mkdir -p .dev-data/perf/config
  echo '{"auto_repair_playlists":false,"online_images":false,"online_lyrics":false,"scrobble":false,"now_playing":false,"analysis":false,"auto_backup":false}' \
    > .dev-data/perf/config/settings.json
  RUST_LOG=info,vinile=debug,vinile_library=debug target/release/vinile --music .dev-data/big-music \
    --data-dir .dev-data/perf --output-target vinile-check-sink --screenshot /tmp/p.png --screenshot-delay 1000   # the first scan
  python3 -I tools/big_library.py history .dev-data/perf             # 140,000 plays, 800 likes (Vinile closed)
  ```

  Then start it again with the same options (add `--page <name>`, `--reload-after <ms>`) and read the debug log:
  - `first frame N ms after the start`, `library snapshot read/reloaded in`, `N mixes ready in`, `page X: built in`.
  - `scan took`, `N files read in … written in` (a scan), `insights computed in` (on a worker, or not: a rebuild computes it in place).

  Memory: watch `VmRSS` and `VmHWM` in `/proc/<pid>/status`; `/proc/<pid>/smaps` splits it by mapping (heap, thread arenas, libraries).

- **The tray icon** (by hand: it needs a desktop). `tools/tray_check.py` pretends to be a desktop's tray on a private bus and a hidden display (mutter), so nothing shows on yours. It reads the icon and its menu, uses every item, closes the window while paused, takes the tray away and brings it back. About 20 seconds:

  ```sh
  dbus-run-session -- mutter --headless --virtual-monitor 1280x960 --wayland --no-x11 --wayland-display tray-check -- \
    python3 -I tools/tray_check.py target/release/vinile <profile>     # a scratch copy, with Keep playing on
  ```

- **Accessibility** (by hand). Two checks, on any page (`--page`, `--panel`, `--search`):
  - **The keyboard:** `--keywalk 300` lists every Tab stop in order. Look for stops with nothing to show (no text, no tooltip), for a page whose rows end early (the walk jumps to the player bar before the page's end), and for a stop repeated (Tab stuck).
  - **A screen reader's view:** start a check run in the background, then `python3 -I tools/a11y_audit.py <pid>` reads it through AT-SPI, as Orca does, and lists controls without a name and focusable things with nothing to read (`--all` prints the whole tree with names and descriptions). Every page and panel should have 0 findings.

  ```sh
  (setsid target/release/vinile --data-dir <profile> --output-target vinile-check-sink --page albums &)
  python3 -I tools/a11y_audit.py "$(pgrep -n -x vinile)"
  ```

The tests and checks are kept green: run them all before a change is committed.

## Environment variables

| Variable | Effect |
|---|---|
| `RUST_LOG` | Log filter (default `info,symphonia=error,lofty=error`) |
| `PLAYCHECK_SHOTS=<dir>` | Screenshots during `--playcheck` (and some self-test steps) |
| `SELFTEST_ONLY=phone` | `--selftest` runs only its checks of Settings → Phone |
| `SELFTEST_ONLY=phone-network` | …pairs with the pretend phone of `vinile-sync`'s examples instead, found on your network. It prints the code to give it (`phone: pair …`), then `phone: now you`: do something there, and `sync` |
| `VINILE_DUMP=1` | With `--screenshot`: print widgets with a large minimum width (for layouts that won't shrink) |
| `VINILE_GPU_HELPER=<path>` | Use this `vinile-gpu` binary |
| `VINILE_GPU_TEST=crash:N\|hang:N\|wrong\|wrong-maest` | Fault injection in the helper, to test the fallback to the processor |
| `VINILE_MUSIC_DIR` | The folder for the ignored real-playlist round-trip test (default: the desktop's Music folder) |

To simulate a machine without Vulkan, point `VINILE_GPU_HELPER` at a wrapper script that sets `VK_ICD_FILENAMES=/nonexistent.json`.

## Examples and tools

Run with `cargo run --release -p <crate> --example <name> -- <args>`.

| Crate | Example | Use |
|---|---|---|
| `vinile-playback` | `null_sink` | The private silent sink for tests |
| | `player_check` | The engine headless, printing every player event. With `--external-sink NAME` it plays into a sink run by `null_sink NAME`; stop that process to unplug it (with the script step `pauseonloss on`, playback should pause at once). Add `--gain-db -150` so nothing is audible if the stream lands on the speakers |
| | `decode_check` | Decode files end to end: format, trimming, length, FLAC MD5 |
| | `dump_pcm`, `pw_play` | Write the decoder's output to a file; the M0 rate-switching spike |
| `vinile-library` | `scan` | Scan a folder into a throwaway app folder and summarise |
| | `insights` | Insights for a database (opened read-only) |
| | `replacements` | What Replaced files would suggest (migrates the database: use a copy) |
| | `probe_art`, `probe_lyrics` | Diagnose cover and MP4 lyrics extraction |
| `vinile-analysis` | `parity`, `analyze` | Compare the Rust pipeline with Essentia reference data |
| | `profile` | Where analysis time goes, stage by stage |
| | `embeddings`, `maest`, `maest_check` | The M5 model comparisons; MAEST on the card vs the processor |
| `vinile-radio` | `neighbours` | Each track's nearest neighbours |
| `vinile-online` | `online_check` | Live checks of the online sources |

`tools/` has four dev-only Python scripts:
- `effnet_reference.py` makes the Essentia reference data for `parity`. It needs a virtualenv with Essentia; run it with `python -I`.
- `gen_icons.py` generates the 16 px symbolic icons in `crates/app/data/icons`.
- `big_library.py` makes a large synthetic library (tagged MP3, FLAC and M4A files with covers, made by ffmpeg) and adds plays and likes to a test profile: see Performance under Check runs.
- `a11y_audit.py` reads a running Vinile through AT-SPI and lists what a screen reader can't name: see Accessibility under Check runs.

Local reference data (models, test profiles, screenshots) lives in `.dev-data/`, which is gitignored.

## Conventions

- **Music files are read-only.** Open audio only for reading. The only files ever written in the music folder are `.m3u8` playlists: atomically, after re-reading the file, keeping every line the edit doesn't touch.
- **Each source file starts with a `//!` comment** saying what it is for. Keep it true when the file changes.
- **New pages and features** come with checks in the self-test or play check, and test them on every case: "one of the playlists" means every playlist.
- **Design changes** go into [design.md](design.md) with their reasons and measurements, so the why stays next to the what.

## GTK notes

Lessons from building the UI (GTK 4.24, libadwaita 1.10):

- **`register()` emits `startup`.** In the first instance, `Application::register` runs the `startup` handlers there and then, so connect them first. Registering early (to see whether another Vinile is running) lost the style sheet and the dark scheme once. Check runs are `NON_UNIQUE` and never register early, so they can't catch it: look at a screenshot taken with `--unique-as`.
- **ListView rows.** GTK keeps a few hundred rows alive around what's visible, so anything heavy in a row (a cover) must load lazily, near the screen and at its real scale.
- **Updating rows.** A row that GTK is told has changed isn't rebound, so update rows in place.
- **Don't rebuild under the pointer.** If you rebuild widgets under the pointer (in a click handler, say), the next press goes to the removed widget until GTK picks again on the next frame. Update in place instead (see `sidebar::route_changed`).
- **Scroll positions.** Setting a scrolled window's value inside its `changed` signal leaves the view drawn at the old offset; set it in an idle callback.
- **CSS class names are global.** Check `style.css` before reusing one.
- **Popover menus.** A popover's style node is a child of its button, so button rules must use `>` for their own images.
- **Hover in screenshots.** `set_state_flags(gtk::StateFlags::PRELIGHT)` makes `:hover` styles apply (there's no synthetic pointer on Wayland).
- **Focus and Tab** (`a11y.rs` has the rules):
  - A `gtk::Box` never takes the focus itself, even when focusable: it only passes it to its children. A clickable container that should be one Tab stop is an overlay or a grid, built with its accessible role (the role can't change once a screen reader has seen the widget).
  - Tab goes into a widget when it `can_focus`, whatever `focusable` says. A label with links takes the key even when it can't be focused, and the focus stays where it was. Inside a row or card that is one stop, set `can_focus(false)` on its buttons and labels.
  - A list moves the focus item by item, and stops at an item it can't get into: an item with nothing focusable has to be focusable itself (a section title). It also skips items that aren't drawn yet (rows of cards below the view): `PageList::tab` focuses those itself.
  - Name a list row through its `gtk::ListItem` (`set_accessible_label`). Naming the row's widget directly upsets the list: warnings, then a crash.
  - Styles with `all: unset` drop Adwaita's focus ring. The app's ring is `*:focus:focus-visible` at the end of `style.css`: GTK also marks every container of the focus `:focus-visible`, so the rule needs `:focus`.
  - GTK draws the focus ring only in the active window, and one turned on from code (`set_focus_visible`, as `--keywalk` does) goes away after a few seconds.
- **Outset shadows** are not drawn inside their outline, so a transformed card must cover it.
- **Under a 3D transform, only plain `append_texture` nodes draw reliably.**
  - Clips, gradients, text, borders and filtered textures go through an offscreen that partial redraws and window-edge clips cut short.
  - Draw 3D content as textures sized about 1:1 with the screen.
  - `render_texture` returns a dmabuf texture; copy it into a `MemoryTexture` before drawing it under 3D.
  - `WidgetPaintable` replays the widget's last frame. To capture a widget that isn't drawn, use `parent.snapshot_child`.

## PipeWire and D-Bus notes

- **A card's ports change without telling subscribers.** Cards (devices) live in the session manager, and subscribing to their `Route`/`EnumRoute` params only gives their first state. Watch the device's `info` instead: when a param's flags change, enumerate it again (GNOME's volume service does the same). Nodes' params do arrive by subscription.
- **Re-read results don't count from 0.** The active ports come back with their own indexes, so tell one read from the next by its `seq`.
- **An `a{sv}` in a glib-rs tuple.** A `Variant` inside a Rust tuple is boxed as `v`, so `(id, dict.end()).to_variant()` is `(sv)` and a portal refuses it. Build arguments with `Variant::tuple_from_iter`, and test their types against the signatures from `gdbus introspect`.
