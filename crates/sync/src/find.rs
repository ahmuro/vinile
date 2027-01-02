//! Finding the phone: the computer listens for what phones with Vinile tell the network (mDNS).
//! Anyone can claim anything there, so this only says where to knock. Who answers has to prove
//! the key (see [`crate::secure`]).

use std::net::{IpAddr, SocketAddr, SocketAddrV6};

use mdns_sd::{IfKind, ResolvedService, ScopedIp, ServiceDaemon, ServiceEvent};

use crate::listen::SERVICE;

/// A phone that is there, or wants to sync.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    /// Its key, or the one of a pairing code.
    pub id: String,
    /// The likeliest first.
    pub at: Vec<SocketAddr>,
    /// Another number each time it wants to sync.
    pub want: u64,
    /// Its user pressed the button.
    pub by_hand: bool,
}

/// Looks for phones until it is dropped.
pub struct Finder {
    daemon: ServiceDaemon,
}

impl Finder {
    /// `tell` is called on a thread of its own for each phone seen, again when something about
    /// it changes (and at times when nothing did).
    pub fn start(tell: impl Fn(Seen) + Send + 'static) -> anyhow::Result<Finder> {
        Finder::start_on(None, tell)
    }

    /// Only on one interface (for tests: this computer itself).
    pub fn start_on(only: Option<IpAddr>, tell: impl Fn(Seen) + Send + 'static) -> anyhow::Result<Finder> {
        let daemon = ServiceDaemon::new()?;
        // (How often it looks whether the computer has another address. Its own is every 5 s, for
        // as long as Vinile runs.)
        daemon.set_ip_check_interval(30)?;
        if let Some(ip) = only {
            daemon.disable_interface(IfKind::All)?;
            daemon.enable_interface(ip)?;
        }
        let events = daemon.browse(&format!("{SERVICE}.local."))?;
        std::thread::Builder::new().name("find phones".into()).spawn(move || {
            while let Ok(e) = events.recv() {
                if let ServiceEvent::ServiceResolved(s) = e
                    && let Some(seen) = seen(&s)
                {
                    tell(seen);
                }
            }
        })?;
        Ok(Finder { daemon })
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

fn seen(s: &ResolvedService) -> Option<Seen> {
    let id = s.get_property_val_str("id").filter(|id| id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric()))?;
    let want = s.get_property_val_str("want").and_then(|n| n.parse().ok()).unwrap_or(0);
    let by_hand = s.get_property_val_str("hand") == Some("1");
    let mut at: Vec<SocketAddr> = s
        .addresses
        .iter()
        .map(|a| match a {
            // An address of one link means nothing without saying which.
            ScopedIp::V6(v6) if v6.addr().is_unicast_link_local() => SocketAddrV6::new(*v6.addr(), s.port, 0, v6.scope_id().index).into(),
            a => SocketAddr::new(a.to_ip_addr(), s.port),
        })
        .filter(|a| !a.ip().is_unspecified() && !a.ip().is_multicast())
        .collect();
    at.sort_by_key(|a| (a.is_ipv6(), *a));
    // (A phone has a few; a hundred would be someone's joke.)
    at.truncate(8);
    (!at.is_empty() && s.port != 0).then(|| Seen { id: id.to_string(), at, want, by_hand })
}
