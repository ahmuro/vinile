//! The pipe protocol between Vinile and `vinile-gpu`, its graphics-card helper (Discogs-EffNet,
//! and MAEST when it was given that model).
//!
//! Every message is a frame: a tag (`u32`), the payload's length in bytes (`u32`), then the
//! payload. Numbers are little-endian; tensors are `f32` arrays, row-major.
//!
//! - Helper → Vinile, once at start: [`HELLO`] (the device, see [`Hello`]) when it is ready,
//!   or [`UNAVAILABLE`] with the reason as text, after which it exits.
//! - Vinile → helper: [`RUN`] with an id and mel patches `[n][128][96]`.
//! - Helper → Vinile: [`RESULT`] for each run: the id, then the style activations `[n][400]`
//!   and the embeddings `[n][1280]`.
//! - Vinile → helper: [`RUN_MAEST`] with an id and MAEST windows `[n][1876][96]` (mel bands,
//!   already scaled for MAEST); the helper answers [`RESULT_MAEST`]: the id, then each window's
//!   embedding `[n][1536]`.
//!
//! Results come back by id, not necessarily in the order the runs were sent.
//!
//! The helper ends when its input closes.

use std::io::{self, Read, Write};

/// Floats in one mel patch (128 frames × 96 bands).
pub const PATCH: usize = 128 * 96;
pub const STYLES: usize = 400;
pub const EMBEDDING: usize = 1280;
/// Most patches in one run (a 15-minute track has about 900).
pub const MAX_PATCHES: usize = 4096;
/// Mel frames in one MAEST window (30 s).
pub const MAEST_FRAMES: usize = 1876;
pub const MAEST_WINDOW: usize = MAEST_FRAMES * 96;
/// One window's MAEST embedding: the 12th layer's class token and patch-token average.
pub const MAEST_DIM: usize = 1536;
/// Most windows in one run (a 15-minute track has 30).
pub const MAX_WINDOWS: usize = 64;

pub const HELLO: u32 = u32::from_le_bytes(*b"HELO");
pub const UNAVAILABLE: u32 = u32::from_le_bytes(*b"NOPE");
pub const RUN: u32 = u32::from_le_bytes(*b"RUN ");
pub const RESULT: u32 = u32::from_le_bytes(*b"DONE");
pub const RUN_MAEST: u32 = u32::from_le_bytes(*b"RUNM");
pub const RESULT_MAEST: u32 = u32::from_le_bytes(*b"DONM");

/// Largest payload either side accepts.
pub const MAX_PAYLOAD: usize = 12 + MAX_PATCHES * PATCH * 4;
const _: () = assert!(12 + MAX_WINDOWS * MAEST_WINDOW * 4 <= MAX_PAYLOAD);

/// Write one frame; `parts` are concatenated into its payload.
pub fn write_frame(w: &mut impl Write, tag: u32, parts: &[&[u8]]) -> io::Result<()> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let len = u32::try_from(len).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    w.write_all(&tag.to_le_bytes())?;
    w.write_all(&len.to_le_bytes())?;
    for p in parts {
        w.write_all(p)?;
    }
    w.flush()
}

/// Read one frame; `None` when the stream ends cleanly before a frame.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<(u32, Vec<u8>)>> {
    let mut head = [0u8; 8];
    let mut got = 0;
    while got < head.len() {
        match r.read(&mut head[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(k) => got += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let tag = u32::from_le_bytes(head[..4].try_into().unwrap());
    let len = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
    if len > MAX_PAYLOAD {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("frame of {len} bytes")));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok(Some((tag, payload)))
}

pub fn as_bytes(v: &[f32]) -> &[u8] {
    bytemuck::cast_slice(v)
}

/// Floats from bytes (any alignment).
pub fn to_floats(b: &[u8]) -> Vec<f32> {
    bytemuck::pod_collect_to_vec(b)
}

/// `RUN`/`RUN_MAEST` payload header: id, then patch (or window) count.
pub fn run_header(id: u64, n: usize) -> [u8; 12] {
    let mut h = [0u8; 12];
    h[..8].copy_from_slice(&id.to_le_bytes());
    h[8..].copy_from_slice(&(n as u32).to_le_bytes());
    h
}

/// Id and count from a run or result payload, and what follows them.
pub fn split_header(p: &[u8]) -> io::Result<(u64, usize, &[u8])> {
    if p.len() < 12 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short payload"));
    }
    let id = u64::from_le_bytes(p[..8].try_into().unwrap());
    let n = u32::from_le_bytes(p[8..12].try_into().unwrap()) as usize;
    Ok((id, n, &p[12..]))
}

