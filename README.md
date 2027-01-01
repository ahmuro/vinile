# Vinile

A local music player for Linux, written in Rust with GTK 4 and libadwaita. It plays your music folder bit-perfectly through PipeWire and learns how your music sounds to make radios and mixes. Everything it knows about your listening lives in its own data folder: **it never changes your music files.**

> **Status:** in development, and in daily use. There is no release yet: build it from a clone, as a package (Arch/CachyOS, Fedora) or from the build folder (below).

## Features

**Library**
- Reads your music folder (`XDG_MUSIC_DIR` by default) and follows changes live: new, renamed, re-tagged and deleted files show up within a second or two.
- Tags read with lofty (ID3v2, MP4, Vorbis comments). Multiple artists are split on `;` and the `ARTISTS` tag, never on `&`. Decades use the original release year.
- A track keeps its plays, likes and playlist places when its file is renamed, re-tagged, or **replaced by a new version** (an old MP3 swapped for a FLAC). Sure matches are done for you with an Undo; weaker ones are only suggested.
- `.m3u8` playlists in the music folder stay the source of truth. Edits in Vinile are written back atomically, keeping every line Vinile doesn't touch byte for byte, and edits made elsewhere show up live.

**Playback**
- **Bit-perfect:** each file is played at its own sample rate and bit depth, with no resampling, mixing or software volume. An indicator in the player bar says when the path is bit-perfect, and names the cause when it isn't.
- Gapless playback, sample-exact (LAME/Xing headers for MP3; `iTunSMPB` or the MP4 edit list for AAC).
- The volume slider controls the device's own volume, so the stream stays untouched. ReplayGain (track or album) is available and off by default.
- One queue in a fixed order with a moving position: you can go back to what played, add tracks next or at the end, and drag them into place. **Autoplay** carries on with a radio when the queue runs out.
- "Continue playing" resumes albums, playlists and mixes where you left them.

**Discovery** (needs audio analysis, which is opt-in)
- Audio analysis with Essentia's models (Discogs-EffNet styles and moods, MAEST for similarity) and bliss (tempo, loudness, timbre), on the processor at idle priority or on the graphics card.
- **Radio** from a track, album, artist, genre, playlist or mood. It steers away from skips and toward likes, and avoids repeats.
- "Similar in your library" for any track, and similar artists.
- **Home and Explore:** Discovery, daily mixes, forgotten favourites, mood, genre and decade mixes, most played and recently added. Each mix has its tracks ordered so that each one leads into the next. Any mix can be saved as a playlist.

**Online** (each part can be turned off)
- Artist pictures (MusicBrainz → Deezer, Wikidata/Commons; wide backgrounds from fanart.tv with a key).
- Lyrics: embedded first (timed LRC detected in any lyrics tag), then LRCLIB. Synced lyrics highlight and follow the music.
- Scrobbling to Last.fm, Libre.fm and ListenBrainz, with an offline queue, plus a one-time import of your Last.fm or Libre.fm play history.

**Also**
- **Insights:** your collection at a glance, what you listened to (with cards to share), audio quality (including albums of mixed quality), things worth tidying up, and replaced files.
- **Backups:** one zip with your plays, likes, settings and (optionally) analysis results. You see a preview of what matches before restoring, and a backup is made every week automatically.
- **Tray icon,** on desktops that have a tray: what plays, skip, and a way back to the window while the music plays on without it.
- **Your colours:** the accent from the artwork, your desktop or your own choice; near-black, black or dark grey.
- **Cover view:** the playing album's cover as a card in perspective that tilts toward the pointer and flips over to a generated sleeve back listing the tracks.

## Your music files stay untouched

Audio files are only ever opened for reading. The only files Vinile creates, changes, renames or deletes in the music folder are `.m3u8`/`.m3u` playlists. Deleting a playlist moves it to the trash. Plays, likes, lyrics, pictures and analysis results live in Vinile's own folders (below), and a test checks that a full scan leaves every sample file byte-identical.

## Requirements

