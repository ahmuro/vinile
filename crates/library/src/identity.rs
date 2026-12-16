//! Tag-independent track identity.
//!
//! `audio_id` hashes samples of the file's *audio region* only: after an ID3v2 tag / FLAC
//! metadata blocks, before ID3v1/APE trailers, or the MP4 `mdat` box. Tag editors rewrite the
//! tag regions but leave the encoded audio untouched, so the id survives re-tagging, cover
//! changes and renames. It keys the analysis results and lets play counts follow a file that
//! was renamed or moved.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use xxhash_rust::xxh3::Xxh3;

const SAMPLE: u64 = 64 * 1024;

pub fn audio_id(path: &Path) -> io::Result<String> {
    let mut f = File::open(path)?; // read-only
    let len = f.metadata()?.len();
    let (start, end) = audio_region(&mut f, len)?;
    let region = end.saturating_sub(start);

    let mut h = Xxh3::new();
    h.update(&region.to_le_bytes());
    let mut buf = vec![0u8; SAMPLE as usize];
    let mut sample_at = |off: u64, h: &mut Xxh3| -> io::Result<()> {
        let n = SAMPLE.min(end - off) as usize;
        f.seek(SeekFrom::Start(off))?;
        f.read_exact(&mut buf[..n])?;
        h.update(&buf[..n]);
        Ok(())
    };
    if region <= 3 * SAMPLE {
        let mut off = start;
        while off < end {
            sample_at(off, &mut h)?;
            off += SAMPLE;
        }
    } else {
        sample_at(start, &mut h)?;
        sample_at(start + region / 2 - SAMPLE / 2, &mut h)?;
        sample_at(end - SAMPLE, &mut h)?;
    }
    Ok(format!("{:032x}", h.digest128()))
}

