//! The phone's door: it waits for its computer, which is the one that connects (a computer often
//! has a firewall, a phone doesn't). Anyone on the network can knock; who can't prove to be the
//! computer hears nothing.

use std::cell::Cell;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::pair::Invitation;
use crate::phone::{Heard, Phone, Synced};
use crate::secure::{Patience, accept};
use crate::wire::{Link, Message, PROTOCOL, unexpected};

/// Where the phone listens, unless something else does already.
pub const PORT: u16 = 28466;
/// What the phone is found by on the network (DNS-SD), with an id and a number in its text
/// record: see [`Announcement`].
pub const SERVICE: &str = "_vinile._tcp";
/// Connections at a time. A sync takes three.
const MOST: usize = 24;

/// What the phone tells the network.
#[derive(Debug, Clone, PartialEq)]
pub struct Announcement {
    /// `id`: the key it will prove to have.
    pub id: String,
    pub port: u16,
    /// `want`: another number each time the phone wants to sync, which it does when this opens.
    pub want: u64,
    /// `hand`: the user pressed the button there, rather than just opening the app.
    pub by_hand: bool,
}

impl Announcement {
    /// The text records.
    pub fn text(&self) -> Vec<(&'static str, String)> {
        let mut t = vec![("id", self.id.clone()), ("want", self.want.to_string())];
        if self.by_hand {
            t.push(("hand", "1".into()));
        }
        t
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// What to announce has changed.
    Announce,
    /// By the name of the computer.
    Paired(String),
    /// The computer doesn't know this phone any more.
    Unpaired,
    SyncStarted,
    Synced(Result<Synced, Broke>),
}

/// A sync that ended early.
#[derive(Debug, Clone, PartialEq)]
pub struct Broke {
    pub why: String,
    /// The connection was lost, so another try can go further. (Not if one side stopped it.)
    pub lost: bool,
}

struct Shared {
    phone: Arc<Phone>,
    patience: Patience,
    tell: Box<dyn Fn(Event) + Send + Sync>,
    address: SocketAddr,
    closed: AtomicBool,
    open: AtomicUsize,
    want: AtomicU64,
    by_hand: AtomicBool,
    invited: Mutex<Option<(Invitation, Instant)>>,
}

/// Open until it is dropped. (What is under way then goes on to its end.)
pub struct Listener {
    shared: Arc<Shared>,
    socket: Arc<TcpListener>,
    waiting: Option<JoinHandle<()>>,
}

impl Listener {
    /// Listen at this address of the phone: that of its Wi-Fi, so nobody knocks from elsewhere.
    pub fn open(phone: Arc<Phone>, at: SocketAddr, patience: Patience, tell: impl Fn(Event) + Send + Sync + 'static) -> io::Result<Listener> {
        let socket = TcpListener::bind(at).or_else(|e| if at.port() == 0 { Err(e) } else { TcpListener::bind((at.ip(), 0)) })?;
        let shared = Arc::new(Shared {
            phone,
            patience,
            tell: Box::new(tell),
            address: socket.local_addr()?,
            closed: AtomicBool::new(false),
            open: AtomicUsize::new(0),
            // Never one it had before: the computer would think it knew.
            want: AtomicU64::new(crate::now_ms() as u64),
            by_hand: AtomicBool::new(false),
            invited: Mutex::new(None),
        });
        let socket = Arc::new(socket);
        let (s, l) = (shared.clone(), socket.clone());
        let waiting = std::thread::Builder::new().name("sync door".into()).spawn(move || s.wait(&l))?;
        Ok(Listener { shared, socket, waiting: Some(waiting) })
    }

    /// Where it listens, to be typed in on the computer if it doesn't find the phone.
    pub fn address(&self) -> SocketAddr {
        self.shared.address
    }

    /// Connections there are now.
    pub fn open_connections(&self) -> usize {
        self.shared.open.load(Ordering::SeqCst)
    }

    /// What to tell the network now. `None`: nothing, the phone has no computer.
    pub fn announcement(&self) -> Option<Announcement> {
        let s = &self.shared;
        let id = match s.invited() {
            Some(i) => i.id(),
            None => s.phone.computer().ok()?.map(|_| s.phone.id().to_string())?,
        };
        Some(Announcement { id, port: s.address.port(), want: s.want.load(Ordering::Relaxed), by_hand: s.by_hand.load(Ordering::Relaxed) })
    }

    /// The code was scanned: for the next minutes, wait for the computer that showed it.
    pub fn pair(&self, i: Invitation) {
        *self.shared.lock() = Some((i, Instant::now() + self.shared.patience.code));
        (self.shared.tell)(Event::Announce);
    }

