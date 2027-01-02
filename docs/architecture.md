# Vinile architecture

How the code is organised and how the parts work together. For the reasons behind the design, with measurements, see [design.md](design.md). For building and testing, see [development.md](development.md).

## The crates

```
                         ┌──────────────────────────────┐
                         │  vinile  (crates/app)       │  GTK 4 + libadwaita UI, MPRIS,
                         │                              │  settings, keyring, checks
                         └──┬──────┬──────┬──────┬────┬─┘
                            │      │      │      │    │
          ┌─────────────────┘      │      │      │    └──────────────┐
          ▼                        ▼      │      ▼                   ▼
  vinile-library          vinile-playback│  vinile-radio     vinile-online
  (DB, scan, watch,        (decode, gapless│  (similarity,      (LRCLIB, pictures,
   identity, plays,         engine, queue, │   radio, mixes;    scrobbling;
   insights, backup,        PipeWire)      │   pure logic)      network only)
   replaced files)                ▲        ▼
          │                       │   vinile-analysis ──► vinile-gpu-protocol ◄── vinile-gpu
          ▼                       └── (mel, EffNet, moods,        (pipe frames)       (separate binary:
  vinile-playlists                    bliss, MAEST on tract)                         EffNet + MAEST on
  (.m3u8 parse/write)                                                                 burn/Vulkan)
```

