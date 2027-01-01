//! The proof's way of sending files: enough to measure speed and cut-offs, not the real sync
//! (no encryption yet; `bench crypto` measures what that will cost).
//!
//! The computer connects and sends a 32-byte token, then for each file: name length (u16),
//! name, size (u64), bytes, XXH3 (u64). The phone answers one byte per file once it is safely
//! stored: 1 kept, 0 refused. A name length of 0 ends the connection. Little-endian.

use std::io::{self, Read, Write};

pub const TOKEN: usize = 32;
pub const BLOCK: usize = 256 * 1024;

/// A token as 32 bytes, from text of any length up to that.
pub fn token(s: &str) -> [u8; TOKEN] {
    let mut t = [0; TOKEN];
    let n = s.len().min(TOKEN);
    t[..n].copy_from_slice(&s.as_bytes()[..n]);
    t
}

pub fn read_u16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}

pub fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

pub fn write_header(w: &mut impl Write, name: &str, size: u64) -> io::Result<()> {
    w.write_all(&(name.len() as u16).to_le_bytes())?;
    w.write_all(name.as_bytes())?;
    w.write_all(&size.to_le_bytes())
}
