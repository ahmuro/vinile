//! ID3v2 tags lofty can't be given as they are.
//!
//! A frame of the tag can be compressed: a file of 200 KB can hold a "cover" of 200 MB, and one
//! of a few MB more than fits in memory. lofty inflates frames without a limit, so it is built
//! without that part (`default-features = false` in `Cargo.toml`: don't turn it back on), and
//! refuses a tag with a compressed frame in it. It also reads a frame of any size at the start
//! of an MP3, where in the other formats 16 MB is the most it takes.
//!
//! Neither is a reason to leave the song out. [`Plain`] is the same file with its leading ID3v2
//! tags written anew in memory: compressed frames inflated, up to the same 16 MB, and frames
//! over it left out. Few files need it, and the rest never get here. Read-only, like
//! everything else touching audio files.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use flate2::read::ZlibDecoder;
use lofty::id3::v2::util::synchsafe::UnsynchronizedStream;

/// The most one frame may hold (what lofty allows one item in the other formats).
const MAX_FRAME: u64 = 16 << 20;
/// And all the frames of a file together, those inflated for nothing included.
const MAX_TAGS: u64 = 64 << 20;

/// The header of an ID3v2 tag.
struct Header {
    version: u8,
    flags: u8,
    /// Where its frames start and end, and where what follows the tag does.
    body: u64,
    body_end: u64,
    end: u64,
}

impl Header {
    fn read_at(f: &mut (impl Read + Seek), pos: u64) -> io::Result<Option<Header>> {
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 10];
        match f.read_exact(&mut h) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            r => r?,
        }
        if &h[..3] != b"ID3" || !(2..=4).contains(&h[3]) {
            return Ok(None);
        }
        let (version, flags) = (h[3], h[5]);
        let body = pos + 10;
        let body_end = body + synchsafe(&h[6..10]) as u64;
        let footer = version == 4 && flags & 0x10 != 0;
        Ok(Some(Header { version, flags, body, body_end, end: body_end + if footer { 10 } else { 0 } }))
    }
}