- Linux with **PipeWire**, on GNOME or KDE (Wayland or X11).
- **GTK ≥ 4.20** and **libadwaita ≥ 1.8**.
- **Rust ≥ 1.90** (edition 2024).
- To build: the GTK 4, libadwaita and PipeWire development files, `clang` (the PipeWire bindings are generated with bindgen) and `pkg-config`. SQLite is built in, and so are the icons (with `glib-compile-resources`, which comes with GLib's development files).
  - Fedora: `sudo dnf install gtk4-devel libadwaita-devel pipewire-devel clang pkgconf-pkg-config`
  - Arch / CachyOS: `sudo pacman -S --needed gtk4 libadwaita pipewire clang pkgconf`
  - The Fedora package's build dependencies were checked in a clean Fedora 45 container; these lists for building by hand haven't been tried on a clean machine yet.
- Optional: a Vulkan driver, for analysis on the graphics card.

## Build and run

```sh
git clone https://github.com/ahmuro/vinile.git && cd vinile
cargo build --release -p vinile        # the app
cargo build --release -p vinile-gpu    # optional: the graphics-card helper for analysis
target/release/vinile                  # plays XDG_MUSIC_DIR
target/release/vinile --music ~/Music  # or another folder, for this run
```

The music folder can also be changed in Settings → Library (it applies after a restart). The icons and style are built into the program, so it runs from anywhere.

`vinile-gpu` is optional. Vinile looks for it next to its own binary, then in `../libexec/vinile/` (Fedora) and `../lib/vinile/` (Arch). Without it, or without a usable Vulkan card, analysis runs on the processor.

## Install a package

Both build the latest commit on GitHub, with no clone needed: download a file or two into an empty folder and build there. Each makes two packages: `vinile`, and `vinile-gpu` for analysis on the graphics card (optional, about 120 MB installed). To update, build again.

- **Arch / CachyOS** (needs `base-devel`):
  ```sh
  curl -LO https://raw.githubusercontent.com/ahmuro/vinile/main/packaging/arch/PKGBUILD
  makepkg -si
  ```
  It makes `vinile-git` and `vinile-gpu-git`, with the helper in `/usr/lib/vinile/`. `-si` installs both; or leave out `-si` and install `vinile-git` alone with `pacman -U`.
- **Fedora 43 or later:**
  ```sh
  sudo dnf install rpm-build cargo-rpm-macros git-core
  curl -LO https://raw.githubusercontent.com/ahmuro/vinile/main/packaging/fedora/vinile.spec
  curl -LO https://raw.githubusercontent.com/ahmuro/vinile/main/packaging/fedora/build-rpm.sh
  sudo dnf builddep vinile.spec
  bash build-rpm.sh
  sudo dnf install vinile-rpm/RPMS/x86_64/vinile-[0-9]*.rpm vinile-rpm/RPMS/x86_64/vinile-gpu-[0-9]*.rpm
  ```
  The Rust dependencies are downloaded first, so the build itself is offline. It takes about 20 minutes on a fast machine. The helper goes in `/usr/libexec/vinile/`; leave out the `vinile-gpu` file to go without it.

A package installs `/usr/bin/vinile`, the launcher entry, the AppStream metadata and the app icons. Your settings and data stay in the folders below, as when running from the build folder.

## Where things are stored

| Folder | Contents |
|---|---|
| `~/.config/vinile/` | `settings.json`. Keys and sign-ins go to the system keyring; only without a keyring do they go to `secrets.json` (readable only by you). |
| `~/.local/share/vinile/` | `library.db` (the library index, plays, likes and everything else you did), `playback.json` (the saved queue), `models/` (analysis models), `backups/`, `playlist-covers/` |
| `~/.cache/vinile/` | Cover and picture renders, fanart.tv backgrounds, the graphics card's tuned kernels. Safe to delete at any time. |
| Your music folder | Only `.m3u8` playlists are ever written there. |

## Documentation

- [User guide](docs/user-guide.md): how to use Vinile, page by page, with every setting.
- [Architecture](docs/architecture.md): how the crates fit together, the database, playback, analysis and the UI.
- [Development](docs/development.md): building, testing, the check runs and developer options, and how to test safely.
- [Design](docs/design.md): why Vinile works the way it does, the measurements and comparisons behind its choices, and what was left out.

## Credits and licences

- Vinile's code: GPL-3.0-or-later. The full text is in `LICENSE`.
- Analysis models: [Essentia models](https://essentia.upf.edu/models.html) by the Music Technology Group (Universitat Pompeu Fabra), under **CC BY-NC-SA 4.0**. They are downloaded when you turn analysis on and are never shipped with the app.
- Online data: MusicBrainz, Deezer, Wikidata/Wikimedia Commons, fanart.tv, LRCLIB, Last.fm, Libre.fm and ListenBrainz.
- Built on gtk4-rs and libadwaita-rs, Symphonia, pipewire-rs, lofty, rusqlite, tract, burn, bliss-rs, notify and others (see the `Cargo.toml` files).
- Ideas from [Pawse](https://github.com/popovpsk/pawse) (native sample rates, the EffNet front end) and [Bocan](https://github.com/bocan/bocan-music) (Insights, the live library).