| Crate | What it does | Main modules |
|---|---|---|
| `vinile-playlists` | Extended-M3U parsing and writing. The files are the source of truth, so a parse followed by a write reproduces a file byte for byte; writes are atomic (temp file, fsync, rename). | `lib.rs` |
| `vinile-library` | The music library: SQLite schema and migrations, the scan and live watcher, tags, artwork cache, track identity, play history, likes, online data storage, replaced files, stored mixes, Insights, backup and restore. Writes nothing in the music folder except playlists. | `db`, `sync`, `watch`, `tags`, `identity`, `model`, `artwork`, `plays`, `user`, `edit`, `online`, `analysis`, `mixes`, `changes`, `replace`, `matching`, `insights`, `listening`, `backup` |
| `vinile-playback` | The player: Symphonia decoding at native resolution, gapless trimming, a lock-free PCM transport, the PipeWire output with device-volume control and bit-perfect monitoring, and the queue model. | `decode`, `mp4_gapless`, `pcm`, `output`, `engine`, `queue` |
| `vinile-analysis` | One decode per track, resampled exactly as Essentia does, into the mel front end, Discogs-EffNet (400 styles, a 1280-d embedding), eight mood heads and bliss features. Then a second pass: MAEST embeddings for similarity. Runs on tract (CPU); the client for the graphics-card helper lives here too. | `pipeline`, `resample`, `mel`, `effnet`, `maest`, `models`, `gpu` |
| `vinile-gpu-protocol` | The frames exchanged over the helper's stdin/stdout. | `lib.rs` |
| `vinile-gpu` | A separate binary that runs EffNet and MAEST on the graphics card with burn (Vulkan). The networks are code; the weights are read from the downloaded models at start. | `main`, `effnet`, `maest`, `weights` |
| `vinile-radio` | Pure logic over analysis results: the similarity index (mutual proximity against hubs), radio sessions, mix drawing under diversity rules, and flow ordering. | `index`, `radio`, `mix`, `rng` |
| `vinile-online` | Network code only (blocking `ureq` on worker threads): LRCLIB, artist pictures (MusicBrainz, Deezer, Wikidata/Commons, fanart.tv), and the Last.fm, Libre.fm and ListenBrainz APIs. | `http`, `lrclib`, `images`, `lastfm`, `listenbrainz`, `scrobble` |
| `vinile-sync` | Keeps a phone in step with the computer: both sides, what they say to each other, pairing, the encrypted connection, and finding the phone. No GTK and no Android. See [Sync with a phone](#sync-with-a-phone). | `computer`, `phone`, `wire`, `change`, `apply`, `files`, `progress`; `key`, `secure`, `pair`, `listen`, `find` |
| `vinile-catalog` | The library in memory, as a screen shows it: tracks, albums, artists, genres and playlists that refer to each other by index, their orders, and the search. The desktop and the phone both draw from it; each brings its own kind of picture (`Covers`). | `lib.rs` (`Store`), `search` |
| `vinile` (app) | The GTK application. | see [The app](#the-app) |

## Threads and messages

There is no async runtime. The GTK main loop runs the UI; everything else is a plain thread that reports back over a channel (crossbeam), which the main loop drains:

- **Library:** the start-up scan, then the folder watcher (inotify through `notify`, debounced). Each change is applied to the database in a small batch, and a `LibraryEvent` tells the app.
- **Player:** one control thread owns the queue, the decoders and the transport. It emits `PlayerEvent`s (track changed, position, state, errors, finished playbacks). A separate PipeWire thread owns the stream and its real-time callback, which never locks or allocates.
- **Online:** three workers (lyrics, artist pictures, scrobbling) that share one reply channel.
- **Analysis:** worker threads in the idle CPU class (`SCHED_IDLE`) with idle disk priority, plus the optional `vinile-gpu` process.
- **Short-lived threads** do one-off work and hand the result back to the main loop: starting the graphics-card helper, downloading MAEST, and, through `background::run`, computing Insights, painting and saving cards, writing and reading backups, applying a replacement, reading a track's tags for the info panel, taking a picture you chose. Mixes are quick enough for the main loop (49 in about 60 ms).

SQLite runs in WAL mode with one writer connection and any number of readers, so the UI's reads never wait for a scan.

**Damaged files** must not stop a thread. The scan's per-file step (`Library::scan_one`), the decoder's calls into Symphonia (`decode::guarded`) and each analysis job catch a panic and turn it into an error for that one file. The scan reports the file as unreadable, analysis marks it failed (not retried until the version changes), and playback skips it. Everything else that runs on a thread and is waited for goes through `vinile_library::contained`, which turns a panic into an error: a whole scan (`LibraryEvent::ScanFailed`), a batch from the watcher, `background::run`. Box walkers check every size read from a file against what is left of it. Pictures are decoded with a 16,384 px limit per side (`artwork::decode`/`open`).

## Library

**Scan and reconcile** (`sync`):
- The first scan reads every file with lofty (read-only), always through `tags::open`: it keeps the memory tags take within limits (`id3`, for compressed or very large ID3v2 frames in MP3s). A lenient MP4 reader recovers tags that lofty drops when an atom flagged UTF-8 holds Latin-1 bytes.
- It takes technical details from the codec, stores the embedded covers once per distinct image, and renders them into the artwork cache with their palette colours.
- Later starts compare size, mtime and inode, and read again only what changed.
- The watcher feeds the same code with small batches of changed paths. A file that is still being copied is retried with backoff.
- A folder moved or deleted whole is one event about the folder, so the watcher looks up what is in it and what was (`Library::in_folder`). When the music folder itself goes, that is left to a scan.
- A scan and the watcher can run at the same time. Files are read outside the writer's lock, so what a path's row is gets looked up again when it is written.

**Identity** (`identity`):
- `audio_id` hashes samples of the file's audio region only (after the ID3v2 tag or FLAC metadata, before trailers, or the MP4 `mdat` box), plus the exact duration.
- Re-tagging and renaming don't change it. It keys the analysis results, and lets a renamed or moved file keep its track id, plays and likes.
- A deleted file's track is marked *missing* rather than dropped, so putting the file back restores it.

**Modelling** (`model`):
- Artists come from the `ARTISTS` tag when present, otherwise from `ARTIST` split on `;`. Featured artists are split on ` feat. `, ` feat `, ` ft. ` and ` featuring `.
- Albums are keyed by normalised title and album artist (the track artist when there is none); compilations group by title.
- The year shown for an album comes from `store::album_year` in the app.

**Replaced files** (`replace`):
- When a track's file goes missing and a new file of the same song arrives, the track takes over the new file (path, audio id, format, tags, cover). Anything the new file had on its own (plays, a like, playlist entries…) moves to the track.
- Sure matches are applied inside the scan's own transaction. Weaker ones are stored as suggestions.
- Every replacement is logged, which makes Undo possible and lets older backups still match.

**Playlists** (`edit`, with `vinile-playlists`):
- Every edit re-reads the `.m3u8`, applies the change to that fresh copy and writes it atomically, keeping every other line as it was.
- A playlist file renamed by another program is still the same playlist (its cover, its `uid`), also when it was edited as well, as long as the title inside and some of its songs are the same.
- Renames of audio files rewrite the entries that named them, when the setting is on. A playlist that can't be written is left as it is.
- `Library::playlist_files` is held from reading a playlist to writing it back, by edits and repairs alike (they run on different threads). It is taken before the writer connection, never after it.

### Database

`library.db`, migrated with `rusqlite_migration`:

| Version | Adds |
|---|---|
| V1 | `artists`, `genres`, `albums`, `artwork`, `tracks`, `track_artists`, `playlists`, `playlist_entries`: everything derived from the files, which a rescan can rebuild |
| V2 | `play_events`: one row per playback (start, ms heard, context, how it ended, `counted`, `skipped`) |
| V3 | `likes`, `playlist_covers` |
| V4 | `lyrics` (fetched), `lyrics_offsets`, `artist_images`, `scrobbles` |
| V5 | a `service` column on the scrobble queue (Last.fm, Libre.fm, ListenBrainz) |
| V6 | `analysis` (embedding, 400 styles, 8 moods, bliss features; keyed by `audio_id`), `mood_exclusions` |
| V7 | `maest` (MAEST embeddings, keyed by `audio_id`) |
| V8 | `mixes` (each generated playlist for its day or week), `resume` (Continue playing) |
| V9 | `replacements` (the log), `replacement_rejects` ("Not the same") |
| V10 | `duplicate_dismissals` |
| V11 | the play index also covers `started_at` and `counted`, so play counts come from the index alone |
| V12 | `state_changes` (when each like, "not this mood", lyrics timing and Continue playing point last changed, removals included), a `uid` for each playlist that stays through renames, and the paired phones: `devices` (by their public key: what to copy, the last of its changes that is in, which songs it was told of), `device_playlists` (what a phone calls a playlist) and `device_waiting` (changes to songs that aren't here yet) |
| V13 | `devices`: the room a phone has for songs, and how its last sync went, to show while it isn't there |

Play counts, skips and "last played" are always derived from `play_events`. A play is `counted` under the Last.fm rule (a track of at least 30 s, heard for half its length or 4 minutes). It is `skipped` when Next was pressed before 30 s or 20 % of the track, whichever comes first.

### Backup format

One zip, written atomically by `backup`. It holds `manifest.json`, `user_state.json`, `tracks.json` (the identity of every track the state mentions), `ids.json` (what each album, artist, genre and playlist id stands for, so contexts like `radio:artist:7` can move to another library's ids), `settings.json`, `images/`, an optional `playlists/` folder, and an optional `analysis.sqlite`. The full layout is in [design.md](design.md#backup-and-restore).

A restore:
1. Reads the zip. Each entry held in memory is limited to 1 GiB and all of them to 2 GiB together; going past a limit is an error, never a silently shortened entry. The analysis database is copied straight to a temporary file (up to 16 GiB) and merged by column name.
2. Matches tracks by audio id, MusicBrainz id, path (including the replacement log's old ids and paths), then artist + title + duration within 2 s.
3. Shows the preview, then matches again (a scan meanwhile may have changed ids) and merges or replaces.

## Playback

```
queue ─► control thread ─► Decoder (Symphonia, native PCM) ─► PCM ring ─► PipeWire callback ─► device
              ▲                                                  marks / discards
              └──────────── PlayerEvents ◄── audible-track position ◄──┘
```

- **Decoding** (`decode`): integer PCM for lossless files, the decoder's own float for lossy ones; never resampled.
  - Gapless trimming uses the LAME/Xing header for MP3, and `iTunSMPB` or the MP4 edit list (`mp4_gapless`) for AAC.
  - The sample rate of AAC comes from the decoder's own configuration (the MP4 sample entry can't hold 96 kHz).
  - A file with no sample rate or no channels is refused when opened.
- **Transport** (`pcm`): one lock-free byte ring carries consecutive tracks back to back. Side queues carry *marks* (where each track starts) and *discards* (byte ranges to skip). That makes seeks, skips and queue changes instant without locks.
- **Gapless** (`engine`): when the audible track's decoder ends, the next item is opened at once. If its format matches, its audio follows in the same ring; if not, the ring drains and the stream reopens.
  - The queue's "current" item is always the audible one; it advances when the callback crosses into the next track.
  - Prefetches are checked against the track just started (`target_token`), not the one the speakers are still finishing.
- **Output** (`output`):
  - The stream is opened at the file's rate, format and channel count, with `node.rate` and `node.force-rate`, so the graph switches rate even when `allowed-rates` holds only 48 kHz.
  - A monitor watches the sink: its volume, whether that volume is software or hardware, its format, and whether it's a real device or a filter. That feeds the bit-perfect verdict.
  - Volume goes to the device (its active Route, or the node's Props), the way GNOME does it. That needs write rights on the card or node: each object's permissions for Vinile come with it from the registry, and the bar's slider is greyed out without them (`SinkInfo::volume_control`).
  - In a Flatpak (`/.flatpak-info`), PipeWire's session manager gives an app only read rights unless its connection says `media.category = Manager`, so Vinile says that there.
- **Queue** (`queue`): one list with a moving position, a context kept in its original order, queued items, repeat modes, an optional context to carry on with (Autoplay's radio), and a session log. Pure logic, unit-tested.

The app's `player.rs` turns `PlayerEvent`s into the bar, panels, play history, scrobbles and the saved queue (`playback.json`, written a second after a change and every 10 s while playing).

## Analysis

1. **Models** (`models`): nine files for the first pass (EffNet and eight mood heads, 22 MB) and MAEST (348 MB). They are downloaded from Essentia and each is checked against its SHA-256.
2. **First pass** (`pipeline`):
   - Decode once, down-mix, then resample to 16 kHz exactly as Essentia's `MonoLoader` does (a port of libsamplerate's linear converter) and to 22.05 kHz for bliss.
   - Mel patches → EffNet → styles and embedding → mood heads.
   - At most 15 minutes of a track is analysed.
3. **Second pass:** MAEST over 30 s windows of the same mel bands, for similarity.
4. **The graphics card** (`gpu`, `vinile-gpu`):
   - The helper starts when 20 or more tracks wait, or for any MAEST work.
   - It must match the processor on test patches at start and be fast enough, or it isn't used.
   - Workers keep decoding and send mel patches through the pipe. Any failure redoes the track on the processor and turns the card off, with the reason shown.
   - Tuned kernels are cached in `~/.cache/vinile/gpu`.
5. **Snapshot:** the app builds a `vinile_radio::Index` from the stored results. It uses MAEST once 90 % of analysed tracks have it, EffNet until then, and is rebuilt whenever results or the set of tracks change.

Results are keyed by `audio_id`, so they follow the audio across renames, re-tags and copies, and backups can carry them.

## Radio and mixes

- **Index** (`index`): brute-force search over every analysed track, about a millisecond a query. Similarity is *mutual proximity*: how unusually close two tracks are, measured against each one's usual closeness to everything. This stops a few "hub" tracks from turning up in every list.
- **Radio** (`radio`):
  - The query is 0.6 × the seed plus 0.4 × the recent tracks that weren't skipped.
  - Candidates are the 150 nearest, minus recent plays and queued tracks, under artist and album rules.
  - They are re-ranked by similarity, transition smoothness (tempo, with half and double time matching, and loudness) and mood continuity, then sampled from the top with a temperature.
  - Skips push the query away; likes pull it closer.
- **Mixes** (`mix`, plus the app's `mixes.rs`): drawn under diversity rules, then ordered by flow (a greedy chain, then 2-opt).
  - Each mix is seeded from its id and its day or week, so it comes out the same all day.
  - Mixes are stored in the `mixes` table for their period.

## Online

`vinile-online` holds the network calls. The app's `online.rs` runs them on three workers and stores the results through `vinile-library`.
- **Lyrics:** the file first, then the database cache, then LRCLIB (exact lookup, then search). "Not found" is retried after 14 days.
- **Artist pictures:** MusicBrainz relations → Deezer, a strict Deezer name search, then Wikidata/Commons; fanart.tv backgrounds with a key.
  - Pictures render into the artwork cache like covers.
  - "Not found" is remembered for 30 days.
  - MusicBrainz is held to one request per second.
- **Scrobbling:** a queue per service in the database, sent in batches of up to 50 with back-off. Refusals of the key keep the queue.
- **Secrets** (`secrets.rs`) go to the keyring through `oo7` (Secret Service, or the portal in a sandbox). Without a keyring they go to a 0600 file.

## Sync with a phone

`crates/sync` has both sides; the desktop app uses it in Settings → Phone (`phone`, `pages/settings_phone`). The other side is the app in `android/`, which so far pairs, syncs and shows the library; it doesn't play yet.

**The computer does all the merging.** The phone writes down what is done on it (`change`), sends that list, and gets back a whole library that already includes it. One sync, in order:
1. They compare versions and clocks. The phone sends the changes the computer hasn't had, which are numbered.
2. The computer makes them in its library (`apply`) and answers with the number it got to, saved in the same transaction.
3. It sends a snapshot (`VACUUM INTO`), without the scrobble queue and what it knows of its phones. When nothing changed since the last one, it only says so.
4. The phone puts the snapshot in a folder of its own, makes the changes in it that it doesn't include yet, and only then notes in `phone.db` that this is the library in use.
5. It asks for the songs and pictures it lacks, over up to three connections; each is written under a temporary name and renamed when whole. What isn't wanted any more goes last.

**Cut off anywhere,** both sides stay usable and the next sync goes on from there. A change is made once; a library or a song is there whole or not at all.

**How changes add up:**
- Plays are added, each once (track and start time). They are never scrobbled from the computer.
- Of likes, "not this mood", lyrics timing and Continue playing, the latest wins (`state_changes`), by the computer's clock: the phone's offset is measured at each sync.
- Playlist edits are made in the `.m3u8` as it is at that moment, through `edit`. An edit names songs and their neighbours rather than positions, and says how many copies of a song there should be afterwards, so making it twice changes nothing. A playlist deleted on one side and edited on the other stays.
- Tracks are found again as in a backup (`matching`). A playlist goes by its `uid`; a computer that doesn't know it (a restored library) goes by its file, then by its title.

**Files:** the computer decides. A song that something on the phone deleted is only shown as missing there. When more than 20 songs are gone at once, or the music folder is missing or empty, the phone's library and songs stay as they are until the user says so: a folder that isn't mounted looks the same as one that was emptied. Their yes is for the number they were shown (`agreed`): if more are gone by then, it asks again.

**Who talks to whom:**
- Each device has a pair of Ed25519 keys it made itself (`key`). The public one is its id. The phone keeps its secret one in `phone.db`.
- The computer connects, the phone listens (`listen`): computers often have a firewall. All of it is TLS 1.3 (`secure`, with rustls), and each side takes exactly one key: the other's. They show the bare keys (RFC 7250) rather than certificates, so there is no authority to trust and nothing that expires. Resuming earlier connections is off: both prove their key each time.
- **Pairing** (`pair`): the computer shows a QR code, good for 5 minutes and for one phone. In it are the computer's public key and a key pair made for this once, which the phone uses until it has told its own over that connection. So both know who they talk to from the first byte, and a code that was used is worthless. The computer notes the phone first, so a phone that says it is paired is.
- **Unpairing:** the computer tells the phone if it can. The library and the songs stay on the phone. Paired again, they go on where they were.
- **Finding the phone** (`find`): it announces `_vinile._tcp` (mDNS) with its id, a number that changes each time it wants to sync, and whether its user pressed the button for it (which counts even with "Sync by itself" off). Anyone can claim anything there, so it only says where to knock. The last address is remembered, and one can be typed in.
- That number starts at the time the phone's app was opened, so it is never one the computer has already answered.
- Silence of a minute ends a connection. Who waits for another connection says so now and then.

**In the desktop app** (`phone`):
- One phone at a time; the database could hold more. The computer's secret key is in the keyring as `phone-key` (for a `--data-dir` profile, in its `secrets.json`). Lose it, and the phone has to be paired again.
- A sync runs on a thread of its own, and `Progress` is what the page shows of it and how it is stopped. A stopped or broken sync keeps what arrived. The phone is told when it was stopped, also in the middle of a song: only a lost connection is worth another try there.
- The first sync is always started by hand: it can take long, and the user first chooses what it copies. After that the phone can ask for one (with **Sync by itself** off, only its button does). One that fails is tried again after 5, 30 and 120 s, without a word unless the user started it.
- The network is only searched while a phone is paired or a code is shown, and never in check runs.

**In the app on the phone** (`android/app`, Kotlin; it calls `android/rust`, which wraps `Phone` and `Listener`):
- It is there for the computer while it is on the screen or copies something (`Sync`): it listens on the address the Wi-Fi gives it, moves when that changes, and tells the network through Android's own DNS-SD (`Announcer`). Opening the app is what asks for a sync. Nothing runs in the background besides: some phones freeze apps that aren't on the screen, whatever they booked.
- While songs are copied, a foreground service with a notification keeps the phone and its Wi-Fi awake (`CopyService`), also with the screen off. A connection that broke off is tried again after 5 seconds, 30 seconds and 2 minutes, unless the computer's user stopped the sync.
- After being paired it waits for the first sync, which starts on the computer once the user chose what to copy.
- Its data is kept out of Android's backups: the secret key is in it.
- **Its library** comes from `vinile-catalog` in one piece (`android/rust/src/shelf.rs`, `Books`), and is read again after each sync and each playlist edit: a fifth of a second for 3,000 tracks. Kotlin keeps it (`Music`), and the screens (`ui/`) refer to things by id, so an open page outlives a sync.
- What the user does there (likes, playlists) is made in the phone's library at once and goes to the computer with the next sync. Songs that are only on the computer are dimmed; one that something else deleted says so, and a press has it copied again.
- Each tab at the bottom keeps the pages opened from it (`Nav`). Unpaired, the library stays.

**Known limit:** if the computer crashes in the instant between writing a playlist the phone made and noting that it did, and that playlist is edited or renamed there before the next sync, the phone's version comes in again: a song taken out returns, or there is a second copy. Nothing is lost.

## The app

`crates/app/src`, by area:

| Area | Files |
|---|---|
| Start-up, command line, developer options | `main.rs`; `version.rs` (the version and commit, found by `build.rs`) |
| Hub: window, navigation, the library snapshot, every action (play, like, playlist edits, toasts with Undo) | `app.rs`, `nav.rs`, `store.rs` (the covers for `vinile-catalog`) |
| Pages | `pages/` (`home`, `search`, `recents`, `collections`, `detail`, `explore`, `insights`, `listening` (its Listening tab), `settings`, `settings_analysis`, `settings_backup`, `tabbed`) |
| Page building blocks | `list.rs` (every page is one virtualized `GtkListView`), `hero.rs`, `table.rs` (the track table), `cards.rs`, `chart.rs`, `widgets.rs`, `backdrop.rs` |
| Cards to share | `recap/`: `mod.rs` (what a card says, the dialog, saving), `draw.rs` (the six layouts), `vinyl.rs` (the record's surface, discs, grain, the quiet around the text) |
| Shell | `sidebar.rs`, `bar.rs`, `panels.rs` (info and queue), `lyrics.rs`, `menu.rs`, `dialogs.rs`, `coverview.rs` |
| Playback glue | `player.rs`, `source.rs` (where the title leads), `resume.rs`, `radio.rs`, `mpris.rs` |
| Background features | `background.rs` (work off the main thread), `analysis.rs`, `online.rs`, `mixes.rs`, `backup.rs`, `replacements.rs`, `liked.rs` |
| Look | `style.css`, `palette.rs` (artwork colours in OKLab), `art.rs`, `genres.rs`, `data/icons/` |
| State | `settings.rs` (`settings.json`), `secrets.rs` |
| Checks | `selftest.rs` (`--selftest`, `--playcheck`, `--mixcheck`) |

How pages work:
- **Snapshot.** `vinile-catalog` holds an in-memory copy of the library (tracks, albums, artists, genres, playlists, likes, play stats). It's rebuilt when the library changes, and pages refer to items by index into it.
- **Built fresh.** Every page is rebuilt on navigation, and Back restores the scroll position.
- **Virtualized lists.** A page is one `GtkListView` whose items are fixed widgets (hero, filter, headers), recycled track rows, and recycled rows of cards. Only what's on screen exists, and covers load only for rows near the visible area.
- **Rebuilds in place.** A page rebuilt by an edit stays hidden on top of the old one until it has scrolled to the same rows, then replaces it. That's why adding to a playlist or answering something in Insights doesn't jump.
- **Clicks don't move the page.** GTK scrolls a list to an item that gets the focus, and a tab is one tall item: the first press on a button in it would move the button away from under the pointer. The page holds its place when a click takes the focus (`PageList::stay`); the keyboard still scrolls to what it reaches.
- **Tabbed pages.** Settings and Insights use `pages/tabbed.rs`: a compact header, a row of tabs, and a sticky bar (a window handle) with the title and the same tabs, kept in step.
- **Sidebar.** Changing pages only moves the sidebar's highlight. The sidebar is rebuilt only when the library or the playlists change, so a double-click's second press never lands on a widget that was just replaced.
- **Cards to share** (`recap/`) are made in three steps:
  - The texts are laid out on the main loop.
  - A worker loads the pictures, picks the colour, and paints the record's surface and discs.
  - The main loop puts them together with the window's own renderer, into an image in memory.
- **Cover view** (`coverview.rs`) draws the card itself.
  - Under a 3D transform, GTK 4.24's renderers only draw plain textures reliably (clips, gradients and text go through an offscreen that partial redraws cut short).
  - So every layer is a texture made at the card's size on screen: the cover, the paper, the text drawn into an image, the wear, and the light.
  - Every layer gets the same transform, and the layers are remade when the window settles at a size where they'd look different.

## Files on disk

| Path | Written by |
|---|---|
| `<music>/*.m3u8` | playlist edits, rename repair, the Liked playlist, Save as playlist, restore (missing playlists only) |
| `~/.config/vinile/settings.json` | `settings.rs` (atomic, flushed to disk) |
| `~/.config/vinile/secrets.json` | only without a keyring (mode 600) |
| `~/.local/share/vinile/library.db` | `vinile-library` |
| `~/.local/share/vinile/playback.json` | the saved queue (`player.rs`) |
| `~/.local/share/vinile/models/` | model downloads (checked, then renamed into place) |
| `~/.local/share/vinile/backups/` | Back up now (wherever you choose), weekly backups (`vinile-auto-*`, newest 8 kept) |
| `~/.local/share/vinile/playlist-covers/` | Change cover… |
| `~/.cache/vinile/art/`, `artist-banners/`, `gpu/` | artwork renders, fanart.tv backgrounds, tuned GPU kernels and the MAEST check |

With `--data-dir <dir>`, the three Vinile folders become `<dir>/config`, `<dir>/data` and `<dir>/cache`.