/// The device the helper runs on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hello {
    /// "AMD Radeon RX 9070 (RADV GFX1201)"
    pub name: String,
    /// "DiscreteGpu", "IntegratedGpu"…
    pub kind: String,
    /// "radv Mesa 25.3.1"
    pub driver: String,
    /// Patches the helper runs at once.
    pub batch: usize,
    /// MAEST windows it runs at once; 0 when it has no MAEST.
    pub maest: usize,
}

impl Hello {
    pub fn encode(&self) -> Vec<u8> {
        let clean = |s: &str| s.replace(['\n', '='], " ");
        format!("name={}\nkind={}\ndriver={}\nbatch={}\nmaest={}\n", clean(&self.name), clean(&self.kind), clean(&self.driver), self.batch, self.maest)
            .into_bytes()
    }

    pub fn decode(b: &[u8]) -> Hello {
        let mut h = Hello::default();
        for line in String::from_utf8_lossy(b).lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k {
                "name" => h.name = v.to_string(),
                "kind" => h.kind = v.to_string(),
                "driver" => h.driver = v.to_string(),
                "batch" => h.batch = v.parse().unwrap_or(0),
                "maest" => h.maest = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let mut buf = Vec::new();
        let data = [1.5f32, -2.0, 3.25];
        write_frame(&mut buf, RUN, &[&run_header(7, 3), as_bytes(&data)]).unwrap();
        write_frame(&mut buf, HELLO, &[]).unwrap();
        let mut r = &buf[..];
        let (tag, p) = read_frame(&mut r).unwrap().unwrap();
        assert_eq!(tag, RUN);
        let (id, n, rest) = split_header(&p).unwrap();
        assert_eq!((id, n), (7, 3));
        assert_eq!(to_floats(rest), data);
        assert_eq!(read_frame(&mut r).unwrap(), Some((HELLO, Vec::new())));
        assert_eq!(read_frame(&mut r).unwrap(), None);
    }

    #[test]
    fn truncated_frame_is_an_error() {
        let mut buf = Vec::new();
        write_frame(&mut buf, RESULT, &[&[0u8; 20]]).unwrap();
        let mut r = &buf[..buf.len() - 1];
        assert!(read_frame(&mut r).is_err());
        let mut r = &buf[..3];
        assert!(read_frame(&mut r).is_err());
    }

    #[test]
    fn oversized_frame_is_refused() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&RUN.to_le_bytes());
        buf.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(read_frame(&mut &buf[..]).is_err());
    }

    #[test]
    fn hello_round_trip() {
        let h = Hello { name: "AMD Radeon RX 9070 (RADV GFX1201)".into(), kind: "DiscreteGpu".into(), driver: "radv Mesa\n25".into(), batch: 128, maest: 8 };
        let d = Hello::decode(&h.encode());
        assert_eq!(d.name, h.name);
        assert_eq!(d.driver, "radv Mesa 25");
        assert_eq!(d.batch, 128);
        assert_eq!(d.maest, 8);
        // From a helper that doesn't know MAEST.
        assert_eq!(Hello::decode(b"name=x\nbatch=64\n").maest, 0);
    }
}
