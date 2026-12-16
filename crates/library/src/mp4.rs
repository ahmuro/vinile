//! Fallback reader for MP4 `ilst` metadata.
//!
//! Some taggers write text atoms flagged as UTF-8 that actually hold Latin-1 bytes (seen in this
//! library: a composer "Hern\xe1ndez" in `©wrt`). lofty stops at such an atom and drops every
//! atom after it — lyrics, MusicBrainz ids, even the cover when it comes later. This reader walks
//! the same atoms leniently (invalid UTF-8 is decoded as Latin-1) so `tags::read` can fill in
//! whatever lofty lost. Read-only, like everything else touching audio files.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Default, Clone)]
pub struct Ilst {
    /// Text atoms by fourcc (`"©lyr"`, `"aART"`, …) and freeform atoms as `"----:NAME"`
    /// (upper-cased name, e.g. `"----:MUSICBRAINZ ARTIST ID"`). Multiple values joined by ';'.
    pub text: HashMap<String, String>,
    pub track: Option<(u32, u32)>,
    pub disc: Option<(u32, u32)>,
    pub compilation: Option<bool>,
    pub cover: Option<Vec<u8>>,
    pub atom_count: usize,
}

impl Ilst {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.text.get(key).map(String::as_str).filter(|s| !s.trim().is_empty())
    }
    pub fn freeform(&self, name: &str) -> Option<&str> {
        self.get(&format!("----:{}", name.to_uppercase()))
    }
}

const MAX_MOOV: u64 = 64 * 1024 * 1024;

pub fn read_ilst(path: &Path) -> Option<Ilst> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let moov = load_top(&mut f, len, b"moov")?;
    let udta = child(&moov, b"udta")?;
    let meta = child(udta, b"meta")?;
    // `meta` is a full box: 4 bytes version/flags before its children (QuickTime-style files
    // omit them; detect by checking for a plausible child header).
    let meta_body = if meta.get(4..8) == Some(b"hdlr") { meta } else { meta.get(4..)? };
    let ilst = child(meta_body, b"ilst")?;

    let mut out = Ilst::default();
    let mut off = 0;
    while let Some((typ, body, next)) = next_box(ilst, off) {
        off = next;
        out.atom_count += 1;
        if &typ == b"----" {
            let (mut name, mut values) = (String::new(), Vec::new());
            let mut o = 0;
            while let Some((t, b, n)) = next_box(body, o) {
                o = n;
                match &t {
                    b"name" if b.len() > 4 => name = decode(&b[4..]),
                    b"data" if b.len() > 8 => values.push(decode(&b[8..])),
                    _ => {}
                }
            }
            if !name.is_empty() && !values.is_empty() {
                out.text.insert(format!("----:{}", name.to_uppercase()), values.join(";"));
            }
            continue;
        }
        let key: String = typ.iter().map(|&b| b as char).collect(); // '©' is 0xA9 in Latin-1
        let mut o = 0;
        let mut values = Vec::new();
        while let Some((t, b, n)) = next_box(body, o) {
            o = n;
            if &t != b"data" || b.len() < 8 {
                continue;
            }
            let data_type = u32::from_be_bytes([0, b[1], b[2], b[3]]);
            let payload = &b[8..];
            match &typ {
                b"trkn" | b"disk" if payload.len() >= 6 => {
                    let a = u16::from_be_bytes([payload[2], payload[3]]) as u32;
                    let t = u16::from_be_bytes([payload[4], payload[5]]) as u32;
                    if &typ == b"trkn" { out.track = Some((a, t)) } else { out.disc = Some((a, t)) }
                }
                b"cpil" if !payload.is_empty() => out.compilation = Some(payload[0] != 0),
                b"covr" if out.cover.is_none() && !payload.is_empty() => out.cover = Some(payload.to_vec()),
                _ if data_type == 1 || data_type == 2 => values.push(decode(payload)),
                _ => {}
            }
        }
        if !values.is_empty() {
            out.text.insert(key, values.join(";"));
        }
    }
    Some(out)
}

