# Vinile's design

Why Vinile works the way it does: the principles, the choices and what settled them (often a measurement), what was tried and left out, and the lessons that shaped the code. How the code is organised is in [architecture.md](architecture.md), how to build and test it in [development.md](development.md), and how to use the app in the [user guide](user-guide.md).

## Principles

- **The music folder is read-only**, except for `.m3u8` playlists. A collection curated for years, and tagged with other tools, shouldn't be at the mercy of a player. Audio files are only ever opened for reading, and every write in the code base is a playlist, an app-data file or a backup. Tests hash every sample file before and after a full scan and after analysis.
- **Playlists are files, and the files are the source of truth.** Other players and sync tools see the same lists; Vinile's database only mirrors them.
- **Bit-perfect by default, and honest when it isn't.** Each file plays at its own rate and format, the volume goes to the device, and an indicator names whatever breaks the chain.
- **Listening history is worth protecting.** Every playback is stored as an event. A track keeps its history through renames, re-tags and replacement by a new version, and a backup restores it on another computer.
- **Local first.** Every online feature can be turned off, none needs an account, and requests carry nothing personal.
- **Analysis is optional.** It is off by default, and its models are downloaded when it's turned on, never shipped (their licence is non-commercial).

## The library it was designed around

The first decisions came from a real library of 2,821 tracks (about 3,150 by mid-December 2026):

- **One flat folder**, with no subfolders, so tags are the only source of albums. One inotify watch covers it, and a sync tool writes into it.
- **1,664 MP3, 986 M4A (all AAC-LC) and 171 FLAC files**, the FLACs at 16 or 24 bits and 44.1, 48 or 96 kHz. A pure-Rust decoder handles all of it, and the output has to switch between those rates to stay bit-perfect.
- **About 1,860 albums, four in five of them with a single track.** It's a song collection more than an album collection: Tracks, Artists and Home carry the weight, and an album page has to look right with one row (it adds "More by …" underneath).
- **Picard-style tags:** ID3v2.4, MP4 atoms and Vorbis comments; several artists written `A; B`, sometimes with an `ARTISTS` tag; compilations as "Various Artists" with `COMPILATION=1`; `ORIGINALDATE` next to `DATE` for reissues; MusicBrainz IDs on about 70% of tracks. So artists split on `;` and `ARTISTS` but never on `&` ("Holly Golightly & The Brokeoffs" is one artist), decades use the original year, and MusicBrainz IDs give exact artist-picture lookups.
- **26 hand-picked genres**, each with its own symbolic icon (and a fallback for genres added later).
- **Lyrics embedded in about 300 files, 117 of them timed LRC inside the ordinary lyrics tag** (`©lyr`, for example). LRC timestamps are detected in any lyrics field, not only in dedicated synced-lyrics frames.
- **Extended M3U playlists** with `#PLAYLIST`, `#EXTART`, `#EXTALB`, `#EXTINF` and relative file names. Entries Vinile adds follow that style, so existing files round-trip unchanged.

## Technology

