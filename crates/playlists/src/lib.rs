//! Extended-M3U playlists (`.m3u8` / `.m3u`) as the user's files define them.
//!
//! The files in the music folder are the source of truth, so this module is built around
//! *preservation*: parsing and re-serialising an unchanged playlist reproduces it byte for byte
//! (BOM, line endings, final newline, unknown directives, comments, blank lines, entries that
//! cannot be resolved). Edits operate on whole entries, so the directives that belong to an entry
//! (`#EXTINF`, `#EXTART`, `#EXTALB`, anything unknown) travel with it.

use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    Lf,
    CrLf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    /// Legacy `.m3u` written in Latin-1 / Windows-1252 (decoded byte → char).
    Latin1,
}

/// One playlist entry: the `#` lines that precede it plus its location line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub directives: Vec<String>,
    pub location: String,
}

impl Entry {
    /// Duration and display text from `#EXTINF:<secs>,<text>`, if present.
    pub fn extinf(&self) -> Option<(Option<i64>, &str)> {
        self.directives.iter().find_map(|d| {
            let rest = d.strip_prefix("#EXTINF:")?;
            let (secs, text) = rest.split_once(',').unwrap_or((rest, ""));
            let secs = secs.split_whitespace().next().and_then(|s| s.parse::<f64>().ok()).map(|s| s.round() as i64);
            Some((secs, text))
        })
    }

    fn directive_value(&self, key: &str) -> Option<&str> {
        self.directives.iter().find_map(|d| d.strip_prefix(key))
    }

    pub fn ext_artist(&self) -> Option<&str> {
        self.directive_value("#EXTART:")
    }

    pub fn ext_album(&self) -> Option<&str> {
        self.directive_value("#EXTALB:")
    }
}

/// Which optional per-entry directives a file uses, so new entries match the existing style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryStyle {
    pub extinf: bool,
    pub ext_artist: bool,
    pub ext_album: bool,
}

impl Default for EntryStyle {
    /// Style for new playlists (matches the user's existing files).
    fn default() -> Self {
        EntryStyle { extinf: true, ext_artist: true, ext_album: true }
    }
}

/// Metadata used to write a new entry.
#[derive(Debug, Clone)]
pub struct EntryInfo<'a> {
    pub location: String,
    pub artist: &'a str,
    pub album: &'a str,
    pub title: &'a str,
    pub duration_secs: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    bom: bool,
    eol: Eol,
    final_newline: bool,
    encoding: Encoding,
    /// Lines before the first entry's own directives (`#EXTM3U`, `#PLAYLIST:…`, …).
    pub header: Vec<String>,
    pub entries: Vec<Entry>,
    /// `#`/blank lines after the last location line.
    pub trailer: Vec<String>,
}

/// Directives that describe the whole playlist rather than the next entry.
fn is_header_directive(line: &str) -> bool {
    let l = line.trim_start();
    l == "#EXTM3U"
        || l.starts_with("#EXTM3U ")
        || l.starts_with("#PLAYLIST:")
        || l.starts_with("#EXTENC:")
        || l.starts_with("#EXTALBUMARTURL:")
}

impl Playlist {
    pub fn new(title: Option<&str>) -> Self {
        let mut header = vec!["#EXTM3U".to_string()];
        if let Some(t) = title {
            header.push(format!("#PLAYLIST:{t}"));
        }
        Playlist {
            bom: false,
            eol: Eol::Lf,
            final_newline: true,
            encoding: Encoding::Utf8,
            header,
            entries: Vec::new(),
            trailer: Vec::new(),
        }
    }

