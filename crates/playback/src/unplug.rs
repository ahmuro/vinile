//! Telling "the output playing was unplugged" apart from "you chose another output".
//!
//! Unplugging from a sound card's jack (headphones, the line out to your speakers) doesn't
//! remove a device: the card reports that port as unavailable (`EnumRoute`) and the session
//! manager switches the card's active output port (`Route`) to another one that is plugged in,
//! on the same sink. The two reports can arrive in either order. Choosing another port yourself
//! switches the port too, but the old one stays available, so that never counts. Ports that
//! can't tell whether anything is plugged in (S/PDIF) never report an unplug.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// How far apart the two reports of one unplug may arrive.
const PAIR: Duration = Duration::from_secs(2);

pub fn is_headphones(port: &str) -> bool {
    let p = port.to_ascii_lowercase();
    p.contains("headphone") || p.contains("headset")
}

/// Per card (the PipeWire device id) and card device number (`card.profile.device`, which
/// ties a port to a sink).
#[derive(Default)]
pub struct Unplugs {
    /// The active output port of each card device.
    active: HashMap<(u32, i32), String>,
    /// Ports reported unavailable, per card.
    unavailable: HashSet<(u32, String)>,
    /// A switch away from a port that is still marked available: (card, number, port, when).
    switched: Option<(u32, i32, String, Instant)>,
    /// Unplugs already reported (cleared when the port is available again).
    reported: HashSet<(u32, String)>,
}

impl Unplugs {
    /// The active output port of `(card, number)` is `port`. Returns the card device number
    /// and the port just unplugged from it, if that's what this is.
    pub fn port(&mut self, card: u32, number: i32, port: &str, now: Instant) -> Option<(i32, String)> {
        let before = self.active.insert((card, number), port.to_string())?;
        if before == port {
            return None;
        }
        let key = (card, before.clone());
        if self.unavailable.contains(&key) {
            return self.reported.insert(key).then_some((number, before));
        }
        // Perhaps the unplug report is on its way; or you chose another port.
        self.switched = Some((card, number, before, now));
        None
    }

    /// `port` of `card` became available or not. Returns the card device number it was just
    /// unplugged from while playing there.
    pub fn availability(&mut self, card: u32, port: &str, available: bool, now: Instant) -> Option<(i32, String)> {
        let key = (card, port.to_string());
        if available {
            self.unavailable.remove(&key);
            self.reported.remove(&key);
            return None;
        }
        if !self.unavailable.insert(key.clone()) {
            return None;
        }
        // Still the active port (the switch comes next), or the switch came just before.
        let active = self.active.iter().find(|((c, _), p)| *c == card && p.as_str() == port).map(|((_, n), _)| *n);
        let switched = match &self.switched {
            Some((c, n, p, at)) if *c == card && p == port && now.duration_since(*at) <= PAIR => Some(*n),
            _ => None,
        };
        let number = active.or(switched)?;
        self.switched = None;
        self.reported.insert(key).then_some((number, port.to_string()))
    }

    /// The card went away.
    pub fn forget(&mut self, card: u32) {
        self.active.retain(|(c, _), _| *c != card);
        self.unavailable.retain(|(c, _)| *c != card);
        self.reported.retain(|(c, _)| *c != card);
        if self.switched.as_ref().is_some_and(|(c, ..)| *c == card) {
            self.switched = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HP: &str = "analog-output-headphones";
    const LINE: &str = "analog-output-lineout";

    #[test]
    fn unplug_reported_before_the_switch() {
        let (mut u, t) = (Unplugs::default(), Instant::now());
        assert_eq!(u.port(50, 5, HP, t), None);
        assert_eq!(u.availability(50, HP, false, t), Some((5, HP.to_string())));
        // The switch that follows is the same unplug.
        assert_eq!(u.port(50, 5, LINE, t), None);
    }

    #[test]
    fn switch_reported_before_the_unplug() {
        let (mut u, t) = (Unplugs::default(), Instant::now());
        u.port(50, 5, HP, t);
        assert_eq!(u.port(50, 5, LINE, t), None);
        assert_eq!(u.availability(50, HP, false, t + Duration::from_millis(30)), Some((5, HP.to_string())));
    }

    #[test]
    fn choosing_another_port_is_not_an_unplug() {
        let (mut u, t) = (Unplugs::default(), Instant::now());
        u.port(50, 5, HP, t);
        assert_eq!(u.port(50, 5, LINE, t), None);
        // Unplugged much later, while the line out plays: nothing to pause.
        assert_eq!(u.availability(50, HP, false, t + Duration::from_secs(60)), None);
        // Plugged back in and chosen again, then unplugged: that one counts.
        assert_eq!(u.availability(50, HP, true, t + Duration::from_secs(61)), None);
        assert_eq!(u.port(50, 5, HP, t + Duration::from_secs(62)), None);
        assert_eq!(u.availability(50, HP, false, t + Duration::from_secs(63)), Some((5, HP.to_string())));
    }

    #[test]
    fn ports_not_playing_and_other_cards_dont_count() {
        let (mut u, t) = (Unplugs::default(), Instant::now());
        u.port(50, 5, LINE, t);
        // The headphones pulled out while the line out plays.
        assert_eq!(u.availability(50, HP, false, t), None);
        assert_eq!(u.availability(50, HP, true, t), None);
        // Another card switching its port by choice.
        u.port(49, 4, "hdmi-output-0", t);
        assert_eq!(u.port(49, 4, "hdmi-output-1", t), None);
        // The same port name on another card.
        u.port(50, 5, HP, t);
        assert_eq!(u.availability(49, HP, false, t), None);
        // A repeated report is one unplug.
        assert_eq!(u.availability(50, HP, false, t), Some((5, HP.to_string())));
        assert_eq!(u.availability(50, HP, false, t), None);
    }

    #[test]
    fn the_line_out_unplugged_while_it_plays_counts_too() {
        let (mut u, t) = (Unplugs::default(), Instant::now());
        u.port(50, 5, LINE, t);
        assert_eq!(u.availability(50, LINE, false, t), Some((5, LINE.to_string())));
        assert_eq!(u.port(50, 5, HP, t), None);
    }

    #[test]
    fn switching_between_plugged_in_outputs_never_counts() {
        let (mut u, t) = (Unplugs::default(), Instant::now());
        u.availability(50, HP, true, t);
        u.availability(50, LINE, true, t);
        u.port(50, 5, LINE, t);
        for i in 0..4 {
            let p = if i % 2 == 0 { HP } else { LINE };
            assert_eq!(u.port(50, 5, p, t + Duration::from_secs(i)), None);
        }
        // Reported again as available (each re-read of the card): still nothing.
        assert_eq!(u.availability(50, HP, true, t + Duration::from_secs(5)), None);
    }
}