/// UTF-8 when valid, otherwise Latin-1 (what the broken taggers actually wrote).
fn decode(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

fn load_top(f: &mut File, len: u64, want: &[u8; 4]) -> Option<Vec<u8>> {
    let mut pos = 0u64;
    while pos + 8 <= len {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8]).ok()?;
        let mut size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let mut hdr = 8;
        if size == 1 {
            f.read_exact(&mut h[8..16]).ok()?;
            size = u64::from_be_bytes(h[8..16].try_into().ok()?);
            hdr = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < hdr {
            return None;
        }
        if &h[4..8] == want {
            let body = size - hdr;
            if body > MAX_MOOV {
                return None;
            }
            let mut buf = vec![0u8; body as usize];
            f.read_exact(&mut buf).ok()?;
            return Some(buf);
        }
        // Sizes come from the file: a damaged one must not wrap around (and loop forever).
        pos = pos.checked_add(size).filter(|&end| end <= len)?;
    }
    None
}

/// The box at `off` in `buf`: (type, body, offset of the next box). `None` at the end, or when
/// the sizes don't fit inside `buf` (a damaged file).
fn next_box(buf: &[u8], off: usize) -> Option<([u8; 4], &[u8], usize)> {
    let h = buf.get(off..off.checked_add(8)?)?;
    let mut size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
    let typ: [u8; 4] = h[4..8].try_into().ok()?;
    let mut hdr = 8;
    if size == 1 {
        size = u64::from_be_bytes(buf.get(off + 8..off + 16)?.try_into().ok()?);
        hdr = 16;
    } else if size == 0 {
        size = (buf.len() - off) as u64;
    }
    if size < hdr as u64 || size > (buf.len() - off) as u64 {
        return None;
    }
    let end = off + size as usize;
    Some((typ, &buf[off + hdr..end], end))
}

fn child<'a>(buf: &'a [u8], want: &[u8; 4]) -> Option<&'a [u8]> {
    let mut off = 0;
    while let Some((t, b, n)) = next_box(buf, off) {
        if &t == want {
            return Some(b);
        }
        off = n;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(size: u32, typ: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = size.to_be_bytes().to_vec();
        b.extend_from_slice(typ);
        b.extend_from_slice(body);
        b
    }

    #[test]
    fn damaged_box_sizes_end_the_walk() {
        // A 64-bit size that wraps `off + size` past zero (it used to panic slicing).
        let mut wrap = boxed(1, b"free", &(u64::MAX - 3).to_be_bytes());
        wrap.extend_from_slice(&[0; 16]);
        assert!(next_box(&wrap, 8).is_none());
        assert!(next_box(&wrap, 0).is_none());
        // Past the end, and smaller than its own header.
        assert!(next_box(&boxed(100, b"free", &[0; 8]), 0).is_none());
        assert!(next_box(&boxed(4, b"free", &[]), 0).is_none());
        // A sound one, then the end.
        let good = boxed(12, b"free", &[1, 2, 3, 4]);
        assert_eq!(next_box(&good, 0), Some((*b"free", &[1u8, 2, 3, 4][..], 12)));
        assert!(next_box(&good, 12).is_none());
    }

    #[test]
    fn a_wrapping_top_level_size_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("damaged.m4a");
        let mut f = boxed(16, b"ftyp", b"M4A \0\0\0\0");
        f.extend(boxed(1, b"free", &(u64::MAX - 15).to_be_bytes()));
        f.extend(boxed(8, b"moov", &[]));
        std::fs::write(&p, &f).unwrap();
        let mut file = File::open(&p).unwrap();
        assert!(load_top(&mut file, f.len() as u64, b"moov").is_none());
        assert!(read_ilst(&p).is_none());
    }
}