/// Do the ID3v2 tags the file starts with take more, together, than any one frame may?
pub fn is_oversized(path: &Path) -> io::Result<bool> {
    let mut f = File::open(path)?;
    let mut pos = 0;
    while let Some(h) = Header::read_at(&mut f, pos)? {
        pos = h.end;
        if pos > MAX_FRAME {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A file with its leading ID3v2 tags replaced by plain ones.
pub struct Plain {
    tags: Vec<u8>,
    file: File,
    /// Where the rest of the file starts, in the file, and its length.
    rest: u64,
    rest_len: u64,
    pos: u64,
}

impl Plain {
    /// `None` when the file doesn't start with an ID3v2 tag.
    pub fn open(path: &Path) -> io::Result<Option<BufReader<Plain>>> {
        let mut f = BufReader::new(File::open(path)?);
        let (mut tags, mut pos, mut room) = (Vec::new(), 0, MAX_TAGS);
        while let Some(h) = Header::read_at(&mut f, pos)? {
            f.seek(SeekFrom::Start(h.body))?;
            let left_out = rewrite(&mut f, &h, &mut tags, &mut room)?;
            if !left_out.is_empty() {
                tracing::warn!("{}: left out of its tags, too large or damaged: {}", path.display(), left_out.join(", "));
            }
            pos = h.end;
        }
        if pos == 0 {
            return Ok(None);
        }
        let file = f.into_inner();
        let rest_len = file.metadata()?.len().saturating_sub(pos);
        Ok(Some(BufReader::new(Plain { tags, file, rest: pos, rest_len, pos: 0 })))
    }
}

/// Write the tag again at the end of `out`, taking what it holds from `room`. Returns the names
/// of the frames left out.
fn rewrite(f: &mut impl Read, h: &Header, out: &mut Vec<u8>, room: &mut u64) -> io::Result<Vec<String>> {
    let raw = f.take(h.body_end - h.body);
    // "Unsynchronised": a zero after every 0xFF, so nothing looks like audio. Up to 2.3 it goes
    // over the whole tag, sizes included; in 2.4 over the content of each frame.
    let whole = h.flags & 0x80 != 0 && h.version < 4;
    let mut body: Box<dyn Read + '_> = if whole { Box::new(UnsynchronizedStream::new(raw)) } else { Box::new(raw) };
    if h.flags & 0x40 != 0 && h.version > 2 {
        let mut size = [0u8; 4];
        body.read_exact(&mut size)?;
        let n = if h.version == 3 { u32::from_be_bytes(size) } else { synchsafe(&size).saturating_sub(4) };
        io::copy(&mut body.by_ref().take(n as u64), &mut io::sink())?;
    }

    let start = out.len();
    out.extend([b'I', b'D', b'3', h.version, 0, 0, 0, 0, 0, 0]);
    let mut left_out = Vec::new();
    loop {
        let mut head = [0u8; 10];
        let head = &mut head[..if h.version == 2 { 6 } else { 10 }];
        if body.read_exact(head).is_err() || head[0] == 0 {
            break; // the end, or padding
        }
        let frame = Frame::new(head, h);
        let name = String::from_utf8_lossy(&head[..if h.version == 2 { 3 } else { 4 }]).into_owned();
        let mut content = body.by_ref().take(frame.size as u64);
        // Chapters hold frames of their own, which can be compressed too. Vinile has no use
        // for them.
        let chapter = matches!(name.as_str(), "CHAP" | "CTOC");
        let kept = if chapter { None } else { frame.content(&mut content, room) };
        // Whatever was read of it, the next one starts after it.
        io::copy(&mut content, &mut io::sink())?;
        match kept {
            Some(c) => {
                frame.write_header(head, c.len() as u32);
                out.extend_from_slice(head);
                out.extend(c);
            }
            None if chapter => {}
            None => left_out.push(name),
        }
    }
    let len = (out.len() - start - 10) as u32;
    out[start + 6..start + 10].copy_from_slice(&to_synchsafe(len));
    Ok(left_out)
}

/// What a frame's header says about its content.
struct Frame {
    version: u8,
    size: u32,
    compressed: bool,
    encrypted: bool,
    grouped: bool,
    unsynchronised: bool,
}

impl Frame {
    fn new(head: &[u8], h: &Header) -> Frame {
        let flag = |v3: u8, v4: u8| match h.version {
            3 => head[9] & v3 != 0,
            4 => head[9] & v4 != 0,
            _ => false,
        };
        Frame {
            version: h.version,
            size: match h.version {
                2 => u32::from_be_bytes([0, head[3], head[4], head[5]]),
                3 => u32::from_be_bytes([head[4], head[5], head[6], head[7]]),
                _ => synchsafe(&head[4..8]),
            },
            compressed: flag(0x80, 0x08),
            encrypted: flag(0x40, 0x04),
            grouped: flag(0x20, 0x40),
            unsynchronised: h.version == 4 && (h.flags & 0x80 != 0 || flag(0, 0x02)),
        }
    }

    /// The content to write, inflated if it was compressed. `None` for one that is too large,
    /// damaged, or encrypted (there is no key).
    fn content(&self, r: &mut impl Read, room: &mut u64) -> Option<Vec<u8>> {
        let most = MAX_FRAME.min(*room);
        if self.encrypted || (self.size as u64 > most && !self.compressed) {
            return None;
        }
        let mut c = Vec::new();
        if !self.compressed {
            r.read_to_end(&mut c).ok()?;
            *room -= c.len() as u64;
            return (c.len() == self.size as usize).then_some(c);
        }
        // Before the content: its inflated size (not to be trusted), and its group.
        r.read_exact(&mut [0u8; 5][..if self.grouped { 5 } else { 4 }]).ok()?;
        let r: Box<dyn Read + '_> = if self.unsynchronised { Box::new(UnsynchronizedStream::new(r)) } else { Box::new(r) };
        let went = ZlibDecoder::new(r).take(most + 1).read_to_end(&mut c);
        let len = c.len() as u64;
        *room -= len.min(most);
        (went.is_ok() && len <= most).then_some(c)
    }

    /// Change `head` to say how the content is now.
    fn write_header(&self, head: &mut [u8], len: u32) {
        match self.version {
            2 => return, // never compressed: as it was
            3 => head[4..8].copy_from_slice(&len.to_be_bytes()),
            _ => head[4..8].copy_from_slice(&to_synchsafe(len)),
        }
        if self.compressed {
            head[9] = 0;
        } else if self.unsynchronised {
            head[9] |= 0x02; // the tag's own flag is gone
        }
    }
}

/// Four bytes of seven bits each.
fn synchsafe(b: &[u8]) -> u32 {
    b[..4].iter().fold(0, |n, x| n << 7 | (x & 0x7f) as u32)
}

fn to_synchsafe(n: u32) -> [u8; 4] {
    [21, 14, 7, 0].map(|s| (n >> s & 0x7f) as u8)
}

impl Read for Plain {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let tags = self.tags.len() as u64;
        let n = if self.pos < tags {
            (&self.tags[self.pos as usize..]).read(buf)?
        } else {
            self.file.seek(SeekFrom::Start(self.rest + (self.pos - tags)))?;
            self.file.read(buf)?
        };
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Plain {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (from, by) = match to {
            SeekFrom::Start(n) => (n, 0),
            SeekFrom::Current(n) => (self.pos, n),
            SeekFrom::End(n) => (self.tags.len() as u64 + self.rest_len, n),
        };
        self.pos = from.checked_add_signed(by).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tags;
    use std::io::Write;

    /// Half a second of (silent) MP3.
    fn audio() -> Vec<u8> {
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x64]);
        frame.repeat(20)
    }

    fn zlib(b: &[u8]) -> Vec<u8> {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(b).unwrap();
        z.finish().unwrap()
    }

    /// A zero after every 0xFF.
    fn unsynchronised(b: &[u8]) -> Vec<u8> {
        b.iter().flat_map(|&x| [x, 0].into_iter().take(if x == 0xff { 2 } else { 1 })).collect()
    }

    fn frame(version: u8, id: &str, flags: u8, content: &[u8]) -> Vec<u8> {
        let len = content.len() as u32;
        let size = if version == 3 { len.to_be_bytes() } else { to_synchsafe(len) };
        [id.as_bytes(), &size, &[0, flags], content].concat()
    }

    fn text(version: u8, id: &str, t: &str) -> Vec<u8> {
        frame(version, id, 0, &[&[0], t.as_bytes()].concat())
    }

    fn picture(image: &[u8]) -> Vec<u8> {
        [b"\x00image/jpeg\x00\x03\x00", image].concat()
    }

    /// A compressed frame: `unsync` as 2.4 does it, on the content.
    fn compressed(version: u8, id: &str, content: &[u8], unsync: bool) -> Vec<u8> {
        let z = zlib(content);
        let z = if unsync { unsynchronised(&z) } else { z };
        let flags = if version == 3 { 0x80 } else { 0x09 | if unsync { 0x02 } else { 0 } };
        frame(version, id, flags, &[&(content.len() as u32).to_be_bytes(), &z[..]].concat())
    }

    fn tag(version: u8, flags: u8, body: &[u8]) -> Vec<u8> {
        [&[b'I', b'D', b'3', version, 0, flags], &to_synchsafe(body.len() as u32)[..], body].concat()
    }

    fn file(dir: &tempfile::TempDir, name: &str, parts: &[&[u8]]) -> std::path::PathBuf {
        let p = dir.path().join(name);
        std::fs::write(&p, parts.concat()).unwrap();
        p
    }

    /// Looks like nothing a compressor knows, with plenty of 0xFF 0x00.
    fn image(len: usize) -> Vec<u8> {
        let mut x = 7u32;
        (0..len)
            .map(|i| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if i % 50 == 0 { 0xff } else if i % 50 == 1 { 0 } else { (x >> 24) as u8 }
            })
            .collect()
    }

    #[test]
    fn compressed_frames_are_read_as_if_they_were_not() {
        let d = tempfile::tempdir().unwrap();
        let cover = image(300_000);
        let plain = file(&d, "plain.mp3", &[&tag(4, 0, &[text(4, "TIT2", "Song"), frame(4, "APIC", 0, &picture(&cover))].concat()), &audio()]);
        let duration = tags::read(&plain).unwrap().duration_ms;
        for (name, version, flags) in [("3", 3, 0), ("3u", 3, 0x80), ("4", 4, 0), ("4u", 4, 0x80)] {
            let u = flags != 0;
            let apic = compressed(version, "APIC", &picture(&cover), u && version == 4);
            // One that isn't compressed has to come through as well, zeros after 0xFF included.
            let note = [&b"note\0"[..], &[0xff, 0, 0xff, 0, 1]].concat();
            let raw = if u && version == 4 { unsynchronised(&note) } else { note };
            let body = [compressed(version, "TIT2", b"\0Song", u && version == 4), frame(version, "PRIV", 0, &raw), apic, text(version, "TPE1", "Someone")].concat();
            let body = if u && version == 3 { unsynchronised(&body) } else { body };
            // The second tag is read too.
            let p = file(&d, &format!("{name}.mp3"), &[&tag(version, flags, &body), &tag(version, 0, &text(version, "TALB", "Album")), &audio()]);
            let m = tags::read(&p).unwrap();
            assert_eq!((m.title.as_str(), m.artist_display.as_str(), m.album.as_deref()), ("Song", "Someone", Some("Album")), "2.{name}");
            assert!(m.cover.as_ref() == Some(&cover), "2.{name}: the cover came out different");
            assert!(tags::cover(&p).as_ref() == Some(&cover));
            assert_eq!(m.duration_ms, duration, "2.{name}");
        }
    }

    #[test]
    fn what_is_too_large_is_left_out_and_the_song_stays() {
        let d = tempfile::tempdir().unwrap();
        let huge = picture(&vec![0u8; 40 << 20]);
        let bomb = compressed(4, "APIC", &huge, false);
        let small = picture(&image(5_000));
        let chapter = frame(4, "CHAP", 0, &[&b"c1\0"[..], &[0; 16], &bomb].concat());
        for (name, frames, cover) in [
            ("compressed", bomb.clone(), None),
            ("as it is", frame(4, "APIC", 0, &huge), None),
            ("many", bomb.repeat(30), None),
            ("in a chapter", chapter, None),
            ("next to one that fits", [frame(4, "APIC", 0, &small), compressed(4, "TXXX", &huge, false)].concat(), Some(5_000)),
            ("damaged", frame(4, "APIC", 0x09, b"\0\0\0\x10this is no zlib at all"), None),
        ] {
            let body = [text(4, "TIT2", "Song"), frames, text(4, "TPE1", "Someone")].concat();
            let p = file(&d, &format!("{name}.mp3"), &[&tag(4, 0, &body), &audio()]);
            let m = tags::read(&p).unwrap();
            assert_eq!(m.title, "Song", "{name}");
            // (After many of them there's no room for the rest.)
            assert_eq!(m.artist_display, if name == "many" { "" } else { "Someone" }, "{name}");
            assert_eq!(m.cover.map(|c| c.len()), cover, "{name}");
            let mut held = Vec::new();
            Plain::open(&p).unwrap().unwrap().read_to_end(&mut held).unwrap();
            assert!(held.len() < 20_000, "{name}: {} bytes", held.len());
        }
    }

    #[test]
    fn many_tags_are_limited_together() {
        let d = tempfile::tempdir().unwrap();
        // None of them too large by itself. (2.2: names of three letters, sizes of three bytes.)
        let pic = [&b"\x00JPG\x03\x00"[..], &vec![0u8; 9 << 20]].concat();
        let two = |id: &str, b: &[u8]| [id.as_bytes(), &(b.len() as u32).to_be_bytes()[1..], b].concat();
        let first = tag(2, 0, &[two("TT2", b"\0Song"), two("PIC", &pic)].concat());
        let more = tag(4, 0, &frame(4, "PRIV", 0, &pic));
        let p = file(&d, "a.mp3", &[&first, &more.repeat(9), &tag(4, 0, &text(4, "TPE1", "Someone")), &audio()]);
        assert!(is_oversized(&p).unwrap());
        let m = tags::read(&p).unwrap();
        assert_eq!((m.title.as_str(), m.artist_display.as_str()), ("Song", "Someone"));
        let mut held = Vec::new();
        Plain::open(&p).unwrap().unwrap().read_to_end(&mut held).unwrap();
        assert!(held.len() as u64 <= MAX_TAGS, "{} bytes", held.len());
        let small = file(&d, "b.mp3", &[&tag(4, 0, &text(4, "TIT2", "Song")).repeat(3), &audio()]);
        assert!(!is_oversized(&small).unwrap());
    }

    #[test]
    fn nothing_is_inflated_anywhere_else() {
        // The tag of a WAV is a chunk of it, which lofty reads by itself. Were its support for
        // compression on again (any crate's default features do that), the cover would be there.
        let d = tempfile::tempdir().unwrap();
        let t = tag(4, 0, &[text(4, "TIT2", "Song"), compressed(4, "APIC", &picture(&vec![0u8; 4 << 20]), false)].concat());
        let t = [&t[..], if t.len() % 2 == 1 { &[0] } else { &[] }].concat();
        let chunk = |id: &[u8], b: &[u8]| [id, &(b.len() as u32).to_le_bytes(), b].concat();
        let fmt = [&[1, 0, 1, 0][..], &44_100u32.to_le_bytes(), &88_200u32.to_le_bytes(), &[2, 0, 16, 0]].concat();
        let body = [&b"WAVE"[..], &chunk(b"fmt ", &fmt), &chunk(b"id3 ", &t), &chunk(b"data", &[0; 8_820])].concat();
        let p = file(&d, "a.wav", &[&chunk(b"RIFF", &body)]);
        assert!(tags::cover(&p).is_none());
        assert!(tags::read(&p).map_or(true, |m| m.cover.is_none()));
    }
}
