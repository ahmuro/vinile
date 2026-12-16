//! Minimal, read-only MP4 box walker that extracts gapless information from the audio
//! track's edit list (`moov/trak/edts/elst`). ffmpeg-based encoders and taggers store the
//! encoder priming there (media_time) and the valid duration (segment_duration), instead of
//! Apple's `iTunSMPB` tag. Symphonia does not apply edit lists, so the decoder trims manually.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditListTrim {
    /// Frames to skip at the start (encoder priming).
    pub skip: u64,
    /// Valid frames after the skip.
    pub valid: u64,
}

/// Upper bound for the `moov` box we are willing to load (it can contain large cover art).
const MAX_MOOV: u64 = 64 * 1024 * 1024;

pub fn read_edit_list(path: &Path) -> Option<EditListTrim> {
    let mut f = File::open(path).ok()?;
    let file_len = f.metadata().ok()?.len();
    let moov = load_top_level_box(&mut f, file_len, b"moov")?;

    let mvhd = find_child(&moov, b"mvhd")?;
    let movie_timescale = timescale_of(mvhd)?;

    // First audio track (`hdlr` handler type `soun`).
    let mut off = 0;
    while let Some((typ, body, next)) = next_box(&moov, off) {
        off = next;
        if &typ != b"trak" {
            continue;
        }
        let mdia = find_child(body, b"mdia")?;
        let hdlr = find_child(mdia, b"hdlr")?;
        if hdlr.get(8..12) != Some(b"soun") {
            continue;
        }
        let media_timescale = timescale_of(find_child(mdia, b"mdhd")?)?;
        let elst = find_child(find_child(body, b"edts")?, b"elst")?;
        return parse_elst(elst, movie_timescale, media_timescale);
    }
    None
}

fn parse_elst(elst: &[u8], movie_ts: u32, media_ts: u32) -> Option<EditListTrim> {
    let version = *elst.first()?;
    let count = be_u32(elst.get(4..8)?);
    // Only the simple, common shape is used for gapless: one edit (optionally preceded by an
    // empty edit, media_time == -1, which we ignore).
    let mut p = 8usize;
    for _ in 0..count.min(4) {
        let (dur, media_time) = if version == 1 {
            let d = u64::from_be_bytes(elst.get(p..p + 8)?.try_into().ok()?);
            let m = i64::from_be_bytes(elst.get(p + 8..p + 16)?.try_into().ok()?);
            p += 20;
            (d, m)
        } else {
            let d = be_u32(elst.get(p..p + 4)?) as u64;
            let m = i32::from_be_bytes(elst.get(p + 4..p + 8)?.try_into().ok()?) as i64;
            p += 12;
            (d, m)
        };
        if media_time < 0 {
            continue; // empty edit
        }
        let valid = (dur as u128 * media_ts as u128 + movie_ts as u128 / 2) / movie_ts.max(1) as u128;
        if valid == 0 {
            return None;
        }
        return Some(EditListTrim { skip: media_time as u64, valid: valid as u64 });
    }
    None
}

fn timescale_of(header_box: &[u8]) -> Option<u32> {
    // mvhd/mdhd: version(1) flags(3), then v0: ctime(4) mtime(4) timescale(4); v1: 8/8/4.
    let off = if *header_box.first()? == 1 { 20 } else { 12 };
    Some(be_u32(header_box.get(off..off + 4)?))
}

fn load_top_level_box(f: &mut File, file_len: u64, want: &[u8; 4]) -> Option<Vec<u8>> {
    let mut pos = 0u64;
    while pos + 8 <= file_len {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut hdr = [0u8; 16];
        f.read_exact(&mut hdr[..8]).ok()?;
        let mut size = be_u32(&hdr[0..4]) as u64;
        let typ: [u8; 4] = hdr[4..8].try_into().ok()?;
        let mut hdr_len = 8u64;
        if size == 1 {
            f.read_exact(&mut hdr[8..16]).ok()?;
            size = u64::from_be_bytes(hdr[8..16].try_into().ok()?);
            hdr_len = 16;
        } else if size == 0 {
            size = file_len - pos;
        }
        if size < hdr_len {
            return None;
        }
        if &typ == want {
            let body_len = size - hdr_len;
            if body_len > MAX_MOOV {
                return None;
            }
            let mut body = vec![0u8; body_len as usize];
            f.read_exact(&mut body).ok()?;
            return Some(body);
        }
        // Sizes come from the file: a damaged one must not wrap around (and loop forever).
        pos = pos.checked_add(size).filter(|&end| end <= file_len)?;
    }
    None
}

/// Iterate boxes in `buf` starting at `off`: returns (type, body, offset of next box). `None`
/// at the end, or when the sizes don't fit inside `buf` (a damaged file).
fn next_box(buf: &[u8], off: usize) -> Option<([u8; 4], &[u8], usize)> {
    let hdr = buf.get(off..off.checked_add(8)?)?;
    let mut size = be_u32(&hdr[0..4]) as u64;
    let typ: [u8; 4] = hdr[4..8].try_into().ok()?;
    let mut hdr_len = 8;
    if size == 1 {
        size = u64::from_be_bytes(buf.get(off + 8..off + 16)?.try_into().ok()?);
        hdr_len = 16;
    } else if size == 0 {
        size = (buf.len() - off) as u64;
    }
    if size < hdr_len as u64 || size > (buf.len() - off) as u64 {
        return None;
    }
    let end = off + size as usize;
    Some((typ, &buf[off + hdr_len..end], end))
}

fn find_child<'a>(buf: &'a [u8], want: &[u8; 4]) -> Option<&'a [u8]> {
    let mut off = 0;
    while let Some((typ, body, next)) = next_box(buf, off) {
        if &typ == want {
            return Some(body);
        }
        off = next;
    }
    None
}

fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_box_sizes_end_the_walk() {
        // A 64-bit size that wraps `off + size` past zero (it used to panic slicing).
        let mut b = 1u32.to_be_bytes().to_vec();
        b.extend_from_slice(b"free");
        b.extend_from_slice(&(u64::MAX - 3).to_be_bytes());
        b.extend_from_slice(&[0; 16]);
        assert!(next_box(&b, 0).is_none());
        let mut past = 100u32.to_be_bytes().to_vec();
        past.extend_from_slice(b"free");
        assert!(next_box(&past, 0).is_none());
        assert!(find_child(&b, b"elst").is_none());
    }

    #[test]
    fn elst_v0_ms_timescale() {
        // version 0, 1 entry: duration 175093 (ms), media_time 2048
        let mut b = vec![0, 0, 0, 0, 0, 0, 0, 1];
        b.extend_from_slice(&175093u32.to_be_bytes());
        b.extend_from_slice(&2048i32.to_be_bytes());
        b.extend_from_slice(&[0, 1, 0, 0]);
        let t = parse_elst(&b, 1000, 44100).unwrap();
        assert_eq!(t, EditListTrim { skip: 2048, valid: 7_721_601 });
    }

    #[test]
    fn elst_skips_empty_edit() {
        let mut b = vec![0, 0, 0, 0, 0, 0, 0, 2];
        b.extend_from_slice(&100u32.to_be_bytes());
        b.extend_from_slice(&(-1i32).to_be_bytes());
        b.extend_from_slice(&[0, 1, 0, 0]);
        b.extend_from_slice(&44100u32.to_be_bytes());
        b.extend_from_slice(&1024i32.to_be_bytes());
        b.extend_from_slice(&[0, 1, 0, 0]);
        let t = parse_elst(&b, 44100, 44100).unwrap();
        assert_eq!(t, EditListTrim { skip: 1024, valid: 44100 });
    }
}