| Concern | Choice | Why |
|---|---|---|
| Language | Rust (stable, edition 2024), a Cargo workspace | Mature audio, ML and GTK crates. |
| UI | GTK 4 + libadwaita (gtk4-rs), widgets built in code, a custom style sheet | Native on GNOME and KDE: Wayland, fractional scaling, input methods, accessibility, portals, a GPU renderer, and virtualised lists. libadwaita supplies the plumbing, never the look (see [Interface](#interface)). |
| Decoding | Symphonia | Pure Rust, and it decodes the whole target library. Integer PCM for lossless files, the decoder's float for lossy ones. The same decoder feeds the analysis. |
| Output | A native PipeWire stream (pipewire-rs) at the file's rate and format | Full control over rate requests, volume and format, which a trustworthy bit-perfect indicator needs. |
| Tags | lofty, read-only, plus a lenient MP4 reader | ID3v2, MP4, Vorbis and APE, with pictures and lyrics. |
| Database | SQLite (rusqlite, bundled, WAL), versioned migrations | One file. Thousands of tracks and their embeddings fit easily. |
| Live library | notify (inotify) + notify-debouncer-full | Rename pairs and debounced bursts. A start-up reconcile catches what changed while Vinile was closed. |
| Inference | tract (pure-Rust ONNX) on the processor; burn on Vulkan in a separate helper | tract reproduces Essentia exactly with no native library to install. The graphics-card path runs the same networks (see [Analysis](#analysis)). |
| Signal features | bliss-audio (its Symphonia feature, no ffmpeg) | Tempo, loudness and timbre, for smooth transitions. |
| Resampling | A port of libsamplerate's linear converter, and rubato | Analysis input only (16 kHz for EffNet, exactly as Essentia makes it; 22.05 kHz for bliss). Playback never resamples. |
| Images | `image`, and palette extraction in OKLab | Thumbnails, artwork colours, pre-rendered blurs. |
| Network | ureq (blocking) on worker threads | A few services at a slow pace don't need an async runtime. |
| Desktop | mpris-server (zbus), oo7 (Secret Service), the XDG portals over GIO D-Bus | Media keys and shell controls, the keyring, global shortcuts and background running. |
| Search | in memory: nucleo-matcher + deunicode | Instant, ignores accents, and transliterates: "bjork" finds Björk, "toska" finds Тоска. |
| Backup | zip + serde_json | One file to carry to another computer. |

**Considered and not used:**
- **GPUI** (Zed's toolkit) allows a fully custom look too, but is pre-1.0 and weaker on input methods, accessibility and portals. **Tauri** allows CSS blur, but WebKitGTK's performance on Linux is uneven.
- **ONNX Runtime:** tract gives Essentia-exact results at about 2.3 s per track per core with nothing to install.
- **An async runtime:** plain threads and channels are enough, and simpler to reason about next to GTK's main loop.
- **Blueprint:** widgets are built in code, with no extra build step.
- **ALSA exclusive output** (`hw:`), planned for setups where PipeWire can't switch rates: never needed, since `node.force-rate` switches the graph (see [Playback](#playback)).
- **A vector database:** brute-force search over memory takes under a millisecond for thousands of tracks.

## Library

**Identity.** `audio_id` hashes a few sampled packets of the file's audio region plus its exact length in samples. Tags aren't part of it, so re-tagging and renaming don't change it. It keys the analysis results (a tag edit never triggers re-analysis), lets a renamed or moved file keep its track, plays, likes and playlist places, and is the first thing a restore matches on (then the MusicBrainz track ID, then the path, then artist + title + duration within 2 s).

**Scanning and live updates.**
- The first scan reads tags and technical details, and stores each distinct embedded cover once (by hash), rendered at 48, 96, 300 and 640 px with its palette. Later starts compare size, mtime and inode and only read what changed: well under a second for thousands of files.
- The watcher debounces for about 700 ms and reads a file only once it has stopped changing, so a tag editor's half-written file is never read. Measured: a new file appears in about 1 s, a rename or delete in about 0.6 s.
- A deleted file's track is marked *missing* rather than dropped, so deleting then copying back loses nothing. Missing tracks are listed in Insights with "Replaced by…".
- Hidden files and sync or download temporaries (`.syncthing.*.tmp`, `*.part`, `*.crdownload`, `.stversions/`…) are ignored.

**Modelling.**
- **Artists** come from `ARTISTS` when present, otherwise from `ARTIST` split on `;` and on "feat."/"ft.". The display string stays as tagged. The "feat." search runs on the original string ignoring ASCII case: searching a lowercased copy and using its offsets on the original went wrong for letters whose lowercase has a different length ("İ").
- **Albums** are keyed by normalised title and album artist (the track artist when there is none); compilations group by title. The MusicBrainz release-group ID is only an attribute, because it is often on just some of an album's tracks.
- **An album's year:** the original year when every track that has one agrees (a reissue), otherwise the year most tracks give, otherwise the latest (a compilation is no older than its newest track). Taking the earliest original date let one track's earlier single hold the whole album back (OK Computer showed 1995); the rule changed 39 of 1,895 albums, all toward their release year.

**What real files taught:**
- File names and playlist entries can encode accents differently (composed vs decomposed Unicode). Entries match through NFC normalisation; with playlist repair on, they're rewritten to the exact on-disk name so players that compare bytes find them too.
- Some M4A files hold Latin-1 text in atoms flagged as UTF-8. lofty stops at such an atom and drops everything after it (lyrics, composer, MusicBrainz IDs), so a lenient fallback reader recovers those fields.

**Replaced files.** A file swapped for a new version of the same song (an old MP3 for a FLAC) keeps its track: plays, likes, lyrics timing, playlist places, Continue playing, mixes and queue places. Delete-then-copy and copy-then-delete both work, even days apart. Analysis follows the audio, so the new file is analysed again.
- **Sure matches are applied on their own**, with a note and Undo: durations within 3 s and either the same MusicBrainz recording or the same artist, title, album and track number; exactly one candidate on each side; and the change happened in this scan.
- **Weaker matches are only suggested** (Insights → Replaced files: "Same song" / "Not the same", remembered): the same artist and title give or take version notes like "(Remastered)", durations within 10 s, and something worth keeping on the missing track.
- **Renamed versions are suggested too:** the same artist, durations within 1 s, and titles (without version notes) sharing more than half their words. "Half or more" was too loose: it paired two live songs from one concert.
- **By hand:** "Replaced by…" on any missing file.
- Every replacement is logged, which makes Undo possible and lets backups made before it still match. SQLite reuses the highest freed row id, so contexts that named an absorbed track's id (a radio of it, "similar to" it) are moved to the kept track as well.

## Playlists

- Every `*.m3u8` and `*.m3u` in the music folder is read at start and through the watcher. External edits show up within about a second.
- **Reading is tolerant:** a BOM, CRLF, relative and absolute paths, `file://` URIs, percent-encoding and Windows separators. `#PLAYLIST` gives the title, otherwise the file name. Unresolvable entries are shown dimmed and kept, never dropped.
- **Writing is careful:** each edit re-reads the file, applies the change to that fresh copy, writes a temp file in the same folder, flushes it and renames it over the original. Every line the edit doesn't touch stays byte for byte: header and per-entry directives, unknown `#` lines, comments, duplicates, unresolved entries, line endings and the path style. Undo of a removal puts back each entry with every line it had. Vinile recognises its own writes and doesn't reload for them.
- **Adding a track that is there already asks first.** One check (`Library::already_in`) covers every way of adding: the menus, and dropping on the sidebar or the page. It counts other copies of the song, by the rule Insights uses for duplicates (same audio, or same artist and title within 2 s, minus the pairs you dismissed): a playlist with the same song twice from two albums is the usual accident. Adding has an Undo, as removing does.
- **Renamed audio files** rewrite the entries that named them (a setting, on by default), with a note listing what changed.
- **Likes can also live in `Liked.m3u8`** (off by default): likes are mirrored into it, and adding or removing there, in Vinile or another program, likes or unlikes. Turning it on merges both ways. If the file disappears, the option turns off and no like is lost.
- **Covers:** a 2×2 mosaic of the first four distinct covers, a custom image kept in app data (and in backups), or a `<name>.jpg`/`.png` sidecar next to the playlist, read only.
- **Deleting** moves the file to the trash; on a drive without one, Vinile asks before deleting for good.
- Generated playlists live in the app; "Save as playlist" writes a snapshot `.m3u8`.

## Playback

**Bit-perfect.**
- FLAC decodes to 16/24/32-bit integers and MP3/AAC to the decoder's float. The samples go through a lock-free ring into a PipeWire stream opened at the file's rate and format. No resampling, dithering, EQ or software volume is applied by default.
- **Rate switching needs no configuration.** The plan was to ask for 44.1, 48 and 96 kHz in PipeWire's `default.clock.allowed-rates` and offer to write a drop-in. Setting `node.force-rate` on the stream turned out to run the graph at the file's rate with `allowed-rates = [48000]` unchanged. Output captured from a private silent sink matched the decoded file bit for bit (FLAC 16/44.1, 24/44.1 and 24/96, MP3 at 48 kHz, AAC at 44.1 kHz).
- **The indicator** is green only when the device clock equals the file's rate, there's no software volume or mute, no filter or virtual sink, no Bluetooth (which re-encodes), no channel mixing, and the device's bit depth isn't lower than the file's. Otherwise its tooltip names the cause ("Device is running at 48 kHz", "A filter chain such as EasyEffects is in the path"…). The verdict is debounced. For lossy files, bit-perfect can only mean that the decoder's output reaches the device unaltered.

**Volume goes to the device**, the way GNOME does it: through the card's active route, or the node's properties for virtual sinks. On most cards that's the hardware mixer, so the stream is never scaled and the indicator stays green at any volume. Changing it needs write rights on the card or node. In a Flatpak, PipeWire's session manager only grants read rights unless the connection says `media.category = Manager` (as mixer apps do), so Vinile says that there; where rights are missing anyway, the slider shows the volume greyed out and says to use the system's control.

**Gapless.**
- Trimming is sample-exact: the LAME/Xing header for MP3, `iTunSMPB` or the MP4 edit list for AAC. Many M4A files carry only the edit list, so the engine parses it itself.
- When the next file has the same format, its audio follows in the same stream. Verified on AAC→MP3 and MP3→MP3 boundaries: no sample added or lost. When the format changes, the stream drains and reopens; a tiny gap there is unavoidable, since the device itself switches rate.
- 96 kHz AAC files played an octave low at first: the MP4 sample entry stores the rate in 16 bits, so it says 48000. The rate comes from the AAC decoder's own configuration.

**The engine.** A control thread owns the queue, the decoders and the ring; the PipeWire callback never locks or allocates. Seeks, skips and queue edits take effect at once through *marks* (where each track starts) and *discards* (byte ranges to drop). The queue's current track is always the audible one, and it advances when the callback crosses into the next track. Two races came from that: a seek sent right after a track started went to the previous one, and a prefetch was judged against the track still finishing, which could drop a just-started last track (1 in 3 in a check). Both are now judged against the track just started.

**The queue** is one list in a fixed order with a moving position:
- Next, Previous and double-click only move the position. Only explicit edits change the order: Play next, Add to queue (a track already upcoming moves rather than doubling), drag, remove, Clear and shuffle. Shuffle can be undone back to the original order.
- Above the current track is what played or was jumped over since the context started, so going back is just moving the position.
- **Autoplay:** when the context runs out (and repeat is off), a radio of it is lined up after the last track and follows gaplessly. "Next in queue" still plays first.
- A radio keeps the tracks it showed and adds at the end; after a skip it remakes the suggestions it hasn't reached, to steer away.
- The queue is saved a second after any change and every 10 s while playing. Vinile comes back paused at the same track and second, without opening the device until Play.

**Counting plays.** Every playback is an event with its context, the milliseconds heard (seeking excluded) and how it ended. A play *counts* under the Last.fm rule: a track of at least 30 s, heard for half its length or 4 minutes. A *skip* is Next before 30 s or 20%, whichever comes first. Scrobbles are sent only for counted plays, when they end; Now Playing waits until a track has played 5 s, so tracks skipped through are never announced.

**When the device goes away** (on by default), Vinile pauses before the session manager moves the stream elsewhere. That covers the sink it plays to being removed (USB, Bluetooth, switched off) and the active wired port (headphones or line out) being reported unplugged; the report and the port switch can come in either order and are paired within 2 s. Choosing another output never pauses. Outputs that can't sense a plug (S/PDIF) can't report one. Card ports only report changes through the device's info, not their subscription (see the [PipeWire notes](development.md#pipewire-and-d-bus-notes)).

## Interface

**Not the stock libadwaita look.** Players built from Adwaita's components as shipped share a look: card containers, pill buttons, 12 px radii, generous padding. Vinile takes only the plumbing from libadwaita (the application, style manager, toasts, dialogs and breakpoints). Every visible surface has its own CSS classes, metrics and colour variables; `.card`, `.pill`, `.boxed-list` and `.navigation-sidebar` aren't used for content.

**Visual language** ("more Tidal than Spotify"):
- **Colour:** dark, a near-black base, two surface levels and a white-to-grey text hierarchy. Colour comes from the artwork: a palette extracted in OKLab and clamped for contrast (WCAG AA). The hero fades from the artwork's colour into the background over about 360 px, and the accent (Play, the progress bar, the active row) follows the playing cover.
- **Other colours are settings:** the accent from the desktop, a preset or any colour; headers in the artwork's colours, the accent's or none; a near-black, black or dark grey base. A chosen colour goes through the same clamp as a cover's (the hue stays, the lightness moves until it reads on that base), so no choice makes the text unreadable. Everything is a CSS variable, set in one place (`theme.rs`).
- **No light theme.** The hero, the sleeve, the lyrics panel and the blurs are drawn for a dark page; a light one would be a second design, not a setting.
- **Shape and density:** 4 px corners on rows and thumbnails, 6 px on cards, buttons and covers, no pills. 48 px rows with a 36 px thumbnail (40 px compact), 34 px sidebar items, an 8 px grid.
- **Type:** Adwaita Sans, bold hero titles that scale with the window, tabular figures for times and counts.
- **Blur** only where it reads as atmosphere: the artist hero's extension, the lyrics panel, a faint tint in the player bar. GTK has no backdrop blur, so blurs are pre-rendered and cached, which also keeps scrolling smooth.
- **Motion:** 150–200 ms cross-fades, no bouncing. A compact sticky header (title and Play) appears as soon as the hero can no longer hold the window's drag area, on every page: a page's top edge always drags the window.

```
┌───────────────┬─────────────────────────────────────────────────────┬──────────────────┐
│  ‹  ›         │ ┌─────────┐  ALBUM                                  │ (right panel,    │
│ ⌂  Home       │ │  cover  │  Eternal Blue                           │  only when       │
│ ⌕  Search     │ │         │  Spiritbox · 2021 · 12 tracks · 43 min  │  opened)         │
│ ◷  Recents    │ └─────────┘  FLAC 24/96                             │                  │
│ ▥  Insights   │ [▶ Play] [⤨ Shuffle] [◎ Radio]  ⋯                   │  Info            │
│ ⚙  Settings   │ ┌─────────────────────────────────┐                 │  ──────────      │
│ LIBRARY       │ │ ⌕  Filter this album            │                 │  Lyrics          │
│ ♫  Tracks     │ └─────────────────────────────────┘                 │                  │
│ ◉  Albums     │  #   ▢   Title            Artist       3:47  ♡  ⓘ  │  or              │
│ ☺  Artists    │  1   ▢   Sun Killer       Spiritbox    3:47  ♥  ⓘ  │                  │
│ ⧉  Genres     │  2   ▢   Hurt You         Spiritbox    3:46  ♡  ⓘ  │  Queue           │
│ ✦  Explore    │  …                                                  │                  │
│ PLAYLISTS     │                                                     │                  │
│ ▣  Select     │                                                     │                  │
├───────────────┴─────────────────────────────────────────────────────┴──────────────────┤
│ ▢  Title  ♡                 ⤨   ⏮   ⏯   ⏭   ↻                    ♪  ≡   🔈 ━━━━○      │
│    Artist                1:45 ━━━━━━━━━━○──────────── 3:18                              │
│    FLAC · 24-bit · 96 kHz · 2.1 Mbps · ● bit-perfect                                    │
└────────────────────────────────────────────────────────────────────────────────────────┘
```

**One track table everywhere.** `#` is the row's position, never the track-number tag. Columns sort ascending, descending, then back to the list's own order, and a chip beside the filter returns to it ("Playlist order"). Double-click or Enter plays with the visible list as the context. The same context menu everywhere; drag onto sidebar playlists or within a playlist.

**Pages are virtualised lists.** Every page is one `GtkListView`: fixed items (hero, filter, headers), recycled track rows, and rows of cards filled only near the screen, with covers loaded at their real scale. Lessons that shaped this:
- Albums with 1,864 cards took 3 GB until covers loaded only near the visible area (about 250 MB after).
- Every new palette class reloaded the whole window's CSS (Artists took 8 s to open). Reloads are batched once per main-loop turn, and card rows are filled when they come near the screen: Albums opens in 43 ms instead of 1.2 s, Artists in 41 ms instead of 8 s.
- A page rebuilt by an edit stays hidden over the old one until it has scrolled to the same rows, then replaces it, so adding to a playlist or answering something in Insights doesn't jump.
- Changing pages only moves the sidebar's highlight. Rebuilding the sidebar on every page change made a double-click's second press land on a destroyed widget, because GTK only looks again under the pointer on the next frame.

**The cover view** shows the playing album's cover as a card in perspective. It tilts up to 7° toward the pointer and flips to a generated sleeve back: paper in the colour of the cover's edges, with mottling, grain, fibres, worn edges and a faint ring, the same for an album every time, and ink nudged until it reads at 5.5:1. A new album slides in like a crate dig (440 ms). With animations off, it doesn't tilt and changes at once. Under a 3D transform, GTK 4.24's renderers only draw plain textures reliably (clips, gradients and text go through an offscreen that partial redraws cut short), so every layer is a texture made at the card's size on screen. A halftone layer was tried and left out: at screen sizes a print-scale screen vanishes, a visible one reads as pop art, and it shimmers as the card tilts.

**First-run setup.** One Welcome page on a fresh profile, always skippable, with its steps in the order the data needs: the music folder first (with a quick count of its audio files: the folder is fixed once the library opens, so nothing is scanned twice), then the first scan with an optional backup to restore, then the choices (analysis, the Liked playlist, weekly backups) filled in from that backup. Nothing that downloads or writes backups runs until it's finished.

**Keyboard and screen readers.**

| Action | Keys |
|---|---|
| Play/pause | Space |
| Previous / next track | Ctrl+← / Ctrl+→ |
| Seek ±10 s | Shift+← / Shift+→ |
| Filter this page / search | Ctrl+F / Ctrl+K |
| Like | Ctrl+L |
| Info / Lyrics / Queue panels | Ctrl+I / Ctrl+Shift+L / Ctrl+Shift+Q |
| Back / forward | Alt+← / Alt+→, or the mouse's buttons |
| Settings / shortcuts | Ctrl+, / Ctrl+? |
| Cover view: flip / close | F / Esc |
| Open or play what has the focus, its menu | Enter, Menu or Shift+F10 |
| Move in a playlist, the queue or the sidebar | Alt+↑ / Alt+↓ |
| Take out of the queue | Delete |

- **One Tab stop per track row and per card**, with the rest in its menu, as file managers do: Tab used to go into every small button of every row.
- **Arrows move between cards** along a row and down a column, stopping where Tab stops between sections.
- **Space stays play/pause** everywhere but text fields; Enter presses buttons.
- **The focus ring** is 2 px white at 85%: 14.1:1 on the window background and at least 10.6:1 on lighter surfaces (WCAG asks 3:1).
- **Every control has a name**: cards say their title and what they are ("Album, Franz Ferdinand, 2004"), track rows "title, artist, album, length" and "liked" or "playing", the sliders "1:23 of 4:56" and "45%".

**Performance.** The targets: interactive within a second of a warm start, a change on screen within 2 s, under 300 MB without analysis. Measured on a synthetic library of 20,000 tracks with 140,000 plays (16 threads):

| | Before tuning | After |
|---|---|---|
| First scan of 20,000 files | 12 s, 1.4 GB peak | 12 s, 355 MB peak |
| Warm start, first frame | 740 ms | 390 ms |
| Memory after a warm start | 200 MB | 175 MB |
| Library snapshot | 190 ms | 85 ms |
| Mixes, at start | 140 ms | 40 ms |
| Insights | 240 ms | 95 ms |

- The 1.4 GB came from keeping every embedded cover's bytes until the scan wrote its batch; they're now dropped once hashed and rendered.
- Play counts come from an index alone, Home is built once at start, Insights converts time zones per hour rather than per play, and freed memory is returned after a large scan.
- The snapshot and mixes stay on the main thread: both are under 100 ms at 20,000 tracks, and moving the snapshot to a worker would mean separating its data from its textures.
- jemalloc scanned 3% faster but used 1.7× the memory, and tcmalloc was no faster, so glibc's allocator stays. A first scan is mostly cover rendering (three Lanczos3 resizes); a cheaper filter would save 14–25% of a one-time job, so cover quality stays.

## Analysis

**Three signals, each with its own job.** Blending them into one vector would make things worse.
1. **Discogs-EffNet** gives a 1280-dimensional embedding (what a track sounds like: style, instrumentation, production, era) and 400 Discogs style scores, which label mixes and explain picks ("Dream Pop · Shoegaze").
2. **Eight mood heads** (happy, sad, relaxed, aggressive, party, danceability, acoustic, electronic) run on EffNet's embeddings, so they cost almost nothing and add no new information for similarity. They provide labels: mood mixes, mood chips, and a small "keep the mood" term in radio. They are trained mostly on Western pop, hence "Not this mood".
3. **bliss** measures the signal directly (tempo, loudness, brightness, chroma). It is weak at telling styles apart but good at **transition smoothness**, so a quiet ballad doesn't jump into a loud track.
4. **MAEST** (`discogs-maest-30s-pw-2`) gives similarity, in a second pass (below). EffNet keeps styles and moods (there are no mood models for MAEST) and bliss keeps transitions.

**The front end must match Essentia's exactly,** or the embeddings drift: 16 kHz mono made with a port of libsamplerate's linear converter (what Essentia's loader uses), 512-sample frames with a 256 hop and a Hann window, 96 Slaney mel bands over 0–8 kHz compressed with `log10(1 + 10000·x)`, patches of 128 frames with a 62-frame hop. A track's embedding is the mean of its patches'. On 26 test tracks the Rust pipeline matches Essentia's reference at cosine 1.00000, with mood scores within 0.003.

**Choosing the models.** Measured as the share of each track's nearest neighbours (other songs) with the same artist, album or genre.

On 800 random tracks, 10 neighbours:

| Embedding | Artist | Album | Genre |
|---|---|---|---|
| EffNet, base (kept) | 0.078 | 0.034 | 0.254 |
| EffNet, track model (512-d) | 0.061 | 0.030 | 0.219 |
| EffNet, multi/artist model | 0.085 | 0.038 | 0.274 |
| MAEST, layer 7 class token (Essentia's suggestion) | 0.077 | 0.034 | 0.237 |
| MAEST, layer 12 class token + token average (used) | 0.091 | 0.037 | 0.290 |
| Random | 0.005 | – | 0.090 |

- The multi model's 8% gain comes on measures that favour it (it is trained to group by artist), and it would be a second EffNet pass per track. Listening comparisons kept the base model.
- MAEST costs about 12× EffNet on the processor (about 26 s a track) but little on a graphics card, and it won more listening comparisons than not. Only about 30% of its neighbours are EffNet's. Fewer windows cost quality, so a track uses all of its 30 s windows.

**The hub fix.** A few tracks turned up in far too many "similar" lists: the library's spread is uneven, and a track near the middle of its main directions is close to everyone. Similarity is now *mutual proximity*: each raw cosine becomes how unusual that closeness is for each of the two tracks (from each one's mean and spread of cosines to a 256-track sample), and the two are combined, scaled so radio's weights keep their meaning. The near-duplicate check stays on raw cosine. On the whole library (top 15; the average track is in 15 lists):

| Similarity | Artist | Album | Genre | Biggest hub |
|---|---|---|---|---|
| EffNet + hub fix | 0.108 | 0.058 | 0.292 | 46 lists (86 without) |
| MAEST + hub fix | 0.139 | 0.067 | 0.342 | 51 lists (84 without) |

Similarity uses MAEST once 90% of analysed tracks have it, and EffNet for every track until then.

**What's shown.**
- **Mood chips** show what's characteristic, since the mood models are independent yes/no classifiers ("relaxed" scores high on almost everything): a chip needs the mood clearly present (≥ 0.5) and the track in the library's top quarter for it. At most three, and only the stronger of happy/sad, relaxed/aggressive, acoustic/electronic.
- **Styles:** up to three, each at least half as clear as the strongest (a fixed cut-off hid a third of the library).
- **Tempo isn't shown:** bliss's tempo is often off by a factor of two. Radio's smoothness term treats half and double time as a match, so radio is unaffected.
- **Similar artists** use the average sound of each artist's tracks, weighted by n/(n+2) for n tracks. Without the weight, single tracks that happened to land near an artist outranked whole catalogues.

**Running it.**
- Off by default. Turning it on downloads nine models (22 MB), each checked against its SHA-256; MAEST's 348 MB follows when finer similarity is on (the default).
- **MAEST is a choice you can make late.** Nobody knows at the first start what "12 times the work" means on their computer, so the setup only says that it can be turned off at any time, and Settings gives the time in hours: a guess from the first pass's measured speed (÷ 6 on the card; ÷ 12 a thread on the processor, on the threads MAEST may use), then the pass's own speed. Turning it off stops the track and the download in progress and keeps the results; its model can be deleted.
- Workers run in the idle CPU class (`SCHED_IDLE`) with idle disk priority, most-played tracks first, and can be paused. Each track is decoded once and resampled for EffNet and bliss; at most 15 minutes of a track is analysed.
- Results are keyed by audio identity, about 13 kB a track plus MAEST's vector.
- On 2,821 tracks (186 hours of audio): 28 minutes on 6 processor threads, 4 min 31 s with a graphics card. MAEST's pass took 27 minutes on the card; on the processor alone it would take about 11 hours in the background.
- **Memory:** one analysis peaks at about 120 MB, but glibc kept the freed buffers in each worker's arena (905 MB after the work was done). Big buffers now get their own mappings, workers trim after each track, and the models are loaded only while there's work: 360–450 MB while analysing, about 200 MB after. MAEST on the processor runs at most 3 workers, since each needs about 0.25 GB more.

**The graphics card.** EffNet takes 86% of the processor time per track. The same networks written for burn on Vulkan give identical results (cosine 1.00000) at 57–73× one processor thread. They run in a separate helper, `vinile-gpu`, because:
- a driver crash or hang can't take the app down, and the video memory is given back when it exits;
- it is only worth its warm-up for a backlog (20 or more tracks, or any MAEST work), so new files keep using the processor;
- it is optional: over 100 MB of burn, cubecl and wgpu that a package can leave out.

At start it must match the processor on test patches (embedding cosine ≥ 0.9999, styles within 0.002; MAEST at cosine ≥ 0.9995) and be at least 1.5× as fast as all analysis threads together, or it isn't used. It runs at nice 10 with idle disk priority, in batches of 128 patches. Tuned kernels are cached, so only the first start takes 20–30 s. Any failure redoes the track on the processor, stops the helper and turns the switch off with the reason; a missing helper or no Vulkan card just means the processor, silently. Crashes, hangs and wrong results were each injected (`VINILE_GPU_TEST`) and handled without losing a track. The networks are code; their weights are read from the downloaded models, which stay a download under their licence.

## Radio and similar tracks

A radio starts from a track or selection, album, artist, genre, playlist or mood.
- **Query:** `normalize(0.6·seed + 0.4·mean(last 3–5 played, skips excluded))`. A pure seed sounds repetitive; following only the last track drifts somewhere unrelated.
- **Candidates:** the 150 nearest, minus anything played in the session or the last 48 hours and anything queued.
- **Rules:** no artist again within 5 tracks, at most 2 per album per 20, and no duplicates or remasters (the same normalised artist and title without "Remastered 2009", "- Live" and the like, or a raw cosine above 0.985 with a queued track).
- **Ranking:** similarity + w₁·smoothness (tempo, with half and double time matching, and loudness) + w₂·mood continuity. The next track is sampled from the top 20 or so with a temperature, so a radio doesn't get stuck inside one album. The weights are adjustable in Settings.
- **Feedback:** a skip pushes the query away (`q ← normalize(q − 0.3·skipped)`) and penalises near-duplicates of the skipped track for the session; a like pulls the query toward it.
- Five tracks are always lined up.

## Home and generated playlists

Each mix has a rotation (daily, or weekly from Monday) and is seeded from its id and that day or week, so it stays the same all day. Mixes are stored for their period.

- **Discovery:** 30 tracks not played and not heard in 30 days. With analysis they're drawn near clusters of what is played and liked (spherical k-means), so the picks are "unplayed but likely to land"; without it, from the least played. One per artist.
- **Daily mixes 1–6** (with analysis, once 12 tracks are known): clusters of played and liked tracks, each 40 tracks, about two fifths known and the rest the closest-sounding, named by their two main styles ("Dream Pop & Coldwave").
- **Forgotten favourites:** liked or played 3+ times, and not for 6 months.
- **Moods** (with analysis): the tracks the mood chips would show, weighted by how strongly and by plays.
- **Genre mixes** (genres with 15+ tracks) and **decades** (original year): favourites with some of the rest.
- **Most played** (all time and 30 days) and **recently added**, made live.

**Rules for all:** at least 8 tracks or the mix isn't offered; no track twice; one version of each song; artist and album caps. A mix made before analysis covered 90% of the library is made again once it does.

**Flow ordering:** a greedy chain then 2-opt, scored on similarity, smooth tempo (half and double time count) and loudness, and mood continuity, with a penalty for the same artist twice in a row. Every mix tested flows better than the same tracks shuffled (0.40–0.96 per step against 0.14–0.82). All 49 mixes of a 2,821-track library take 57 ms to make.

**Continue playing:** each track that ends inside an album, playlist, artist, genre or mix updates a resume point (track, position, shuffle, what was heard). Playing it to the end or starting it from the top forgets it.

## Online

**Artist pictures**, fetched as artists come into view, with a slow background pass for the rest (about 1.5 s between artists):
1. A picture chosen by hand always wins.
2. MusicBrainz ID → the artist's URL relations → the exact Deezer artist → a 1000 px picture.
3. A Deezer name search, accepted only on a strict normalised match, so obscure names don't pick up a stranger.
4. Wikidata/Commons (MusicBrainz IDs map through property P434).
5. With a fanart.tv key, wide backgrounds for the artist hero. fanart.tv takes a project key (`api_key`) or a personal key (`client_key`), so a pasted key is tried both ways before it's saved.
6. Otherwise initials over the artist's album colours.

"Not found" is remembered for 30 days. MusicBrainz is held to one request per second. The User-Agent carries only the app's name, version and project address, never anything personal.

**Lyrics:** embedded first (ID3 `USLT`/`SYLT`, MP4 `©lyr`, Vorbis `LYRICS`/`UNSYNCEDLYRICS`, with LRC timestamps detected in any of them), then LRCLIB (exact lookup by artist, title, album and duration, then a search). Online lyrics are cached in the database and never written to the files. Timing nudges are saved per track.

**Scrobbling** to Last.fm, Libre.fm and ListenBrainz, in any combination:
- Last.fm uses the user's own API key and secret (since 1 December 2026 Last.fm gives keys only to Pro subscribers and answers error 33 to most methods otherwise). A refused key no longer drops queued plays: they wait, the reason is shown, and the queue is retried hourly.
- Libre.fm accepts any key, so Vinile sends a fixed one. ListenBrainz takes the user's token.
- Each service has its own offline queue in the database, sent in batches of up to 50 with back-off. Sessions and keys live in the system keyring.
- Names are sent as tagged, except that a romanization in brackets after a name in another script is left out ("夜に駆ける (Yoru ni Kakeru)" → "夜に駆ける") so the services recognise the track. Versions and credits stay ("(Live)", "(feat. …)").
- History can be imported once from Last.fm or Libre.fm, so Discovery and Most played have real data from the first day. ListenBrainz asks clients not to page through whole histories, so its import is left out.

## System integration

- **MPRIS2:** the shell's media controls and media keys, with the cached cover, seeking, shuffle, repeat and volume.
- **Single instance** only for the Vinile you listen with: a second start brings the window back. Check runs and test profiles are separate programs that never register on MPRIS, so they can't take the media keys.
- **Keep playing with the window closed** (off by default). Vinile quits 3 s after the queue ends with the window closed. In a Flatpak it asks the Background portal.
- **Tray icon** (StatusNotifierItem through `ksni`, on the zbus the media controls already use). It was first left out because the media controls cover it, but they hide on some desktops and bringing the window back then needs a shortcut or the launcher. It is part of Keep playing, not on its own: an icon for an app that quits with its window has nothing to do.
  - While the desktop shows the icon, closing the window never quits: a close button that sometimes quits and sometimes doesn't, depending on whether something plays, is hard to predict.
  - GNOME turns extensions off while the screen is locked, so an icon that goes away doesn't mean the tray is gone: the window comes back only if the icon stays away for 10 s with the screen unlocked. In a Flatpak there is no asking whether it is locked, so there the window stays closed (opening Vinile again brings it back).
- **Sleep** is inhibited while playing (suspend only; the screen can still lock).
- **Notifications** on track change (off by default), sent at normal priority: GNOME files low-priority ones away silently.
- **Shortcuts in any app** through the GlobalShortcuts portal (off by default). The portal and GNOME's notifications both need an installed launcher entry for the app id.
- **The name.** Vinile was called Sonance until December 2026 (an existing audio company's name). Its first start renames the old data folders and moves keyring entries saved under the old app id; lookups ask the new name, the old, then the new again, so the move running alongside can't hide an entry.

## Backup and restore

```
vinile-backup-2026-12-02.zip
  manifest.json      format, app version, date, counts (every playback, and the plays that count)
  user_state.json    plays and skips, likes, lyrics offsets, "not this mood", dismissed duplicates,
                     resume points, generated playlists, custom covers and pictures (under images/)
  tracks.json        the identity of every track the state mentions: audio id, MusicBrainz id, path,
                     artist / title / album / duration, and its album, artist and genre
  ids.json           what each album, artist, genre and playlist id stands for, so contexts
                     (album:42, radio:artist:7…) can move to another library's ids
  settings.json      the app's settings (no secrets: those stay in the keyring)
  images/            custom playlist covers and artist pictures
  playlists/         copies of the .m3u8 files (optional, on by default)
  analysis.sqlite    analysis results by audio id (optional, about 13 kB a track)
```

- **A backup holds only tracks with history** (played, liked, in a mix, a resume point); analysis travels by audio identity and playlists are files. The preview says so, so a count lower than the library's isn't mistaken for missing tracks.
- **Restoring** shows a preview first: how many tracks matched, and those that didn't with their plays and likes. Then merge (play events de-duplicated by track and start time) or replace. Contexts are moved to this library's ids; one whose album or playlist isn't here is dropped rather than misread. The tracks are matched again when the restore starts: a scan during the preview may have changed their ids.
- **Settings come back except what belongs to the computer or its accounts:** the music folder, output device, analysis threads and graphics card, scrobbling and Now Playing, the Liked-playlist link. Sign-ins aren't in backups.
- **Not included:** the live queue (it refers to positions as much as tracks), fetched lyrics and pictures (they come back), and pending scrobbles (restoring them could scrobble twice).
- Before a restore Vinile saves how things are. A weekly backup (playlists included, analysis left out) keeps the newest 8, and only its own files are ever removed.
- Entries have size limits, and going past one is an error rather than a shortened entry; the analysis is streamed rather than held in memory.

## Insights

Five tabs: the collection, listening, audio quality, tidying up, and replaced files. Every offender is one click from its album, with the track selected. Charts are a small native widget: one hue, narrow rounded columns, sparse labels.

- **Albums of mixed quality** (gathered over years from different sources): tracks are grouped by source. Lossless tracks group by codec, bit depth and rate; lossy ones by codec and rate, then by bitrate, where a gap of over 25% between neighbours starts a new source (a VBR rip stays one source; 128 next to 256 doesn't). The largest group is the main source and the rest are the odd tracks out. Worst first: lossless with lossy, then clearly different bitrates, then the same quality from different formats.
- **Small covers** are those under 600 px: 640 px is the most common size, and a 640 threshold would have flagged about seven times as many albums.
- **Tidying up:** missing track numbers, years, genres or artwork; no MusicBrainz IDs; albums with more than one year or split in two by their album artist; probable duplicates (same audio, or same artist and title within 2 s; dismissable per pair); missing files; broken playlist entries.
- Left out: suspected transcodes, which need judgement per file.

### Listening

- **One range for the whole tab**, charts and skip rate included, so its numbers can be compared. "Last 12 months" is twelve full months up to today, across calendar years. The calendar year is offered only in December (this one) and January (the last one), when people look back at it; for the rest of the time the last 12 months say more than a year half done.
- **Ranking is by plays**, as everywhere in Vinile; a tie goes to the one listened to longer.
- **Copies of a song count as one.** The same audio is always one song. The same artist and title within 2 s is one too, unless the pair was dismissed as duplicates in Tidying up: that answer says they are different songs.
- **Songs whose file is gone still count**, by name. What was heard was heard.
- **Artists heard for the first time** needs history from before the range, at least as long as the range. With less, nearly every artist would look new.
- Days, hours and weekdays are local time, daylight saving included.

### Cards

- **Their own look:** light on the surface of a record, with film grain and touches of the accent colour. The records drawn on it are nearly black, as real ones are. The app's icon and name and the dates are on every card, so a picture passed on still says what it is.
- **Two shapes with a layout each**, rather than one cropped or padded into the other.
- **The colour comes from the picture of number 1**, which makes each card its owner's. A switch gives the app's accent instead.
- **Text stays readable with any colour and picture.** The light is pressed down around the text, slowly enough not to show as a box, until the contrast is at least 4.5. The checks measure it on finished cards.
- **Long names:** the names of a list shrink together, then are cut; the names beside covers and records take two lines first. Fewer than five entries, or no pictures, still make a card.
- **Artists without a picture** show the cover of their album played most.
- **Never in the music folder.** Vinile writes nothing but playlists there. In Flatpak a chosen file shows under a path of the desktop's portal, so the real place of its folder is asked for (the file itself may not exist yet).
- **The name chosen is the name written.** ".png" is added only when that can't overwrite a file the dialog didn't ask about, and never through the portal, which gives access to the chosen name alone.

## Robustness

- **One damaged file must not stop a thread.** A panic inside a tag, image or audio library is caught per file: the scan reports it unreadable, analysis marks it failed, playback skips it. Your files (tags, a picture you choose) are never decoded on the main thread, where a panic would end the app; only the covers Vinile saved itself are.
- **Work in the background always answers**, also when it fails or panics. A scan that can't be done says why and lets the next one start; a backup, a restore or an Undo that breaks off gives an error, not a spinner that never ends.
- **A failed write stops only itself.** A playlist that can't be rewritten (a read-only folder) is left as it is, and the scan, the Undo or the restore it was part of carries on. Changes the watcher couldn't save are tried again, a little later each time.
- MP4 box walkers check every size against what's left of the file (a damaged 64-bit size could wrap the position). A file declaring a rate outside 1–768 kHz, no channels or more than 32 is refused when opened: buffers and resampling are sized by those numbers. Pictures are decoded with a 16,384 px limit per side.
- **Tags take a limited amount of memory.** An ID3v2 frame can be compressed: a 220 KB MP3 with a 200 MB "cover" took a scan to 409 MB, and nothing kept a larger one from filling the memory. lofty is built without its support for compressed frames, which has no limit, so nothing is inflated wherever the tag is. An MP3 that has such frames, or more than 16 MB of tags, is read through a copy of its tags written anew in memory: frames inflated up to 16 MB each and 64 MB in all, larger ones left out, the rest of the tags kept. (lofty takes at most 16 MB per item in the other formats, and the MP4 fallback 64 MB in all.)
- **The decoder starts after the ID3v2 tags.** Symphonia, built here without its tag readers, looks for the audio byte by byte and gives up after 1 MB, so an MP3 with a cover larger than that did not play. `decode::after_id3` jumps over the tags, whatever their size, without reading them.
- **No NaN gets into the analysis results.** Float samples that are no numbers count as silence, a result that isn't all numbers is refused, and similarity leaves out one saved earlier: a single NaN would spread to every track through the mean. The graphics card's start checks fail on NaN too.
- Settings, secrets and playlists are written to a temp file with a name of its own, flushed, then renamed, so a crash can't leave them empty and two threads can't mix their contents. A playlist is read, changed and written under one lock, so an edit and a repair after a rename can't undo one another. Rendered covers are renamed into place as well but not flushed (a first scan makes thousands); one that was cut short is noticed and made again the next time its file is read. Secrets without a keyring go to an owner-only file.
- Symlinks in the music folder are followed (libraries often link folders from other drives; loops are detected). Devices and other non-files are skipped.

## Testing approach

The details are in [development.md](development.md#tests). In short:
- Sample files (kept out of git) cover the tag cases above: split artists and `ARTISTS`, compilations, a missing track number, LRC inside `©lyr`, Cyrillic and Japanese, 24-bit FLAC, 48 kHz MP3.
- Playlists round-trip byte for byte, including malformed input and edits while the file changes. The watcher is tested with in-place writes, temp-and-rename (how Picard, kid3 and sync tools write), delete then re-add, and renames.
- Audio: FLAC MD5s, sample-exact gapless boundaries, seeking. Analysis: parity with Essentia, and determinism. Read-only: hashes before and after.
- Inside the app, the self-test, play check and mix check drive the real UI and player, offline, into a silent sink.

## Known limits

- **Rate switching** depends on the sound server: another app holding the device at another rate, or a filter chain such as EasyEffects, breaks it. The indicator says so.
- **Mood labels are imprecise**; "Not this mood" takes a track out of that mood from then on.
- **Graphics drivers** can crash or hang (Mesa's radv calls itself non-conformant on recent AMD cards): hence the helper process, the start checks and the fallback.
- **Last.fm** needs a Pro subscription for new API keys; Libre.fm and ListenBrainz are alongside.
- **Artist pictures** can still be wrong for obscure names; a picture can be chosen by hand.
- **Changing the music folder** takes a restart.
- **MAEST without a graphics card** is slow (hours for a large library, in the background).

**Not built, and why:**
- ALSA exclusive output and a PipeWire rate drop-in: `node.force-rate` made them unnecessary.
- Configurable artist separators, and purging missing tracks: not needed so far (missing tracks keep their history until their file comes back or is replaced).
- A light theme: see [Interface](#interface).

## History

- **M0, spikes:** native-rate PipeWire playback and bit-exact capture, Essentia parity on tract, the UI prototype.
- **M1, the library:** database, scan, watcher, identity, playlists.
- **M2, playback:** the gapless engine, device volume, the bit-perfect indicator, play history, MPRIS.
- **M3, the app:** every page, the track table, playlist editing, search, settings.
- **M4, online:** artist pictures, lyrics, scrobbling to three services.
- **M5, analysis and radio:** EffNet, moods, bliss, the graphics-card helper, MAEST and the hub fix.
- **M6, Home and mixes:** generated playlists, flow ordering, Continue playing, the queue model.
- **M7, backups and Insights:** backup and restore, Insights, replaced files, the cover view.
- **M8, polish and packaging:** the rename to Vinile, first-run setup, performance, accessibility, system integration, Arch and Fedora packages, a Flatpak.

## References

- Pawse: https://github.com/popovpsk/pawse (Rust, Symphonia, lofty, Discogs-EffNet; its front end is documented in `crates/audio_embedding/src/doc.md`).
- Bocan: https://github.com/bocan/bocan-music (the model for Insights and the live library).
- Essentia models (CC BY-NC-SA 4.0): https://essentia.upf.edu/models.html
- bliss-rs: https://github.com/Polochon-street/bliss-rs
- PipeWire stream properties (`node.rate`, `node.force-rate`, allowed rates): `man pipewire-props`
- LRCLIB: https://lrclib.net/docs · MusicBrainz API: https://musicbrainz.org/doc/MusicBrainz_API · Last.fm API: https://www.last.fm/api