    pub fn parse(bytes: &[u8]) -> Self {
        let (bom, body) = match bytes.strip_prefix(b"\xEF\xBB\xBF") {
            Some(rest) => (true, rest),
            None => (false, bytes),
        };
        let (text, encoding) = match std::str::from_utf8(body) {
            Ok(s) => (s.to_string(), Encoding::Utf8),
            Err(_) => (body.iter().map(|&b| b as char).collect(), Encoding::Latin1),
        };
        let eol = if text.contains("\r\n") { Eol::CrLf } else { Eol::Lf };
        let final_newline = text.ends_with('\n');
        let sep = if eol == Eol::CrLf { "\r\n" } else { "\n" };
        let mut lines: Vec<&str> = text.split(sep).collect();
        if final_newline {
            lines.pop(); // the empty string after the last separator
        }

        let mut header = Vec::new();
        let mut entries = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        for line in lines {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                pending.push(line.to_string());
                continue;
            }
            if entries.is_empty() {
                // Split the lines before the first entry into header and entry directives.
                let cut = pending.iter().rposition(|l| is_header_directive(l)).map(|i| i + 1).unwrap_or(0);
                header = pending.drain(..cut).collect();
            }
            entries.push(Entry { directives: std::mem::take(&mut pending), location: line.to_string() });
        }
        let trailer = if entries.is_empty() {
            // No entries: everything is header.
            header.append(&mut pending);
            Vec::new()
        } else {
            pending
        };
        Playlist { bom, eol, final_newline, encoding, header, entries, trailer }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let sep = if self.eol == Eol::CrLf { "\r\n" } else { "\n" };
        let mut lines: Vec<&str> = Vec::new();
        lines.extend(self.header.iter().map(String::as_str));
        for e in &self.entries {
            lines.extend(e.directives.iter().map(String::as_str));
            lines.push(&e.location);
        }
        lines.extend(self.trailer.iter().map(String::as_str));
        let mut text = lines.join(sep);
        if self.final_newline && !lines.is_empty() {
            text.push_str(sep);
        }
        let mut out = Vec::with_capacity(text.len() + 3);
        if self.bom {
            out.extend_from_slice(b"\xEF\xBB\xBF");
        }
        match self.encoding {
            Encoding::Utf8 => out.extend_from_slice(text.as_bytes()),
            Encoding::Latin1 => out.extend(text.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' })),
        }
        out
    }

    /// `#PLAYLIST:` title, if the file has one.
    pub fn title(&self) -> Option<&str> {
        self.header.iter().find_map(|l| l.trim_start().strip_prefix("#PLAYLIST:")).map(str::trim)
    }

    pub fn set_title(&mut self, title: &str) {
        let line = format!("#PLAYLIST:{title}");
        if let Some(l) = self.header.iter_mut().find(|l| l.trim_start().starts_with("#PLAYLIST:")) {
            *l = line;
        } else {
            let pos = self.header.iter().position(|l| l.trim_start().starts_with("#EXTM3U")).map(|i| i + 1).unwrap_or(0);
            if pos == 0 && !self.header.iter().any(|l| l.trim_start().starts_with("#EXTM3U")) {
                self.header.insert(0, "#EXTM3U".into());
                self.header.insert(1, line);
            } else {
                self.header.insert(pos, line);
            }
        }
    }

    /// The per-entry directive style used by this file (defaults for empty playlists).
    pub fn style(&self) -> EntryStyle {
        if self.entries.is_empty() {
            return EntryStyle::default();
        }
        let any = |p: &str| self.entries.iter().any(|e| e.directives.iter().any(|d| d.starts_with(p)));
        EntryStyle { extinf: any("#EXTINF:"), ext_artist: any("#EXTART:"), ext_album: any("#EXTALB:") }
    }

