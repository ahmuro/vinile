//! Pairing: the computer shows a code, the phone scans it, and from then on each knows the
//! other's key.
//!
//! The code holds the computer's key, and a key pair made for this once. The phone answers with
//! that one, which shows the computer that this is the device that saw the code, and the
//! computer shows the key that is in the code. So from the first byte both know who they talk
//! to. The phone then tells its own, lasting key, and the one in the code is worthless.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use data_encoding::BASE32_NOPAD;

use crate::computer::Computer;
use crate::key::{Identity, Key};
use crate::progress::Progress;
use crate::secure::connect;
use crate::wire::{Link, Message, PROTOCOL, unexpected};

/// Only what QR codes store compactly: capitals, digits and a few signs.
const START: &str = "VINILE:";
const VERSION: u8 = 1;

/// What the code says.
#[derive(Debug, Clone)]
pub struct Invitation {
    pub computer: Key,
    /// What the phone is until it is paired.
    pub(crate) once: Identity,
}

impl Invitation {
    pub fn new(computer: Key) -> anyhow::Result<Invitation> {
        Ok(Invitation { computer, once: Identity::new()? })
    }

    /// The text in the QR code.
    pub fn text(&self) -> String {
        let all = [&[VERSION][..], &self.computer.0, self.once.secret_bytes()].concat();
        format!("{START}{}", BASE32_NOPAD.encode(&all))
    }

    pub fn read(text: &str) -> anyhow::Result<Invitation> {
        let code = text.trim().strip_prefix(START).and_then(|t| BASE32_NOPAD.decode(t.as_bytes()).ok());
        let code = code.ok_or_else(|| anyhow::anyhow!("that isn't a code from Vinile"))?;
        anyhow::ensure!(code.first().is_none_or(|v| *v == VERSION), "that code is from a newer Vinile: update this one");
        anyhow::ensure!(code.len() == 65, "that isn't a whole code from Vinile");
        Ok(Invitation { computer: Key(code[1..33].try_into()?), once: Identity::from_bytes(code[33..].try_into()?)? })
    }

    /// What the phone is called on the network until it is paired.
    pub fn id(&self) -> String {
        self.once.key().to_string()
    }

    /// The QR code: how many squares wide, and which are dark, row by row (without the light
    /// border of 4 squares it needs around it).
    #[cfg(not(target_os = "android"))]
    pub fn squares(&self) -> anyhow::Result<(usize, Vec<bool>)> {
        let code = qrcode::QrCode::with_error_correction_level(self.text(), qrcode::EcLevel::M)?;
        Ok((code.width(), code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect()))
    }
}

/// A code on show, on the computer.
#[derive(Debug)]
pub struct Pairing {
    pub invitation: Invitation,
    pub until: Instant,
}

/// A phone that was just paired.
#[derive(Debug, Clone, PartialEq)]
pub struct Paired {
    pub id: String,
    pub name: String,
    /// Bytes it has for songs.
    pub room: Option<u64>,
}

/// A name another device gave itself, fit to be shown.
pub(crate) fn name(text: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).take(60).collect();
    clean.trim().to_string()
}

impl Computer {
    /// A new code to show.
    pub fn invite(&self) -> anyhow::Result<Pairing> {
        Ok(Pairing { invitation: Invitation::new(self.key())?, until: Instant::now() + self.patience.code })
    }

    /// Pair with the phone that scanned the code and is at `at` ([`crate::find`]). On an error
    /// the code goes on working until its time is up; once this succeeds, it doesn't any more.
    pub fn pair(&self, p: &mut Pairing, at: SocketAddr) -> anyhow::Result<Paired> {
        let mut phone = None;
        let mut again = 0;
        loop {
            anyhow::ensure!(Instant::now() < p.until, "the code is too old: show a new one");
            let Err(e) = self.pair_once(p, at, &mut phone) else { break };
            let Some(Paired { id, .. }) = &phone else { return Err(e) };
            // It was cut off at the very end. Does the phone know this computer already?
            std::thread::sleep(Duration::from_millis(100 << again));
            if self.dial(id, &[at], &Progress::default()).is_ok() {
                break;
            }
            again += 1;
            if again == 4 {
                // It stays known here, in case it is known there. If not, a new code sorts it out.
                return Err(e.context("the phone was lost at the last moment: if it doesn't say it is paired, scan a new code"));
            }
        }
        p.until = Instant::now();
        phone.ok_or_else(|| anyhow::anyhow!("the phone didn't say who it is"))
    }

    fn pair_once(&self, p: &Pairing, at: SocketAddr, phone: &mut Option<Paired>) -> anyhow::Result<()> {
        let mut link = Link::new(connect(at, &self.me, &p.invitation.once.key(), &self.patience)?);
        link.send(&Message::Pair { protocol: PROTOCOL, name: self.name.clone() })?;
        let (id, called, room) = match link.recv()? {
            Message::Paired { protocol, device, name, room } => {
                anyhow::ensure!(protocol == PROTOCOL, "the phone has another version of Vinile: update the older one");
                (device.parse::<Key>()?.to_string(), self::name(&name), room)
            }
            m => return Err(unexpected(&m)),
        };
        // First here, then there: a phone that thinks it is paired is.
        self.add_device(&id, &called)?;
        self.reached(&id, at)?;
        self.has_room(&id, room)?;
        *phone = Some(Paired { id, name: called, room });
        link.send(&Message::Kept)?;
        match link.recv()? {
            Message::Bye => Ok(()),
            m => Err(unexpected(&m)),
        }
    }

    /// Don't know a phone any more, and tell it if it can be reached. What it has stays there,
    /// and what came from it stays here; paired again, they go on where they were.
    pub fn unpair(&self, device: &str, at: &[SocketAddr]) -> anyhow::Result<()> {
        self.remove_device(device)?;
        let tell = || -> anyhow::Result<()> {
            let mut link = Link::new(self.dial(device, at, &Progress::default())?.0);
            link.send(&Message::Unpair)?;
            link.recv().map(drop)
        };
        if let Err(e) = tell() {
            tracing::info!("the phone couldn't be told that it isn't paired any more: {e:#}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_says_what_it_was_made_with() {
        let me = Identity::new().unwrap();
        let i = Invitation::new(me.key()).unwrap();
        let back = Invitation::read(&format!(" {}\n", i.text())).unwrap();
        assert_eq!((back.computer, back.id()), (me.key(), i.id()));
        assert_ne!(Invitation::new(me.key()).unwrap().id(), i.id(), "each is another one");
        assert!(!format!("{i:?}").contains(&i.once.secret()));
        // Compact: capitals, digits and the colon.
        assert!(i.text().bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b':'), "{}", i.text());
        let (wide, squares) = i.squares().unwrap();
        assert!(squares.len() == wide * wide && wide <= 41, "{wide}");
    }

    #[test]
    fn other_codes_are_refused() {
        let i = Invitation::new(Identity::new().unwrap().key()).unwrap().text();
        for bad in ["", "https://example.org", "VINILE:", &i[..i.len() - 8], &i[7..], &format!("{i}AAAAAAAA"), &i.to_lowercase()] {
            assert!(Invitation::read(bad).is_err(), "{bad}");
        }
        let newer = format!("VINILE:{}", BASE32_NOPAD.encode(&[9; 80]));
        assert!(Invitation::read(&newer).unwrap_err().to_string().contains("newer"));
    }

    #[test]
    fn names_fit_to_show() {
        assert_eq!(name("  Poco\u{0} F5\n"), "Poco F5");
        assert_eq!(name(&"x".repeat(5_000)).len(), 60);
    }
}
