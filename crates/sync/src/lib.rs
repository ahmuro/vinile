//! Keeping a phone in step with the computer. No window and no Android. Both sides talk over any
//! two-way stream; between two real devices that is an encrypted connection ([`secure`]), once
//! they are paired ([`pair`]). The phone waits for it ([`listen`]), the computer finds the phone
//! ([`find`]) and connects.
//!
//! The computer does all the merging. The phone keeps a numbered list of what was done on it
//! ([`change`]), sends what the computer hasn't had, and gets back a whole copy of the library
//! that includes it, then the files and pictures it lacks. So there is one place where things
//! are combined ([`apply`]), and the phone runs the same code to show its own changes at once.
//!
//! Cut off anywhere, both sides stay usable, and the next sync goes on from there: the number of
//! the last change is saved together with what it did, a library or a file is put in place whole
//! or not at all, and a playlist edit can be repeated without doing it twice.
//!
//! In the computer's music folder nothing but playlists is ever written.

pub mod apply;
pub mod change;
pub mod computer;
pub mod files;
#[cfg(not(target_os = "android"))]
pub mod find;
pub mod key;
pub mod listen;
pub mod pair;
pub mod phone;
pub mod progress;
pub mod secure;
pub mod wire;

pub use computer::{Computer, Outcome, Selection};
pub use key::{Identity, Key};
pub use listen::{Event, Listener};
pub use pair::{Invitation, Pairing};
pub use phone::{Phone, PhoneOptions};
pub use progress::Progress;
pub use secure::Patience;

/// Stops the work at a named point, as a crash there would (for tests).
pub type Halt = Box<dyn Fn(&'static str) -> bool + Send + Sync>;

#[derive(Debug, thiserror::Error)]
#[error("stopped at “{0}”")]
pub struct Halted(pub &'static str);

#[derive(Default)]
pub(crate) struct Steps(pub Option<Halt>);

impl Steps {
    pub fn reach(&self, at: &'static str) -> anyhow::Result<()> {
        match &self.0 {
            Some(halt) if halt(at) => Err(Halted(at).into()),
            _ => Ok(()),
        }
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