    /// Build an entry in the given style: `#EXTART`, `#EXTALB`, `#EXTINF:<secs>,<Artist> - <Title>`.
    pub fn make_entry(style: EntryStyle, info: &EntryInfo) -> Entry {
        let mut directives = Vec::new();
        if style.ext_artist && !info.artist.is_empty() {
            directives.push(format!("#EXTART:{}", one_line(info.artist)));
        }
        if style.ext_album && !info.album.is_empty() {
            directives.push(format!("#EXTALB:{}", one_line(info.album)));
        }
        if style.extinf {
            let text = if info.artist.is_empty() {
                one_line(info.title)
            } else {
                format!("{} - {}", one_line(info.artist), one_line(info.title))
            };
            directives.push(format!("#EXTINF:{},{}", info.duration_secs.round() as i64, text));
        }
        Entry { directives, location: info.location.clone() }
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

/// A new, empty, hidden file in `dir` to write something into before renaming it into place.
/// Its name is its own, so two threads writing the same target can't write into one another's
/// file. It is short, whatever the target is called: a suffix on a name already as long as the
/// filesystem allows would not fit.
pub fn temp_file(dir: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    loop {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = dir.join(format!(".vinile-tmp-{}-{n}", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => return Ok((path, f)),
            // Left by a run that was cut off (process ids come round again).
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
}

/// Replace a file atomically: write a hidden temp file in the same folder, fsync it, rename it
/// over the original, then fsync the folder. Readers (and sync tools) only ever see the old or
/// the new complete file. Used for playlists, and for the app's own files too.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let (tmp, mut f) = temp_file(dir)?;
    let write = || -> std::io::Result<()> {
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        // Keep the original's permissions.
        if let Ok(meta) = std::fs::metadata(path) {
            let _ = std::fs::set_permissions(&tmp, meta.permissions());
        }
        std::fs::rename(&tmp, path)
    };
    if let Err(e) = write() {
        // Nothing half-written is left next to the playlist (a full disk, say).
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Resolve an entry location to a filesystem path: relative paths are relative to the
/// playlist's folder; `file://` URIs are percent-decoded; Windows separators are accepted.
pub fn resolve_location(location: &str, playlist_dir: &Path) -> Option<PathBuf> {
    let loc = location.trim();
    if loc.is_empty() {
        return None;
    }
    let raw = if let Some(rest) = loc.strip_prefix("file://") {
        // file:///abs/path or file://localhost/abs/path
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        percent_decode(rest)?
    } else if loc.contains("://") {
        return None; // streams and other schemes are not local files
    } else {
        loc.to_string()
    };
    let raw = if raw.contains('\\') && !Path::new(&raw).exists() { raw.replace('\\', "/") } else { raw };
    let p = Path::new(&raw);
    let joined = if p.is_absolute() { p.to_path_buf() } else { playlist_dir.join(p) };
    Some(normalize(&joined))
}

/// Location to write for `target`: relative to the playlist folder when it is inside it
/// (that is how the user's files are written), otherwise absolute.
pub fn location_for(target: &Path, playlist_dir: &Path) -> String {
    match target.strip_prefix(playlist_dir) {
        Ok(rel) => rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"),
        Err(_) => target.to_string_lossy().into_owned(),
    }
}

/// Lexical normalisation (`a/./b/../c` → `a/c`) without touching the filesystem.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER_STYLE: &str = "#EXTM3U\n#PLAYLIST:Select\n#EXTART:Tame Impala\n#EXTALB:Lonerism\n#EXTINF:211,Tame Impala - Elephant\nTame_Impala_-_Elephant.mp3\n#EXTART:De La Soul; Little Dragon\n#EXTALB:and the Anonymous Nobody...\n#EXTINF:334,De La Soul; Little Dragon - Drawn\nDe_La_Soul_-_Drawn.mp3\n";

    #[test]
    fn roundtrip_user_style() {
        let p = Playlist::parse(USER_STYLE.as_bytes());
        assert_eq!(p.to_bytes(), USER_STYLE.as_bytes());
        assert_eq!(p.title(), Some("Select"));
        assert_eq!(p.header, vec!["#EXTM3U", "#PLAYLIST:Select"]);
        assert_eq!(p.entries.len(), 2);
        assert_eq!(p.entries[1].ext_artist(), Some("De La Soul; Little Dragon"));
        assert_eq!(p.entries[0].extinf(), Some((Some(211), "Tame Impala - Elephant")));
        assert_eq!(p.style(), EntryStyle { extinf: true, ext_artist: true, ext_album: true });
    }

    #[test]
    fn roundtrip_variants() {
        let cases: &[&[u8]] = &[
            b"\xEF\xBB\xBF#EXTM3U\r\n#EXTINF:10,A - B\r\na.flac\r\n",          // BOM + CRLF
            b"#EXTM3U\n#EXTINF:10,A - B\na.flac",                                  // no final newline
            b"#EXTM3U\n# a comment\n\n#EXTVLCOPT:x=1\n#EXTINF:-1,x\nb.mp3\n\n#end\n", // unknown/blank/trailer
            b"plain.mp3\nother.mp3\n",                                             // no directives
            b"#EXTM3U\n#PLAYLIST:Empty\n",                                         // header only
            b"",                                                                    // empty file
            b"#EXTM3U\n#EXTINF:5,Caf\xe9\ncaf\xe9.mp3\n",                          // Latin-1 .m3u
        ];
        for c in cases {
            let p = Playlist::parse(c);
            assert_eq!(&p.to_bytes(), c, "roundtrip of {:?}", String::from_utf8_lossy(c));
        }
    }

    #[test]
    fn entries_move_with_their_directives() {
        let mut p = Playlist::parse(USER_STYLE.as_bytes());
        p.entries.swap(0, 1);
        let out = String::from_utf8(p.to_bytes()).unwrap();
        assert!(out.starts_with("#EXTM3U\n#PLAYLIST:Select\n#EXTART:De La Soul; Little Dragon\n"));
        assert!(out.ends_with("#EXTINF:211,Tame Impala - Elephant\nTame_Impala_-_Elephant.mp3\n"));
    }

    #[test]
    fn new_entries_follow_file_style() {
        let p = Playlist::parse(b"#EXTM3U\n#EXTINF:1,a\na.mp3\n");
        let e = Playlist::make_entry(
            p.style(),
            &EntryInfo { location: "x.flac".into(), artist: "Can", album: "Delay 1968", title: "Thief", duration_secs: 303.4 },
        );
        assert_eq!(e.directives, vec!["#EXTINF:303,Can - Thief"]);
        let e = Playlist::make_entry(
            EntryStyle::default(),
            &EntryInfo { location: "x.flac".into(), artist: "Can", album: "Delay 1968", title: "Thief", duration_secs: 303.4 },
        );
        assert_eq!(e.directives, vec!["#EXTART:Can", "#EXTALB:Delay 1968", "#EXTINF:303,Can - Thief"]);
    }

    #[test]
    fn title_set_and_insert() {
        let mut p = Playlist::parse(USER_STYLE.as_bytes());
        p.set_title("Best");
        assert_eq!(p.title(), Some("Best"));
        let mut q = Playlist::parse(b"#EXTM3U\na.mp3\n");
        q.set_title("New");
        assert_eq!(String::from_utf8(q.to_bytes()).unwrap(), "#EXTM3U\n#PLAYLIST:New\na.mp3\n");
        let n = Playlist::new(Some("Fresh"));
        assert_eq!(String::from_utf8(n.to_bytes()).unwrap(), "#EXTM3U\n#PLAYLIST:Fresh\n");
    }

    #[test]
    fn locations() {
        let dir = Path::new("/music");
        assert_eq!(resolve_location("a b.mp3", dir).unwrap(), PathBuf::from("/music/a b.mp3"));
        assert_eq!(resolve_location("sub/../c.flac", dir).unwrap(), PathBuf::from("/music/c.flac"));
        assert_eq!(resolve_location("/abs/x.mp3", dir).unwrap(), PathBuf::from("/abs/x.mp3"));
        assert_eq!(
            resolve_location("file:///music/Bj%C3%B6rk%20-%20x.mp3", dir).unwrap(),
            PathBuf::from("/music/Björk - x.mp3")
        );
        assert_eq!(resolve_location("http://stream/x", dir), None);
        assert_eq!(location_for(Path::new("/music/Тоска.m4a"), dir), "Тоска.m4a");
        assert_eq!(location_for(Path::new("/elsewhere/x.mp3"), dir), "/elsewhere/x.mp3");
    }

    /// Byte-exact round trip of the real playlists in the music folder (read-only):
    /// `VINILE_MUSIC_DIR`, or the desktop's Music folder (`xdg-user-dir MUSIC`).
    /// Run with `cargo test -p vinile-playlists -- --ignored`.
    #[test]
    #[ignore]
    fn roundtrip_real_music_folder() {
        let dir = std::env::var("VINILE_MUSIC_DIR").ok().or_else(|| {
            let out = std::process::Command::new("xdg-user-dir").arg("MUSIC").output().ok()?;
            let dir = String::from_utf8(out.stdout).ok()?.trim().to_string();
            (out.status.success() && !dir.is_empty()).then_some(dir)
        });
        let dir = dir.expect("set VINILE_MUSIC_DIR, or have xdg-user-dir find the Music folder");
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if matches!(p.extension().and_then(|e| e.to_str()), Some("m3u8" | "m3u")) {
                let bytes = std::fs::read(&p).unwrap();
                let pl = Playlist::parse(&bytes);
                assert_eq!(pl.to_bytes(), bytes, "{}", p.display());
                println!("{}: {} entries, title {:?}", p.display(), pl.entries.len(), pl.title());
                n += 1;
            }
        }
        assert!(n > 0);
    }

    /// A folder of this test's own, removed at the end.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let d = std::env::temp_dir().join(format!("vinile-playlists-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Scratch(d)
        }

        fn names(&self) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            v.sort();
            v
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn writers_at_once_leave_one_whole_file() {
        let d = Scratch::new("at-once");
        let p = d.0.join("a.m3u8");
        // Each writes its own letter, at its own length: any mix of two shows.
        std::thread::scope(|s| {
            for w in 0..8u8 {
                let p = &p;
                s.spawn(move || {
                    for _ in 0..25 {
                        write_atomic(p, &vec![b'a' + w; 40_000 + w as usize * 10_000]).unwrap();
                        let got = std::fs::read(p).unwrap();
                        assert!(got.iter().all(|b| *b == got[0]) && got.len() == 40_000 + (got[0] - b'a') as usize * 10_000);
                    }
                });
            }
        });
        assert_eq!(d.names(), ["a.m3u8"]);
    }

    #[test]
    fn writing_keeps_permissions_takes_long_names_and_cleans_up() {
        use std::os::unix::fs::PermissionsExt;
        let d = Scratch::new("write");
        // As long as a file name may be.
        let p = d.0.join(format!("{}.m3u8", "n".repeat(250)));
        write_atomic(&p, b"one").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o640);
        // A write that can't be finished (a folder is in the way) leaves nothing behind.
        std::fs::create_dir(d.0.join("folder.m3u8")).unwrap();
        assert!(write_atomic(&d.0.join("folder.m3u8"), b"x").is_err());
        assert_eq!(d.names().len(), 2);
    }
}