    /// Stop waiting for it.
    pub fn stop_pairing(&self) {
        *self.shared.lock() = None;
        (self.shared.tell)(Event::Announce);
    }

    /// Ask the computer to sync, as far as it is there to hear it. `by_hand`: it does then even
    /// if it is set not to do so by itself.
    pub fn want_sync(&self, by_hand: bool) {
        self.shared.by_hand.store(by_hand, Ordering::Relaxed);
        self.shared.want.fetch_add(1, Ordering::Relaxed);
        (self.shared.tell)(Event::Announce);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        // SAFETY: the socket is open as long as `self.socket` is. This ends the wait in `accept`.
        unsafe { libc::shutdown(self.socket.as_raw_fd(), libc::SHUT_RD) };
        // So that the port is free for the next one.
        if let Some(w) = self.waiting.take() {
            let _ = w.join();
        }
    }
}

/// Counts a connection for as long as it is there.
struct Open(Arc<Shared>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Option<(Invitation, Instant)>> {
        self.invited.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn invited(&self) -> Option<Invitation> {
        self.lock().as_ref().filter(|(_, until)| Instant::now() < *until).map(|(i, _)| i.clone())
    }

    fn wait(self: Arc<Self>, socket: &TcpListener) {
        loop {
            let knock = socket.accept();
            if self.closed.load(Ordering::SeqCst) {
                return;
            }
            match knock {
                Ok((stream, from)) => {
                    let open = Open(self.clone());
                    if self.open.fetch_add(1, Ordering::SeqCst) >= MOST {
                        tracing::warn!("too many connections: {from} has to wait");
                        continue;
                    }
                    let s = self.clone();
                    let started = std::thread::Builder::new().name("sync".into()).spawn(move || {
                        let _open = open;
                        if let Err(e) = s.answer(stream) {
                            tracing::info!("{from}: {e:#}");
                        }
                    });
                    if let Err(e) = started {
                        tracing::warn!("{from}: {e}");
                    }
                }
                Err(e) => {
                    tracing::warn!("the phone can't be reached for a moment: {e}");
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }

    fn answer(&self, stream: TcpStream) -> anyhow::Result<()> {
        if let Some(i) = self.invited() {
            let mut link = Link::new(accept(stream, &i.once, &i.computer, &self.patience)?);
            return self.pair(&mut link, &i);
        }
        let Some((computer, _)) = self.phone.computer()? else { return Ok(()) };
        let stream = accept(stream, self.phone.identity(), &computer, &self.patience)?;
        let syncs = Cell::new(false);
        let heard = self.phone.handle_with(stream, &|| {
            syncs.set(true);
            (self.tell)(Event::SyncStarted);
        });
        match &heard {
            Ok(Heard::Synced(s)) => (self.tell)(Event::Synced(Ok(s.clone()))),
            Ok(Heard::Unpaired) => {
                (self.tell)(Event::Unpaired);
                (self.tell)(Event::Announce);
            }
            Ok(Heard::Helped | Heard::Nothing) => {}
            // (One of the other connections of a sync may break: the rest does its part.)
            Err(e) if syncs.get() => (self.tell)(Event::Synced(Err(Broke { why: format!("{e:#}"), lost: e.is::<io::Error>() }))),
            Err(_) => {}
        }
        heard.map(drop)
    }

    fn pair<S: io::Read + io::Write>(&self, link: &mut Link<S>, i: &Invitation) -> anyhow::Result<()> {
        let (protocol, name) = match link.recv()? {
            Message::Pair { protocol, name } => (protocol, crate::pair::name(&name)),
            m => return Err(unexpected(&m)),
        };
        // Said all the same, so the computer can say which one to update.
        link.send(&Message::Paired { protocol: PROTOCOL, device: self.phone.id().to_string(), name: self.phone.name().to_string(), room: self.phone.room()? })?;
        anyhow::ensure!(protocol == PROTOCOL, "the computer has another version of Vinile: update the older one");
        match link.recv()? {
            Message::Kept => {}
            m => return Err(unexpected(&m)),
        }
        self.phone.follow(&i.computer, &name)?;
        {
            // Unless another code was scanned meanwhile.
            let mut invited = self.lock();
            if invited.as_ref().is_some_and(|(now, _)| now.id() == i.id()) {
                *invited = None;
            }
        }
        (self.tell)(Event::Paired(name));
        (self.tell)(Event::Announce);
        link.send(&Message::Bye)
    }
}
