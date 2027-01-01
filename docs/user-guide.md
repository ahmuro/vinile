# Vinile user guide

How to use Vinile, page by page. For building and running it, see the [README](../README.md).

- [First start](#first-start)
- [The window](#the-window)
- [Finding music](#finding-music)
- [Playing](#playing)
- [Sound: bit-perfect, volume, ReplayGain](#sound-bit-perfect-volume-replaygain)
- [Likes and playlists](#likes-and-playlists)
- [Track info and lyrics](#track-info-and-lyrics)
- [Cover view](#cover-view)
- [Audio analysis, radio and mixes](#audio-analysis-radio-and-mixes)
- [Online: pictures, lyrics, scrobbling](#online-pictures-lyrics-scrobbling)
- [Insights](#insights)
- [Files that change: renames and new versions](#files-that-change-renames-and-new-versions)
- [Backups](#backups)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Without a mouse, and with a screen reader](#without-a-mouse-and-with-a-screen-reader)
- [Settings, tab by tab](#settings-tab-by-tab)
- [Your files and your privacy](#your-files-and-your-privacy)

## First start

The first time, Vinile opens on a **Welcome** page with three short steps. **Skip setup** leaves it at any step, and everything it asks is also in Settings.

1. **Music folder.** The folder your desktop calls *Music* (`XDG_MUSIC_DIR`), with how many tracks it holds, or **Choose another…**. Vinile only reads your music; the only files it writes in that folder are playlists.
2. **Your history.** Vinile reads your music, showing how far it has got. Coming from another computer? **Choose…** a Vinile backup (made in Settings → Backup there). Once your music is read, it shows what the backup holds and how much of it matches your library. Pick what to bring back (its settings, its audio analysis, playlists missing from your folder), then **Restore**. Or **Continue** to start fresh.
3. **Choices.** Audio analysis: on if your backup had it on, marked done for the tracks your backup brought analysis for, and with its download size otherwise. Turning it on shows **Finer similarity (MAEST)**: on unless you turn it off, and you can also turn it off later, once you see how long it takes on your computer. **Keep Liked.m3u8 in step with your likes**, if that playlist is in your music folder. **Back up every week.** And a reminder that scrobbling sign-ins stay on the computer they were made on: sign in again in Settings → Online.

**Done** opens Home. If you close Vinile before finishing, the Welcome page comes back at the next start (from step 2). Analysis and the weekly backups start only once it's done.

Later, to use another folder, choose it in **Settings → Library → Music folder**; the change applies after a restart. For a single run, start Vinile with `--music <folder>`.

The first scan reads every file's tags and covers in the background (a library of about 3,000 tracks takes under 20 seconds). After that, a start only checks what changed, and changes made while Vinile runs show up within a second or two.

## The window

- **Sidebar** (left): Back and Forward, then **Home**, **Search**, **Recents**, **Insights** and **Settings**. Under LIBRARY: **Tracks**, **Albums**, **Artists**, **Genres** and **Explore**. Under PLAYLISTS: your playlists, with buttons to sort them and to make a new one.
- **The page** (middle). Pages start with a header (the *hero*). Once you scroll past it, a slim bar keeps the title and its main buttons at the top (on Recents, its filters). You can drag the window from either. Long pages get a button back to the top.
- **The player bar** (bottom). It shows the cover, the title and artist, and a line with the format and the bit-perfect indicator. A title too long for its space waits a moment, then scrolls slowly round in a loop until its start is back in place. Next to the title are the heart (like) and **⋮** (the track's menu). In the middle are shuffle, previous, play/pause, next and repeat, with the progress bar. On the right are the lyrics, queue and track-info panels, and the device volume.
- **The right panel** opens for Info, Lyrics (both at once, with a split you can drag) or the Queue.

Every track list works the same way:
- Click selects, Ctrl and Shift extend the selection, and a double-click plays.
- The cover's hover button also plays, and pauses the track that is playing.
- Right-click (or ⋮) opens the track menu.
- The **filter** under the header (Ctrl+F) filters only that page.
- Click a column header to sort: ascending, then descending, then the list's own order. Once a list is sorted, a chip beside the filter ("Playlist order", "Album order"…) puts it back.
- Optional columns are Plays, Last played, Date added and Quality. Right-click the column header, or see Settings → General.

## Finding music

- **Home:**
  - In December and January, **See your 2026** (or whichever year it is): that year in Insights, with [cards to share](#cards-to-share).
  - Continue playing: what you left part-way, with its progress.
  - Made for you: Discovery, daily mixes, forgotten favourites.
  - Recently played, moods, your playlists, most played, liked tracks, genre mixes, decades, and recently added.
  - Rows of mixes have **Show all**, which opens Explore.
- **Search** (Ctrl+K): a top result (its Play button pauses it once it plays), then tracks, artists, albums, playlists and genres, as you type. It ignores case and accents and transliterates other scripts: "bjork" finds Björk, "toska" finds Тоска. A typo still finds close matches.
- **Recents:** your listening day by day: what you played from (albums, playlists, artists, genres) and the tracks. Chips filter by kind.
- **Tracks, Albums, Artists, Genres:**
  - Tracks has a **Liked** chip.
  - Albums can be sorted (for example by Recently added).
  - Artists can be limited to **With albums**.
- **Album pages:**
  - The cover (click it for the [cover view](#cover-view)), the album artist, year, track count, length and a quality badge.
  - Buttons: **Play**, **Shuffle**, **Radio** and ⋮.
  - An album with one track in your library also shows more by the artist.
- **Artist pages:** your top tracks (by your plays), albums, the albums the artist appears on, and similar artists in your library (with analysis).
- **Genre pages:** the genre's tracks and top artists, and a genre radio. Each of your genres has its own icon.
- **Playlist pages:** the cover (a mosaic of the first four covers, or your own), the title, count and length. Rows can be reordered by dragging, and entries whose file is missing stay in place, dimmed.

The bar's **title** takes you to whatever is playing from: the album, playlist, artist, genre, mix, search or page, scrolled so the playing row is in the middle. A radio has no page, so its title opens the queue.

## Playing

**The queue** (Ctrl+Shift+Q) is one list in a fixed order with a moving position:

- **Previous:** what played, or what you jumped over, since the current list started. Scroll up to see it.
- **Now playing.**
- **Next in queue:** tracks you added with **Play next** (straight after the current track) or **Add to queue** (after the others you added).
- **Next from <album, playlist…>:** the rest of the list you're playing.
- **Autoplay:** when the list runs out, a radio of it follows (needs analysis; Settings → Playback → Autoplay, on by default).

Next, Previous and double-clicking a row only move the position; nothing is reordered or taken out. Only your own edits change the order: Play next, Add to queue, dragging, removing, Clear and shuffle.
- A track already coming up moves rather than appearing twice.
- Turning shuffle off puts the list back in its own order from the current track.
- Repeat cycles through off, all and one.
- The queue panel has **Save as playlist**, and a history of everything you played.

**Continue playing** (on Home) remembers where you left an album, playlist, artist, genre or mix: the track, the position and whether it was shuffled. Its play button resumes exactly there. Playing that list from the top, or to its end, forgets the point. You can also remove a card from its menu.

Vinile restores the queue at start-up, paused at the same track and second.

**Closing the window** stops playback and quits, unless **Keep playing when the window is closed** is on (Settings → General). Then, while music plays, the window goes and the music plays on:
- Open Vinile again, or use your desktop's media controls, to bring the window back. Their Quit button quits for good.
- Vinile quits by itself once the queue ends.

**The tray icon** comes with it, on desktops that have a tray: Plasma and others, and GNOME with the AppIndicator extension. Its menu shows what plays and has Play/Pause, Previous, Next, Show Vinile and Quit; a click on the icon brings the window back where the desktop allows it (GNOME opens the menu), and a middle click plays or pauses. While the icon shows, closing the window always leaves Vinile open, also when paused or when the queue ends: quit from the icon's menu. If the icon goes away while the window is closed, the window comes back. To do without it, turn off **Show an icon in the tray**, under Keep playing.

There is only ever one Vinile: opening it while it runs brings its window forward. While music plays, Vinile keeps the computer from suspending on its own; the screen can still lock.

**Notify when the track changes** (Settings → General, off by default) shows the new track with its cover, but only while Vinile's window isn't in front.

**What counts as a play:** a track of at least 30 s that played for half its length or 4 minutes (the Last.fm rule). A **skip** is pressing Next before 30 s or 20 % of the track, whichever comes first. Every playback is stored with when, how long and from where. Play counts, skips and "last played" all come from that history.

## Sound: bit-perfect, volume, ReplayGain

Vinile opens each file at its own sample rate and format, and the sound server runs at that rate. You don't need to change PipeWire's configuration for this.

The **bit-perfect indicator** under the title is a dot and a few words. Hover them for the details.
- The dot is green when the device gets exactly the file's samples: the same rate, no resampling, mixing or software volume, and no filter in the way.
- Otherwise the details name the cause, for example another app holding the device at 48 kHz, a filter such as EasyEffects, Bluetooth, channel mixing, or a device with a lower bit depth than the file.

For MP3 and AAC, "bit-perfect" means the decoder's output reaches the device unaltered.

- **Volume:** the slider and the mute button control the **device's** volume, the same one your desktop's volume control moves, so the stream itself is never scaled. If the system doesn't let Vinile change a device's volume, the slider still shows it but is greyed out, and its tooltip says to use the system's volume control.
- **Device:** Settings → Playback → Device. If the chosen device isn't connected, Vinile plays to the system default and says so there.
- **A device going away:** if the output you play to goes away while playing, Vinile pauses at once instead of carrying on from another one, and says why. That covers headphones or speakers unplugged from the computer's jacks, and a USB or Bluetooth device unplugged or switched off. Choosing another output yourself doesn't pause. Outputs that can't sense a plug (S/PDIF) can't report one being pulled out. Settings → Playback → **Pause when the device goes away** (on by default).
- **ReplayGain:** off by default. With Track gain or Album gain on, Vinile applies the files' ReplayGain tags (peak-limited), which means the output is no longer bit-perfect.
- **Gapless:** consecutive tracks join without a gap when they share a sample rate and format. When the rate changes, the device has to switch, so a tiny gap is unavoidable.
- A file that can't be played is skipped, and a note says which one and why.

## Likes and playlists

**Likes:**
- Like with the heart on a row, in the player bar, or with Ctrl+L for the playing track.
- **Tracks → Liked** lists them.
- Unliking shows a note with **Undo**, which brings the like back at its original place.
- **Keep likes as a playlist** (Settings → Library, off by default) also keeps them in `Liked.m3u8` in your music folder, oldest first. Liking or unliking in Vinile updates the file. Adding to it or removing from it (in Vinile or another program) likes or unlikes. Turning it on merges both ways; nothing is lost. If the file disappears, the option turns off and your likes stay.

**Playlists** are your `.m3u8` files in the music folder:
- **New:** the + next to PLAYLISTS, or **Add to playlist → New playlist…** in any track menu.
- **Add tracks:** **Add to playlist ▸** in the track menu, or drag tracks onto a playlist in the sidebar, onto a playlist page, or between rows to insert them there. A note offers **Undo**.
- **Already there?** If the playlist has one of the tracks, Vinile asks before adding: add it anyway, or not. With several tracks it says how many are there already, and you can add all of them or only the new ones. Another copy of the same song counts too: the same audio in another file, or the same artist and title with the same length (within 2 s), unless you marked the two as not duplicates in Insights.
- **Reorder:** drag rows on the playlist page.
- **Remove:** **Remove from playlist** in the track menu. A note offers **Undo**, which puts every line back exactly as it was.
- **Rename…**, **Change cover…** (your own picture, kept in Vinile's data folder) or **Use the track covers**, and **Delete playlist…**, from the playlist's menu. Deleting moves the file to the trash after asking.
- A picture named like the playlist (`<name>.jpg` or `.png`) next to the `.m3u8` is used as its cover. Vinile only reads it.
- **In the sidebar:** sort playlists by name or drag them into your own order (the sort button switches between the two). Click a playlist to open it; double-click to play it from the top.

Every edit re-reads the file first and saves it at once, so changes made in another program are never overwritten. Lines Vinile doesn't understand, and entries whose file is missing, are kept as they are.

**Generated mixes** live inside Vinile. **Save as playlist…** (in a mix's header or card menu) writes a snapshot `.m3u8` named after the mix and the day.

## Track info and lyrics

**Info** (Ctrl+I or ⓘ) shows:
- Every tag in the file, read live and never written.
- What is playing now: the decoded format, gain and gapless trim.
- The file's path and when it was added.
- Your listening: plays, skips, first and last played, and whether you like it.
- With analysis, **SOUND**:
  - Mood chips, at most three. A chip shows when the track clearly has that mood *and* has more of it than three quarters of your library. When none does, the panel says so.
  - Styles.
  - **Similar in your library**: 15 tracks. Double-click plays them; the radio button starts a radio from the track.
- Click a mood chip for **Start <mood> radio** or **Not <mood>**. "Not" takes the track out of that mood's radio and mixes, and the same menu undoes it.

**Lyrics** (Ctrl+Shift+L, or the microphone in the bar):
- Lyrics come from the file first: timed LRC is recognised in any lyrics tag. Otherwise they come from LRCLIB, if online lyrics are on. Fetched lyrics are kept in Vinile's database and never written to your files.
- Timed lyrics highlight the current line and scroll with the music. Click a line to jump there. Scrolling by hand pauses the follow for 4 seconds.
- The panel shows where the lyrics came from, with ±0.5 s timing nudges that are saved per track.

## Cover view

Click the cover in the player bar, or an album page's cover.
- The cover floats on its own colours as a card in perspective, and tilts a little toward the pointer.
- Click the card (or press **F**) to turn it over to a **sleeve back**: paper in the cover's colours, with the title, artist, tracks, year, genre, length, format and credits. The playing track is marked. Click a track to play the album from there.
- When the album changes, the old sleeve slides out and the new one slides in (from the right for Next, from the left for Previous).
- Opened from an album page, the view stays on that album until you play something from its back.
- **Esc**, Close, a click beside the card, the bar's cover, or going to another page closes it.
- With animations turned off in your desktop settings, the card doesn't tilt and turns over at once.

## Audio analysis, radio and mixes

Analysis is **off until you turn it on** (Settings → Analysis → **Analyse my music**).
- **What it downloads:** the analysis models from Essentia (22 MB, each checked before use).
- **The first pass** analyses every track in the background at idle priority. On a fast processor with six threads, 3,000 tracks take about half an hour; with the graphics card, a few minutes.
- **Finer similarity (MAEST),** on by default, adds a second pass with a larger model (348 MB) for better "sounds like" results. It needs the graphics card to be quick; on the processor alone a large library takes many hours, in the background.
  - **How long?** While the first pass runs, Settings → Analysis gives a rough time for the second one on your computer, and then the time it has left.
  - **Turn it off at any moment** with its switch: the track in progress and a download under way stop, what is done is kept, and "sounds like" uses the basic models at once. **Delete MAEST** then frees its 348 MB; turning it on again downloads it again and carries on where it was.
- **Using the graphics card** (on by default) needs the `vinile-gpu` helper and a Vulkan card. It's only used when it gives the same results as the processor, and anything it can't do falls back to the processor, with the reason shown.
- **Settings:** the number of background threads ("Automatic" is half the cores, at most 6), Pause and Resume, the list of files that couldn't be analysed, and **Analyse everything again**.
- **Results follow the audio,** not the file name or tags, so re-tagging or renaming never re-analyses.

**Radio:**
- Start one from a track or selection (**Start radio** in the menu), an album, artist, genre or playlist (the **Radio** button in its header), a mood chip, or "Similar in your library".
- Five tracks are always lined up. Skips steer away, likes steer toward.
- It avoids repeating an artist within five tracks, more than two tracks of an album in twenty, other versions of the same song, and anything played in the last 48 hours.
- Settings → Analysis → Radio → **Advanced** tunes smooth transitions, keeping the mood, and variety.

**Mixes** (Home and Explore):

| Mix | How often it changes | What it is |
|---|---|---|
| Discovery | weekly from Monday, or daily (Settings → General) | 30 tracks you haven't played; with analysis, near what you like |
| Daily mixes 1–6 | daily (need analysis and some history) | clusters of what you play, named by their styles |
| Forgotten favourites | weekly | liked or played 3+ times, not played for 6 months |
| Moods | daily (need analysis) | Happy, Sad, Relaxed, Energetic, Danceable, Acoustic, Electronic |
| Genre mixes, Decades | daily | your favourites in each genre (15+ tracks) or decade, with some of the rest |
| Most played, Recently added | live | all time and the last 30 days; newest files |

A mix stays the same all day (or all week), even across restarts. Each one is ordered so that each track leads into the next, and keeps artists and albums from bunching up.

## Online: pictures, lyrics, scrobbling

All of it is in **Settings → Online**, and each part can be turned off.

**Artist pictures:**
- Looked up as artists come into view, plus a slow background pass for the rest. The sources are MusicBrainz → Deezer, a strict Deezer name search, then Wikidata/Commons.
- An artist without a picture shows their initials in their album's colours.
- Right-click an artist for **Change picture…** (your own file, never replaced) or **Use a picture from the internet**.
- **Wide artist backgrounds** come from fanart.tv with a key (a free personal key works). Vinile checks a pasted key before saving it.

**Lyrics:** **Look up lyrics online** (LRCLIB) and **Prefer synced lyrics from LRCLIB** over plain lyrics in the file.

**Scrobbling** to any combination of these:
- **Last.fm:** your own API key and shared secret (from last.fm/api/account/create; since December 2026 Last.fm gives keys only to Pro subscribers), then **Connect** and approve Vinile in the browser.
- **Libre.fm:** **Connect**. No key is needed.
- **ListenBrainz:** paste your user token from listenbrainz.org/settings.

How scrobbling behaves:
- Only plays that count are scrobbled, when they end. "Now playing" is sent after a track has played for 5 seconds, so tracks you skip through are never announced.
- If you're offline, plays wait in a queue and go out in batches later. A refused key keeps them queued and shows the reason.
- **Leave out romanizations in brackets** (on by default) sends "夜に駆ける (Yoru ni Kakeru)" as "夜に駆ける", so the services recognise it. Versions such as (Live) or (Acoustic) are kept, and your files are not changed.
- **Play counts from your history:** import your Last.fm or Libre.fm history from before your first play in Vinile, matched to your tracks by artist and title. **Remove** takes the import out again.

Keys, secrets and sign-ins are kept in the system keyring. Without a keyring, they go to a private file in Vinile's settings folder.

## Insights

**Insights** (in the sidebar) looks at your whole collection. Every problem it lists opens its album with the track selected. It has five tabs:

- **Collection:**
  - Tracks, albums, artists, album artists, playlists, total time, size on disk, and plays.
  - **The shape of your collection:** albums by release year, owned and played by decade, average album length by decade, artists by how many tracks you have, and the longest album with the longest and shortest tracks.
- **Listening**, for the last 30 days, the last 12 months or all time (in December and January also for the year):
  - Plays, time listened, different songs and artists, top genre, most active day, longest run of days with music, and artists heard for the first time (once your history is long enough to tell).
  - **Top artists** and **Top songs**, ten of each. A click opens the artist, or the song in its album; the Play button plays the top songs in order.
  - Plays by hour and weekday, and your skip rate.
  - Copies of a song (on a single, an album, a best-of) count as one song. Songs whose file is gone still count.
  - Imported plays don't say how long you listened, so each counts as the whole track; they have no skips either.
  - **Save a card…** makes [a picture to share](#cards-to-share).
- **Quality:**
  - Lossless vs lossy (by tracks and by size), formats, sample rates, lossy bitrates and lossless bit depths.
  - **Albums of mixed quality:** albums whose tracks come from different sources, for example a lossy track among lossless ones, clearly different bitrates, or different formats. The odd tracks out are named, and chips filter by kind.
- **Tidying up:**
  - Missing track numbers, year, genre or artwork; no MusicBrainz IDs; no album.
  - **Small covers** (under 600 px).
  - Albums with more than one year; albums split in two (one album title, but the album artist or compilation tag differs).
  - **Probable duplicates**, with **Dismiss** for groups that aren't duplicates.
  - **Files that went missing**, each with **Replaced by…**.
  - Playlist entries without a file.
- **Replaced files:** possible new versions of missing files waiting for your answer, and the recent replacements with **Undo**. When something is waiting, the tab's name says how many ("Replaced files · 2").

Insights only reads; it never changes your files.

### Cards to share

**Save a card…** (Insights → Listening) turns what you listened to into a picture, for the time picked above it. In the preview, choose:

- **What it shows:** a summary, your top 5 artists, or your top 5 songs.
- **Its shape:** vertical (1080 × 1920, for a phone) or square (1080 × 1080).
- **Its colour:** from the picture of your number 1, or the app's accent colour.

**Save image…** writes a PNG wherever you like, except in your music folder: Vinile writes only playlists there. **Copy** puts the picture on the clipboard. Cards are made on your computer, and nothing is sent anywhere.

## Files that change: renames and new versions

- **Renamed or moved files** keep their history. With **Keep playlists working when files are renamed** on (Settings → Library, the default), playlists that name the old path are rewritten to the new one, and a note says which.
- Whole folders can be renamed, moved or deleted too; Vinile follows within a couple of seconds.
- **Deleted files** are kept as *missing* with their history, so putting the file back restores everything.
- **New versions** (an old MP3 replaced by a FLAC): the track carries on with the new file and keeps its plays, like, lyrics timing, playlist places, Continue playing and queue place. Analysis runs again for the new audio.
  - **Sure match** (same MusicBrainz recording, or same artist, title, album and track number, durations within 3 s): done on its own, with a note and **Undo**. It works whether you delete the old file first or copy the new one first, even days apart.
  - **Weaker match**: only suggested. The note's **Review** opens Insights → Replaced files, with **Same song** and **Not the same** (Vinile remembers your answer). Two kinds:
    - The same artist and title, give or take "(Remastered)"-style notes, with durations within 10 s.
    - A **renamed version**: the same artist, durations within 1 s, and titles that share more than half their words ("…a Cup of Coffee or Something" and "…a coffee or something").
  - A missing file is suggested only when it has something to carry over: plays, a like, playlist places, lyrics timing or a mood you marked.
  - **By hand:** **Replaced by…** on a missing file (Insights → Tidying up → Files that went missing) suggests likely tracks, or lets you search.
- When a scan finds new, removed or updated tracks, a note says so ("12 new tracks from In Rainbows added to your library"), and **Show** opens them.

## Backups

**Settings → Backup:**
- **Back up now…** saves one zip wherever you choose. It holds your plays and skips, likes, lyrics timing, "not this mood" choices, dismissed duplicates, Continue playing, the current mixes, custom covers and pictures, and your settings.
  - **Include copies of your playlists:** on by default.
  - **Include analysis results:** about 13 kB a track. It saves hours of analysis on a new computer.
- **Restore from a file…** first shows how many tracks matched and lists those that didn't, with their plays and likes. A backup only holds the tracks with history (played, liked, in a mix, a saved position), so this number is smaller than your library: tracks never played or liked have nothing to restore. Tracks are matched by their audio, MusicBrainz ID, path, or artist + title + duration. Then choose:
  - **Add to what's here:** plays are merged without counting anything twice, and what you already have is kept.
  - **Make it as it was in the backup:** your current state is cleared first.
  - Options: analysis results, settings, and playlists missing from your music folder (written only if missing, never over a file).
  - Before restoring, Vinile saves how things are now ("Before a restore").
- **Back up every week** (on by default) keeps the newest 8 automatic backups in `~/.local/share/vinile/backups/`. **Open folder** shows them, and each has **Restore…**.

Settings that belong to one computer or its accounts are not restored over yours: the music folder, output device, analysis threads and graphics card, scrobbling and Now playing, and the Liked-playlist link. Sign-ins and keys are never in a backup. The live queue, fetched lyrics and artist pictures (they come back from the internet) and unsent scrobbles are not included either.

## Keyboard shortcuts

| Action | Keys |
|---|---|
| Play / pause | Space |
| Next / previous track | Ctrl+→ / Ctrl+← |
| Forward / back 10 s | Shift+→ / Shift+← |
| Like the playing track | Ctrl+L |
| Search | Ctrl+K |
| Filter this page | Ctrl+F |
| Back / forward | Alt+← / Alt+→, or the mouse's back and forward buttons |
| Settings | Ctrl+, |
| Track info / lyrics / queue | Ctrl+I / Ctrl+Shift+L / Ctrl+Shift+Q |
| Keyboard shortcuts | Ctrl+? |
| Cover view: flip / close | F / Esc |
| Leave a text field | Esc |
| Open what has the focus (a card, a page in the sidebar) or play it (a track) | Enter |
| Its menu, as a right-click | Menu key, or Shift+F10 |
| Move a track in a playlist or the queue, or a playlist in the sidebar | Alt+↑ / Alt+↓ |
| Take a track out of the queue | Delete |

Playback keys are ignored while you type in a field; Ctrl+K, Ctrl+F and Ctrl+, always work. Media keys and the desktop's media controls (GNOME, KDE) work through MPRIS.

**Shortcuts in any app** (Settings → General, off by default) work while another app is in front:

| Action | Suggested keys |
|---|---|
| Play / pause | Ctrl+Alt+Space |
| Previous / next track | Ctrl+Alt+Page Up / Ctrl+Alt+Page Down |
| Like or unlike the playing track | none |
| Show Vinile | none |

- When you turn them on, your desktop asks you to confirm the keys or pick others, and remembers them. **Change the keys** opens the desktop's own page for that.
- They need GNOME 48 or later, or KDE Plasma, and an installed Vinile: the desktop gives shortcuts only to apps it knows by their launcher entry. Notifications need that entry too.

## Without a mouse, and with a screen reader

Everything a click does has a key:

- **Tab** and **Shift+Tab** go through the sidebar, the page, then the player bar. The **arrow keys** move up and down a list of tracks, and around the cards: Left and Right along a row (on into the next), Up and Down to the card above or below. Page Up and Page Down move a screenful; **Home** and **End** go to the first and last row or card, Home with the top of the page. Going up, the top of the page comes back by itself as you reach the first rows. Vinile starts with the focus on the sidebar. A white ring shows where the focus is, once you use the keyboard.
- **Enter** does what a click does: it opens a card or a page in the sidebar, plays a track, follows a link (the artist under the playing track, an album's artist), and on a cover opens the cover view. **Space** stays Play/pause everywhere except in text fields, so it doesn't press the button that has the focus: use Enter for that.
- **A track row or a card is one stop** for Tab. What its small buttons do (Like, Track info, Go to album, a card's Play) is in its menu: the **Menu key** or **Shift+F10**, as a right-click. A Continue playing card's menu starts with **Continue**.
- **Alt+↑ / Alt+↓** moves what you would drag: a track in a playlist (shown in its own order, not sorted or filtered), a playlist in the sidebar, an upcoming track in the queue. The focus stays on it.
- **In the queue**, each row is one stop: Enter plays it, Delete takes it out, Alt+↑ / Alt+↓ moves it (past the end of Next in queue, it moves into Next from, and back).
- **The cover view** opens from the player bar's cover (Tab to it, Enter). F turns it over; Esc closes it and puts the focus back where it was.

**Screen readers** (Orca): every control has a name. A card reads its title, then what it is ("Album, Café Tacvba, 2003"); a track row reads its title, artist, album and length, and whether you like it or it is playing; the position slider reads "1:23 of 4:56" and the volume a percent.

## Settings, tab by tab

Once you scroll down, a bar keeps the tabs at the top.

- **General:** Appearance (below); Compact rows (40 px instead of 48); extra columns (Plays, Last played, Date added, Quality); how often Discovery changes (every Monday or every day); Keep playing when the window is closed, with its tray icon, and Notify when the track changes; the keyboard shortcuts, and shortcuts in any app; **About**: the version and the commit it was built from, with a button to copy them (`vinile --version` prints the same).
  - **Accent colour** (Play, the progress bar, the active row): from the artwork of what plays (as Vinile always did), your desktop's accent colour, or one you choose, from ten presets or any other. A colour too dark or too pale to read keeps its hue and is made lighter or darker.
  - **Page headers:** in the artwork's colours, in the accent colour, or neutral.
  - **Background:** near black, pure black (for OLED screens) or dark grey.
- **Playback:** output device and Pause when the device goes away; bit-perfect status with its reasons; ReplayGain (Off, Track gain, Album gain) and how many tracks have the tags; **Autoplay**.
- **Library:**
  - The music folder (applies after a restart).
  - The last scan, with **Scan now**, **Re-read all tags**, and files that couldn't be read.
  - **Ignored files:** patterns with `*` and `?`. A pattern without `/` matches file names (`*.live.flac`); one with `/` matches the path inside the music folder (`Podcasts/*`). Ignored files are hidden, and their history is kept.
  - **Keep playlists working when files are renamed** and **Keep likes as a playlist**.
- **Analysis:** Analyse my music, progress, background threads, Use the graphics card, Finer similarity (MAEST), the models and their licence, files that couldn't be analysed, Analyse everything again, and Radio → Advanced.
- **Online:** artist pictures (with Look again), fanart.tv key, lyrics, scrobbling (Send plays, Show what is playing, Leave out romanizations), each service's sign-in, and history import.
- **Phone:** pairs Vinile with Vinile for Android, which isn't out yet, over your own network.
  - **Pair a phone…** shows a code to scan with the phone.
  - **Music on the phone:** the whole library, or your liked songs and the playlists, artists and albums you choose, with the room they take. What you leave out is deleted from the phone, never from this computer.
  - **Sync now**, and **Sync by itself** when the phone asks. What you play, like and change on the phone comes back.
  - When more than 20 songs are gone from your music folder at once, it asks before deleting them on the phone.
- **Backup:** described [above](#backups).

## Your files and your privacy

- Vinile only ever *reads* your audio files. The only files it creates, changes or removes in your music folder are `.m3u8` playlists: yours, the likes playlist if you turn it on, and saved mixes.
- Everything else (plays, likes, lyrics, pictures, analysis) stays in `~/.local/share/vinile`, `~/.cache/vinile` and `~/.config/vinile`.
- Vinile was called Sonance until 2026-12-12. On its first start it renames the `sonance` folders to `vinile` (when the new ones don't exist yet) and moves its sign-ins in the keyring to the new name. Backups made under the old name restore as before.
- **What goes online:**
  - Artist and track names for pictures and lyrics, and your plays to the scrobbling services you connect. Each can be turned off.
  - The analysis models are downloaded once from Essentia's site.
  - Requests identify Vinile by its name, version and project address, never you. MusicBrainz is asked at most once per second.