fn read_at(f: &mut File, off: u64, buf: &mut [u8]) -> io::Result<usize> {
    f.seek(SeekFrom::Start(off))?;
    let mut total = 0;
    while total < buf.len() {
        let n = f.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

/// `[start, end)` of the encoded audio inside the file.
fn audio_region(f: &mut File, len: u64) -> io::Result<(u64, u64)> {
    let mut head = [0u8; 12];
    let n = read_at(f, 0, &mut head)?;
    if n >= 8 && &head[4..8] == b"ftyp" {
        if let Some(r) = mp4_mdat(f, len)? {
            return Ok(r);
        }
        return Ok((0, len));
    }

    let mut start = 0u64;
    // Leading ID3v2 tags (there may be more than one).
    loop {
        let mut h = [0u8; 10];
        if read_at(f, start, &mut h)? < 10 || &h[..3] != b"ID3" {
            break;
        }
        let size = syncsafe(&h[6..10]) as u64;
        let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
        start += 10 + size + footer;
    }

    let mut magic = [0u8; 4];
    read_at(f, start, &mut magic)?;
    if &magic == b"fLaC" {
        // Skip metadata blocks; frames begin after the block flagged as last.
        let mut pos = start + 4;
        loop {
            let mut bh = [0u8; 4];
            if read_at(f, pos, &mut bh)? < 4 {
                break;
            }
            let last = bh[0] & 0x80 != 0;
            let blen = u32::from_be_bytes([0, bh[1], bh[2], bh[3]]) as u64;
            pos += 4 + blen;
            if last {
                break;
            }
        }
        start = pos.min(len);
    }

    // Trailing ID3v1 / APEv2 tags (MP3, sometimes FLAC).
    let mut end = len;
    let mut tail = [0u8; 3];
    if end >= 128 && read_at(f, end - 128, &mut tail)? == 3 && &tail == b"TAG" {
        end -= 128;
    }
    let mut ape = [0u8; 32];
    if end >= 32 && read_at(f, end - 32, &mut ape)? == 32 && &ape[..8] == b"APETAGEX" {
        let size = u32::from_le_bytes([ape[12], ape[13], ape[14], ape[15]]) as u64;
        let has_header = ape[23] & 0x80 != 0;
        end = end.saturating_sub(size + if has_header { 32 } else { 0 });
    }
    Ok((start.min(end), end))
}

fn mp4_mdat(f: &mut File, len: u64) -> io::Result<Option<(u64, u64)>> {
    let mut pos = 0u64;
    while pos + 8 <= len {
        let mut h = [0u8; 16];
        read_at(f, pos, &mut h)?;
        let mut size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let mut hdr = 8;
        if size == 1 {
            size = u64::from_be_bytes(h[8..16].try_into().unwrap());
            hdr = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < hdr {
            return Ok(None);
        }
        // Sizes come from the file: a damaged one must not wrap around (and loop forever).
        let end = pos.saturating_add(size);
        if &h[4..8] == b"mdat" && size > hdr {
            return Ok(Some((pos + hdr, end.min(len))));
        }
        if end > len {
            return Ok(None);
        }
        pos = end;
    }
    Ok(None)
}

fn syncsafe(b: &[u8]) -> u32 {
    (b[0] as u32 & 0x7f) << 21 | (b[1] as u32 & 0x7f) << 14 | (b[2] as u32 & 0x7f) << 7 | (b[3] as u32 & 0x7f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A minimal ID3v2.4 tag with one TIT2 frame.
    fn id3_tag(title: &str) -> Vec<u8> {
        let mut frame = Vec::new();
        let body: Vec<u8> = std::iter::once(3u8).chain(title.bytes()).collect();
        frame.extend_from_slice(b"TIT2");
        let s = body.len() as u32;
        frame.extend_from_slice(&[(s >> 21 & 0x7f) as u8, (s >> 14 & 0x7f) as u8, (s >> 7 & 0x7f) as u8, (s & 0x7f) as u8]);
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(&body);
        let padding = 256;
        let total = (frame.len() + padding) as u32;
        let mut tag = b"ID3\x04\x00\x00".to_vec();
        tag.extend_from_slice(&[(total >> 21 & 0x7f) as u8, (total >> 14 & 0x7f) as u8, (total >> 7 & 0x7f) as u8, (total & 0x7f) as u8]);
        tag.extend_from_slice(&frame);
        tag.extend(std::iter::repeat_n(0u8, padding));
        tag
    }

    #[test]
    fn mp3_identity_ignores_tags() {
        let dir = tempfile::tempdir().unwrap();
        // Fake MPEG audio payload: 300 KB of pseudo-random bytes.
        let audio: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let a = dir.path().join("a.mp3");
        let b = dir.path().join("b.mp3");
        let c = dir.path().join("c.mp3");
        let mut fa = File::create(&a).unwrap();
        fa.write_all(&id3_tag("Original")).unwrap();
        fa.write_all(&audio).unwrap();
        let mut fb = File::create(&b).unwrap();
        fb.write_all(&id3_tag("Edited title, much longer than before")).unwrap();
        fb.write_all(&audio).unwrap();
        fb.write_all(b"TAG").unwrap();
        fb.write_all(&[0u8; 125]).unwrap(); // ID3v1 trailer
        let mut fc = File::create(&c).unwrap();
        fc.write_all(&id3_tag("Original")).unwrap();
        let mut other = audio.clone();
        other[150_000] ^= 0xff; // different audio in the middle sample
        fc.write_all(&other).unwrap();
        drop((fa, fb, fc));
        assert_eq!(audio_id(&a).unwrap(), audio_id(&b).unwrap());
        assert_ne!(audio_id(&a).unwrap(), audio_id(&c).unwrap());
    }

    #[test]
    fn damaged_mp4_box_sizes_end_the_walk() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("damaged.m4a");
        // ftyp, then a box whose 64-bit size would wrap the position back to its own start
        // (it looped forever), then mdat.
        let mut f = Vec::new();
        f.extend_from_slice(&16u32.to_be_bytes());
        f.extend_from_slice(b"ftypM4A \0\0\0\0");
        f.extend_from_slice(&1u32.to_be_bytes());
        f.extend_from_slice(b"free");
        f.extend_from_slice(&(u64::MAX - 15).to_be_bytes());
        f.extend_from_slice(&16u32.to_be_bytes());
        f.extend_from_slice(b"mdat01234567");
        std::fs::write(&p, &f).unwrap();
        let mut file = File::open(&p).unwrap();
        assert_eq!(mp4_mdat(&mut file, f.len() as u64).unwrap(), None);
        assert!(audio_id(&p).is_ok());
    }
}
