//! What the two sides say to each other: a message is its length (u32, little-endian) and JSON.
//! Files, pictures and the library follow a message that gives their size, as they are, and end
//! with one that gives their XXH3.

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::Xxh3;

use crate::change::{Change, Head};
use crate::files::Report;

pub const PROTOCOL: u32 = 1;
/// Largest message taken (a damaged length must not ask for all the memory).
const MAX_MESSAGE: usize = 64 << 20;
const BLOCK: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Kind {
    Sync,
    /// One more connection for the files of the sync under way.
    Files,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Message {
    // The computer, which connects.
    Hello { protocol: u32, computer: String, device: String, kind: Kind },
    /// It has the changes up to `n`; its clock is `offset` ms ahead of the phone's.
    Since { n: i64, offset: i64 },
    Took { n: i64 },
    /// Many songs are gone: the library isn't sent until the user says so.
    Held,
    /// The library follows unless the phone has this very one. `chosen`: the tracks to keep on
    /// the phone, by their id in it.
    Library { size: u64, hash: String, same: bool, chosen: Vec<i64> },
    Data { size: u64 },
    /// Pairing (see [`crate::pair`]): who the computer is…
    Pair { protocol: u32, name: String },
    /// …that it knows the phone from now on…
    Kept,
    /// …and that it doesn't any more.
    Unpair,
    /// What was asked for isn't there as the phone knows it.
    No,
    Bye,

    // The phone.
    /// `room`: bytes for songs, free or taken by them already.
    Welcome { protocol: u32, device: String, now: i64, database: i64, library: String, room: Option<u64> },
    Playlist(Head),
    /// Up to `again` the computer had them before (it was restored from a backup since).
    Changes { list: Vec<Change>, again: i64, more: bool },
    Ready,
    File { path: String, size: i64, mtime_ns: i64 },
    Pictures(Vec<String>),
    /// What it is going to ask for.
    Copying { songs: usize, bytes: u64 },
    Connections(usize),
    /// Another connection is still busy.
    Still,
    /// Pairing: who the phone is.
    Paired { protocol: u32, device: String, name: String, room: Option<u64> },
    Done(Report),

    // Either.
    /// `whole`: it didn't change while it was read.
    End { hash: String, whole: bool },
    Problem(String),
}

/// The other side stopped, and said why.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Refused(pub String);

pub struct Link<S> {
    stream: S,
}

impl<S: Read + Write> Link<S> {
    pub fn new(stream: S) -> Self {
        Link { stream }
    }

    pub fn send(&mut self, m: &Message) -> anyhow::Result<()> {
        let mut out = vec![0; 4];
        serde_json::to_writer(&mut out, m)?;
        let len = out.len() - 4;
        anyhow::ensure!(len <= MAX_MESSAGE, "a message of {len} bytes is too long to send");
        out[..4].copy_from_slice(&(len as u32).to_le_bytes());
        self.stream.write_all(&out)?;
        self.stream.flush()?;
        Ok(())
    }

    pub fn recv(&mut self) -> anyhow::Result<Message> {
        let mut len = [0; 4];
        self.stream.read_exact(&mut len)?;
        let len = u32::from_le_bytes(len) as usize;
        anyhow::ensure!(len <= MAX_MESSAGE, "a message of {len} bytes is too long");
        // Read as it comes, so a length alone doesn't take the memory.
        let mut buf = Vec::new();
        (&mut self.stream).take(len as u64).read_to_end(&mut buf)?;
        anyhow::ensure!(buf.len() == len, "the connection ended in the middle of a message");
        match serde_json::from_slice(&buf)? {
            Message::Problem(why) => Err(Refused(why).into()),
            m => Ok(m),
        }
    }

    /// Send `size` bytes of `from`. What ends early is filled up, and marked as not whole.
    /// `unchanged` is asked at the end, `each` told of every block; its error ends the sending.
    pub fn send_data(&mut self, from: &mut dyn Read, size: u64, unchanged: &dyn Fn() -> bool, each: &mut dyn FnMut(usize) -> anyhow::Result<()>) -> anyhow::Result<()> {
        let mut hash = Xxh3::new();
        let mut buf = vec![0; BLOCK.min(size.max(1) as usize)];
        let (mut left, mut whole) = (size, true);
        while left > 0 {
            let want = buf.len().min(left as usize);
            let n = if whole { from.read(&mut buf[..want]).unwrap_or(0) } else { 0 };
            let n = if n == 0 {
                whole = false;
                buf[..want].fill(0);
                want
            } else {
                n
            };
            hash.update(&buf[..n]);
            self.stream.write_all(&buf[..n])?;
            left -= n as u64;
            each(n)?;
        }
        self.send(&Message::End { hash: format!("{:016x}", hash.digest()), whole: whole && unchanged() })
    }

    /// Take `size` bytes into `to`. All of them are read even when `to` can't take them, so the
    /// connection stays usable: the error comes in the inner result. `false`: they arrived, but
    /// aren't a whole, unchanged copy.
    pub fn recv_data(&mut self, to: &mut dyn Write, size: u64) -> anyhow::Result<std::io::Result<bool>> {
        let mut hash = Xxh3::new();
        let mut buf = vec![0; BLOCK.min(size.max(1) as usize)];
        let (mut left, mut wrote) = (size, Ok(()));
        while left > 0 {
            let want = buf.len().min(left as usize);
            let n = self.stream.read(&mut buf[..want])?;
            anyhow::ensure!(n > 0, "the connection ended in the middle of a file");
            hash.update(&buf[..n]);
            if wrote.is_ok() {
                wrote = to.write_all(&buf[..n]);
            }
            left -= n as u64;
        }
        match self.recv()? {
            Message::End { hash: h, whole } => Ok(wrote.map(|()| whole && h == format!("{:016x}", hash.digest()))),
            m => Err(unexpected(&m)),
        }
    }
}

pub fn unexpected(m: &Message) -> anyhow::Error {
    let text = format!("{m:?}");
    anyhow::anyhow!("unexpected answer: {}", text.chars().take(60).collect::<String>())
}
