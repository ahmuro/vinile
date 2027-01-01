//! Connects the player engine to the window: the player bar, the right panel, the playing
//! mark, play history, the saved queue, MPRIS and keyboard shortcuts.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use adw::prelude::*;
use gtk::{gdk, glib};
use serde::{Deserialize, Serialize};

use vinile_library::plays::{End, PlayEvent};
use vinile_playback::decode::SourceInfo;
use vinile_playback::engine::{
    Command, EndReason, Fidelity, GainFn, OutputStatus, PlayRecord, PlayState, Player, PlayerConfig, PlayerEvent,
    Resolver,
};
use vinile_playback::output::{Loss, OutputConfig};
use vinile_playback::queue::{Queue, QueueItem, Repeat};

use crate::app::App;
use crate::bar::Bar;
use crate::nav::Route;
use crate::widgets::{fmt_duration, toggle_class};

/// Wait this long after the last drag step before seeking.
const SEEK_DEBOUNCE: Duration = Duration::from_millis(120);
/// After a seek or a volume change, ignore the old values still coming back for a moment.
const HOLD: Duration = Duration::from_millis(500);
/// A new bit-perfect verdict must hold this long before it is shown (no flicker on reopen).
const FIDELITY_SETTLE: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Panel {
    #[default]
    None,
    Info,
    Queue,
    Lyrics,
    /// Info above, lyrics below.
    InfoLyrics,
}

impl Panel {
    fn has_info(self) -> bool {
        matches!(self, Panel::Info | Panel::InfoLyrics)
    }
    fn has_lyrics(self) -> bool {
        matches!(self, Panel::Lyrics | Panel::InfoLyrics)
    }
    /// Whether `part` (Info, Lyrics or Queue) is part of this panel.
    fn shows(self, part: Panel) -> bool {
        match part {
            Panel::Info => self.has_info(),
            Panel::Lyrics => self.has_lyrics(),
            p => self == p,
        }
    }
    fn with(info: bool, lyrics: bool) -> Panel {
        match (info, lyrics) {
            (true, true) => Panel::InfoLyrics,
            (true, false) => Panel::Info,
            (false, true) => Panel::Lyrics,
            (false, false) => Panel::None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    queue: Queue,
    position: f64,
}

#[derive(Default)]
struct State {
    /// Library id of the audible track.
    now: Option<i64>,
    info: Option<SourceInfo>,
    play_state: PlayState,
    panel: Panel,
    /// The info panel shows this track instead of the playing one.
    info_track: Option<i64>,
    /// The lyrics panel shows this track instead of the playing one.
    lyrics_track: Option<i64>,
    /// The queue panel shows the history instead of what comes next.
    queue_history: bool,
    bar_palette: Option<String>,
    pending_seek: Option<(f64, Instant)>,
    seek_hold_until: Option<Instant>,
    pending_volume: Option<(f32, Instant)>,
    volume_hold_until: Option<Instant>,
    muted: bool,
    output: Option<OutputStatus>,
    fidelity_shown: Option<Fidelity>,
    fidelity_candidate: Option<(Fidelity, Instant)>,
    queue_dirty: Option<Instant>,
    last_save: Option<Instant>,
    /// True while the controller itself sets a scale's value.
    updating: bool,
    shut_down: bool,
}

pub struct PlayerUi {
    pub player: Player,
    app: Weak<App>,
    pub bar: Bar,
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    panel_slot: gtk::Box,
    st: RefCell<State>,
    state_file: PathBuf,
    mpris: RefCell<Option<Rc<mpris_server::Player>>>,
    lyrics_view: RefCell<Option<Rc<crate::panels::LyricsView>>>,
}

impl PlayerUi {
    /// The bar's cover was clicked: the cover view opens, or closes if open.
    pub fn cover_clicked(&self) {
        if crate::coverview::is_open() {
            crate::coverview::close();
        } else {
            crate::coverview::open(&self.app());
        }
    }

    /// Library ids of what the queue shows before the current track, and the current track
    /// (radio picks up from here after a restart).
    pub fn queue_played_ids(&self) -> Vec<i64> {
        let q = self.player.queue();
        q.earlier().iter().map(|i| i.track_id).chain(q.current().map(|i| i.track_id)).collect()
    }

    /// The track the Info panel shows (a chosen one, or what is playing).
    pub fn info_track_id(&self) -> Option<i64> {
        let st = self.st.borrow();
        st.info_track.or(st.now)
    }

    /// Library ids in "Next in queue".
    pub fn up_next_ids(&self) -> Vec<i64> {
        self.player.queue().up_next().map(|i| i.track_id).collect()
    }

    pub fn start(app: &Rc<App>, mut output: OutputConfig) -> anyhow::Result<Rc<PlayerUi>> {
        let lib = app.lib.clone();
        let resolver: Resolver = Arc::new(move |item: &QueueItem| {
            let c = lib.reader().ok()?;
            let rel: String = c
                .query_row("SELECT path FROM tracks WHERE id = ?1 AND missing_since IS NULL", [item.track_id], |r| r.get(0))
                .ok()?;
            Some(lib.root().join(rel))
        });
        let table = app.gain.clone();
        let gain: GainFn = Arc::new(move |item: &QueueItem| table.gain(item.track_id));
        if output.target.is_none() {
            output.target = app.settings.borrow().output_device.clone();
        }
        let player = Player::start(PlayerConfig { output, resolver: Some(resolver), gain: Some(gain) })?;
        player.send(Command::SetPauseOnLoss(app.settings.borrow().pause_on_device_loss));
        let ui = Rc::new(PlayerUi {
            player,
            app: Rc::downgrade(app),
            bar: app.bar.clone(),
            window: app.window.clone(),
            toasts: app.toasts.clone(),
            panel_slot: app.panel_slot.clone(),
            st: RefCell::new(State::default()),
            state_file: app.lib.paths().data.join("playback.json"),
            mpris: RefCell::new(None),
            lyrics_view: RefCell::new(None),
        });
        ui.connect_bar();
        ui.connect_keys();
        ui.show_track(None);
        ui.restore();
        let weak = Rc::downgrade(&ui);
        glib::timeout_add_local(Duration::from_millis(100), move || match weak.upgrade() {
            Some(c) => {
                c.tick();
                if let Some(app) = c.app.upgrade() {
                    app.poll_library();
                    app.poll_online();
                    app.poll_analysis();
                }
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        Ok(ui)
    }

    pub(crate) fn app(&self) -> Rc<App> {
        self.app.upgrade().expect("app alive")
    }

    pub fn send(&self, cmd: Command) {
        // The cover view slides the next album in from the side it was asked for.
        match cmd {
            Command::Next => crate::coverview::heading(1.0),
            Command::Previous => crate::coverview::heading(-1.0),
            _ => {}
        }
        self.player.send(cmd);
    }

    /// Store index of a queue item (by id; a moved file keeps its id).
    pub fn index_of(&self, item: &QueueItem) -> Option<usize> {
        let s = self.app().store();
        s.track_ix.get(&item.track_id).copied().or_else(|| s.path_ix.get(&item.path).copied())
    }

    pub fn now_id(&self) -> Option<i64> {
        self.st.borrow().now
    }

    pub fn now_index(&self) -> Option<usize> {
        let id = self.st.borrow().now?;
        self.app().store().track_ix.get(&id).copied()
    }

    /// The library snapshot was rebuilt: indices changed, redraw what shows tracks.
    pub fn store_changed(&self) {
        self.show_track(self.now_index());
        self.refresh_panel(Panel::Info);
        self.refresh_panel(Panel::Queue);
    }

    // ------------------------------------------------------------------ player bar

    fn connect_bar(self: &Rc<Self>) {
        let b = &self.bar;
        let w = Rc::downgrade(self);
        let with = move |f: fn(&PlayerUi)| {
            let w = w.clone();
            move |_: &gtk::Button| {
                if let Some(c) = w.upgrade() {
                    f(&c)
                }
            }
        };
        // The cover opens the cover view (the sleeve, front and back), and closes it again.
        b.cover.set_tooltip_text(Some("Look at the cover"));
        let open = gtk::GestureClick::new();
        open.set_button(gdk::BUTTON_PRIMARY);
        let wc = Rc::downgrade(self);
        open.connect_released(move |_, _, _, _| {
            if let Some(c) = wc.upgrade() {
                c.cover_clicked();
            }
        });
        b.cover.add_controller(open);
        if let Some(o) = b.cover.parent() {
            let wc = Rc::downgrade(self);
            crate::a11y::clickable(&o, "Look at the cover", move || {
                if let Some(c) = wc.upgrade() {
                    c.cover_clicked();
                }
            });
        }
        b.play.connect_clicked(with(|c| c.send(Command::PlayPause)));
        b.prev.connect_clicked(with(|c| c.send(Command::Previous)));
        b.next.connect_clicked(with(|c| c.send(Command::Next)));
        b.shuffle.connect_clicked(with(|c| {
            let on = c.player.queue().shuffle();
            c.send(Command::SetShuffle(!on));
        }));
        b.repeat.connect_clicked(with(|c| {
            let next = match c.player.queue().repeat() {
                Repeat::Off => Repeat::All,
                Repeat::All => Repeat::One,
                Repeat::One => Repeat::Off,
            };
            c.send(Command::SetRepeat(next));
        }));
        b.mute.connect_clicked(with(|c| {
            let m = !c.st.borrow().muted;
            c.send(Command::SetMute(m));
        }));
        b.queue.connect_clicked(with(|c| c.toggle_panel(Panel::Queue)));
        b.lyrics.connect_clicked(with(|c| c.toggle_panel(Panel::Lyrics)));
        b.info.connect_clicked(with(|c| {
            c.st.borrow_mut().info_track = None;
            c.toggle_panel(Panel::Info)
        }));
        b.like.connect_clicked(with(|c| c.app().toggle_like_playing()));
        let w = Rc::downgrade(self);
        b.more.connect_clicked(move |btn| {
            let Some(c) = w.upgrade() else { return };
            let Some(t) = c.now_index() else { return };
            let app = c.app();
            let sec = crate::table::Section::from_tracks(&app, "now-playing", &[t], true);
            crate::menu::track_menu(&app, &[(sec, 0)], btn.upcast_ref(), None);
        });
        // The title leads to what is playing from (the menu has "Go to album"), the artist to
        // the artist.
        for (l, artist) in [(b.title.upcast_ref::<gtk::Widget>(), false), (b.artist.upcast_ref(), true)] {
            let w = Rc::downgrade(self);
            let go = Rc::new(move || {
                let Some(c) = w.upgrade() else { return };
                let app = c.app();
                if !artist {
                    app.show_playing_source();
                    return;
                }
                let store = app.store();
                let Some(t) = c.now_index() else { return };
                let r = store.tracks[t].credits.first().map(|(id, _)| Route::Artist(*id));
                drop(store);
                if let Some(r) = r {
                    app.go(r);
                }
            });
            let click = gtk::GestureClick::new();
            let g = go.clone();
            click.connect_released(move |_, _, _, _| g());
            l.add_controller(click);
            l.set_cursor_from_name(Some("pointer"));
            // Links to a screen reader (see `bar.rs`); Tab stops on them, Enter follows them.
            l.set_focusable(true);
            l.set_focus_on_click(false);
            crate::a11y::on_enter(l, move || go());
        }
        crate::a11y::name(&b.seek, "Position");
        crate::a11y::name(&b.volume, "Volume");
        // Read out as times and percents, not as the sliders' numbers.
        let (seek, dur) = (b.seek.downgrade(), b.dur.downgrade());
        b.pos.connect_label_notify(move |p| {
            if let (Some(s), Some(d)) = (seek.upgrade(), dur.upgrade()) {
                crate::a11y::value_text(&s, &format!("{} of {}", p.text(), d.text()));
            }
        });
        b.volume.connect_value_changed(|v| crate::a11y::value_text(v, &format!("{:.0}%", v.value() * 100.0)));

        let w = Rc::downgrade(self);
        b.seek.connect_change_value(move |_, _, v| {
            if let Some(c) = w.upgrade() {
                let mut st = c.st.borrow_mut();
                if !st.updating {
                    st.pending_seek = Some((v, Instant::now()));
                    st.seek_hold_until = Some(Instant::now() + HOLD);
                    drop(st);
                    c.bar.pos.set_text(&fmt_duration(v));
                }
            }
            glib::Propagation::Proceed
        });
        let w = Rc::downgrade(self);
        b.volume.connect_change_value(move |_, _, v| {
            if let Some(c) = w.upgrade() {
                let mut st = c.st.borrow_mut();
                if !st.updating {
                    st.pending_volume = Some((v.clamp(0.0, 1.0) as f32, Instant::now()));
                    st.volume_hold_until = Some(Instant::now() + HOLD);
                }
            }
            glib::Propagation::Proceed
        });
    }

    fn show_track(&self, idx: Option<usize>) {
        let app = self.app();
        let store = app.store();
        let b = &self.bar;
        let t = idx.map(|i| &store.tracks[i]);
        match t.and_then(|t| t.art.as_ref()) {
            Some(art) => {
                b.cover.remove_css_class("empty");
                b.cover.set_paintable(Some(&art.thumb()));
            }
            // An empty sleeve (nothing playing, or no cover), so the text sits beside something.
            None => {
                b.cover.add_css_class("empty");
                b.cover.set_icon_name(Some("vinile-sleeve-symbolic"));
            }
        }
        b.title.set_text(t.map(|t| t.title.as_str()).unwrap_or("Nothing playing"));
        b.title.set_tooltip_text(t.is_some().then(|| crate::source::tooltip(&app, app.playing_context().as_deref())).as_deref());
        b.artist.set_text(t.map(|t| t.artist.as_str()).unwrap_or(""));
        b.artist.set_tooltip_text(t.map(|t| t.artist.as_str()));
        b.tech.set_text(&t.map(|t| t.quality()).unwrap_or_default());
        // Only the title line while nothing plays, centred beside the cover.
        b.artist.set_visible(t.is_some());
        b.techrow.set_visible(t.is_some());
        let dur = t.map(|t| t.duration).unwrap_or(0.0);
        self.set_scale(&b.seek, 0.0, Some(dur.max(1.0)));
        b.seek.set_sensitive(t.is_some());
        b.dur.set_text(&fmt_duration(dur));
        b.pos.set_text(&fmt_duration(0.0));
        b.like.set_visible(t.is_some());
        b.more.set_visible(t.is_some());
        // The bar takes the playing track's colours.
        let pal = t.and_then(|t| t.art.as_ref()).map(|a| app.palettes.header_class(&a.palette));
        let mut st = self.st.borrow_mut();
        if let Some(old) = st.bar_palette.take() {
            self.window.remove_css_class(&old);
        }
        if let Some(p) = pal {
            self.window.add_css_class(&p);
            st.bar_palette = Some(p);
        }
        drop(st);
        drop(store);
        self.show_like();
        app.rebind_rows();
    }

    pub fn show_like(&self) {
        let app = self.app();
        let liked = self.now_index().is_some_and(|t| app.store().liked(t));
        self.bar.like.set_icon_name(if liked { "vinile-heart-filled-symbolic" } else { "vinile-heart-symbolic" });
        self.bar.like.set_tooltip_text(Some(if liked { "Remove like (Ctrl+L)" } else { "Like (Ctrl+L)" }));
        toggle_class(&self.bar.like, "liked", liked);
    }

    fn set_scale(&self, s: &gtk::Scale, v: f64, upper: Option<f64>) {
        self.st.borrow_mut().updating = true;
        if let Some(u) = upper {
            s.set_range(0.0, u);
        }
        s.set_value(v);
        self.st.borrow_mut().updating = false;
    }

    fn show_state(&self, s: PlayState) {
        let b = &self.bar;
        let (icon, tip) = match s {
            PlayState::Playing => ("media-playback-pause-symbolic", "Pause (Space)"),
            _ => ("media-playback-start-symbolic", "Play (Space)"),
        };
        b.play.set_icon_name(icon);
        b.play.set_tooltip_text(Some(tip));
        if s == PlayState::Stopped {
            self.show_fidelity(None);
        }
    }

    fn show_queue_modes(&self) {
        let (shuffle, repeat) = {
            let q = self.player.queue();
            (q.shuffle(), q.repeat())
        };
        let b = &self.bar;
        toggle_class(&b.shuffle, "on", shuffle);
        b.shuffle.set_tooltip_text(Some(if shuffle { "Shuffle: on" } else { "Shuffle: off" }));
        let (icon, tip, on) = match repeat {
            Repeat::Off => ("media-playlist-repeat-symbolic", "Repeat: off", false),
            Repeat::All => ("media-playlist-repeat-symbolic", "Repeat: all", true),
            Repeat::One => ("media-playlist-repeat-song-symbolic", "Repeat: this track", true),
        };
        b.repeat.set_icon_name(icon);
        b.repeat.set_tooltip_text(Some(tip));
        toggle_class(&b.repeat, "on", on);
    }

    fn show_output(&self, o: &OutputStatus) {
        let b = &self.bar;
        let hold = self.st.borrow().volume_hold_until.is_some_and(|t| Instant::now() < t);
        if let Some(s) = &o.sink {
            if !hold {
                self.set_scale(&b.volume, s.volume as f64, None);
            }
            self.st.borrow_mut().muted = s.mute;
            let icon = if s.mute || s.volume <= 0.001 {
                "audio-volume-muted-symbolic"
            } else if s.volume < 0.34 {
                "audio-volume-low-symbolic"
            } else if s.volume < 0.67 {
                "audio-volume-medium-symbolic"
            } else {
                "audio-volume-high-symbolic"
            };
            b.mute.set_icon_name(icon);
            // PipeWire can refuse to let Vinile change a device's volume (an app in a sandbox
            // that doesn't say it manages audio): show the volume, but don't offer to change it.
            b.volume.set_sensitive(s.volume_control);
            b.mute.set_sensitive(s.volume_control);
            if s.volume_control {
                b.mute.set_tooltip_text(Some(&format!(
                    "{} — {}",
                    if s.mute { "Unmute device" } else { "Mute device" },
                    s.description
                )));
                b.volume.set_tooltip_text(Some(&format!("Device volume: {} ({:.0}%)", s.description, s.volume * 100.0)));
            } else {
                let why = format!(
                    "Device volume: {} ({:.0}%{}). Vinile isn't allowed to change it here: use the system's volume control.",
                    s.description,
                    s.volume * 100.0,
                    if s.mute { ", muted" } else { "" }
                );
                b.mute.set_tooltip_text(Some(&why));
                b.volume.set_tooltip_text(Some(&why));
            }
        }
        let mut st = self.st.borrow_mut();
        let f = o.fidelity.clone();
        match &f {
            // While paused there is nothing to judge: keep showing the last verdict.
            Fidelity::Unknown if st.play_state != PlayState::Stopped => {}
            _ => {
                if st.fidelity_candidate.as_ref().map(|c| &c.0) != Some(&f) {
                    st.fidelity_candidate = Some((f, Instant::now()));
                }
            }
        }
        st.output = Some(o.clone());
    }

    fn show_fidelity(&self, f: Option<&Fidelity>) {
        let b = &self.bar;
        let lossless = self.st.borrow().info.as_ref().map(|i| i.lossless).unwrap_or(true);
        match f {
            Some(Fidelity::BitPerfect) => {
                b.bp.set_text("Bit-perfect");
                toggle_class(&b.bp, "warn", false);
                toggle_class(&b.bp_dot, "warn", false);
                let rate = self.st.borrow().output.as_ref().map(|o| o.graph_rate).unwrap_or(0);
                let mut tip = format!(
                    "The device receives exactly the decoded samples: it runs at {} like the file, the volume is set on the device, nothing resamples or mixes.",
                    vinile_playback::engine::khz(rate)
                );
                if !lossless {
                    tip.push_str("\nFor MP3/AAC this means the decoder's output, unaltered.");
                }
                b.bp_box.set_tooltip_text(Some(&tip));
                b.bp_box.set_visible(true);
            }
            Some(Fidelity::Altered(why)) => {
                b.bp.set_text("Not bit-perfect");
                toggle_class(&b.bp, "warn", true);
                toggle_class(&b.bp_dot, "warn", true);
                b.bp_box.set_tooltip_text(Some(&why.join("\n")));
                b.bp_box.set_visible(true);
            }
            _ => b.bp_box.set_visible(false),
        }
        self.st.borrow_mut().fidelity_shown = f.cloned();
    }

    // ------------------------------------------------------------------ panels

    /// Open or close one part (Info, Lyrics or Queue). Info and Lyrics can be open together.
    fn toggle_panel(&self, part: Panel) {
        let cur = if self.panel_slot.first_child().is_some() { self.st.borrow().panel } else { Panel::None };
        let next = match part {
            Panel::Info => Panel::with(!cur.has_info(), cur.has_lyrics()),
            Panel::Lyrics => Panel::with(cur.has_info(), !cur.has_lyrics()),
            Panel::Queue if cur == Panel::Queue => Panel::None,
            p => p,
        };
        if part == Panel::Info && next.has_info() {
            self.st.borrow_mut().info_track = None;
        }
        if part == Panel::Lyrics && next.has_lyrics() {
            self.st.borrow_mut().lyrics_track = None;
        }
        self.set_panel(next);
    }

    pub fn current_panel(&self) -> Panel {
        if self.panel_slot.first_child().is_some() { self.st.borrow().panel } else { Panel::None }
    }

    /// Show the info panel for a track (`None`: the playing one).
    pub fn show_info(&self, track: Option<i64>) {
        // Asking again for the track already shown closes it.
        let cur = self.current_panel();
        let shown = {
            let st = self.st.borrow();
            st.info_track.or(st.now)
        };
        let target = track.or(self.now_id());
        if cur.has_info() && shown == target {
            self.set_panel(Panel::with(false, cur.has_lyrics()));
            return;
        }
        self.st.borrow_mut().info_track = track;
        self.set_panel(Panel::with(true, cur.has_lyrics()));
    }

    /// Show the lyrics of a track (`None`: the playing one).
    pub fn show_lyrics(&self, track: Option<i64>) {
        let cur = self.current_panel();
        let target = track.filter(|t| Some(*t) != self.now_id());
        self.st.borrow_mut().lyrics_track = target;
        self.set_panel(Panel::with(cur.has_info(), true));
    }

    pub fn set_panel(&self, p: Panel) {
        self.st.borrow_mut().panel = p;
        let slot = &self.panel_slot;
        while let Some(c) = slot.first_child() {
            slot.remove(&c);
        }
        *self.lyrics_view.borrow_mut() = None;
        let close = |part: Panel| -> Rc<dyn Fn()> {
            let w = self.app.clone();
            Rc::new(move || {
                if let Some(app) = w.upgrade() {
                    app.player().toggle_panel(part);
                }
            })
        };
        let app = self.app();
        let info = p.has_info().then(|| {
            let (target, info) = {
                let st = self.st.borrow();
                (st.info_track.or(st.now), st.info.clone())
            };
            let idx = target.and_then(|id| app.store().track_ix.get(&id).copied());
            let playing = target.is_some() && target == self.now_id();
            crate::panels::info_panel(&app, idx, if playing { info } else { None }, close(Panel::Info))
        });
        let lyrics = p.has_lyrics().then(|| {
            let target = {
                let st = self.st.borrow();
                st.lyrics_track.or(st.now)
            };
            let idx = target.and_then(|id| app.store().track_ix.get(&id).copied());
            let playing = target.is_some() && target == self.now_id();
            let (w, view) = crate::panels::lyrics_panel(&app, idx, playing, close(Panel::Lyrics));
            *self.lyrics_view.borrow_mut() = view;
            w
        });
        match (info, lyrics) {
            (Some(i), Some(l)) => {
                let paned = gtk::Paned::new(gtk::Orientation::Vertical);
                paned.add_css_class("sn-panes");
                paned.set_start_child(Some(&i));
                paned.set_end_child(Some(&l));
                paned.set_resize_start_child(true);
                paned.set_resize_end_child(true);
                paned.set_shrink_start_child(false);
                paned.set_shrink_end_child(false);
                let pw = paned.downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(p) = pw.upgrade() {
                        p.set_position(p.height() * 2 / 5);
                    }
                });
                slot.append(&paned);
            }
            (Some(w), None) | (None, Some(w)) => slot.append(&w),
            (None, None) => {
                if p == Panel::Queue {
                    let history = self.st.borrow().queue_history;
                    slot.append(&crate::panels::queue_panel(&app, self, history, close(Panel::Queue)));
                }
            }
        }
        toggle_class(&self.bar.info, "on", p.has_info());
        toggle_class(&self.bar.lyrics, "on", p.has_lyrics());
        toggle_class(&self.bar.queue, "on", p == Panel::Queue);
        // Follow the playing position at once.
        if let Some(v) = self.lyrics_view.borrow().as_ref() {
            v.update(self.player.status().position_secs);
        }
    }

    /// Lyrics finished loading for these tracks.
    pub fn lyrics_arrived(&self, ids: &[i64]) {
        let target = {
            let st = self.st.borrow();
            st.lyrics_track.or(st.now)
        };
        if target.is_some_and(|t| ids.contains(&t)) {
            self.refresh_panel(Panel::Lyrics);
        }
    }

    pub fn refresh_lyrics(&self) {
        self.refresh_panel(Panel::Lyrics);
    }

    /// The timing nudge of the lyrics shown (seconds).
    pub fn lyrics_offset(&self) -> f64 {
        self.lyrics_view.borrow().as_ref().map(|v| v.offset()).unwrap_or(0.0)
    }

    /// Open the queue (not its history view); true when it was already showing.
    pub fn show_queue(&self) -> bool {
        let shown = self.current_panel() == Panel::Queue && !self.st.borrow().queue_history;
        if !shown {
            self.st.borrow_mut().queue_history = false;
            self.set_panel(Panel::Queue);
        }
        shown
    }

    pub fn toggle_queue_history(&self) {
        let h = !self.st.borrow().queue_history;
        self.st.borrow_mut().queue_history = h;
        self.refresh_panel(Panel::Queue);
    }

    pub fn refresh_panel(&self, which: Panel) {
        let p = self.st.borrow().panel;
        if p.shows(which) && self.panel_slot.first_child().is_some() {
            self.set_panel(p);
        }
    }

    // ------------------------------------------------------------------ events

    fn tick(&self) {
        while let Ok(ev) = self.player.events().try_recv() {
            self.on_event(ev);
        }
        let now = Instant::now();
        // Debounced seek / volume from the sliders.
        let seek = {
            let mut st = self.st.borrow_mut();
            match st.pending_seek {
                Some((v, t)) if now.duration_since(t) >= SEEK_DEBOUNCE => {
                    st.pending_seek = None;
                    st.seek_hold_until = Some(now + HOLD);
                    Some(v)
                }
                _ => None,
            }
        };
        if let Some(v) = seek {
            self.send(Command::Seek(v));
        }
        let vol = {
            let mut st = self.st.borrow_mut();
            match st.pending_volume {
                Some((v, t)) if now.duration_since(t) >= Duration::from_millis(40) => {
                    st.pending_volume = None;
                    Some(v)
                }
                _ => None,
            }
        };
        if let Some(v) = vol {
            self.send(Command::SetVolume(v));
        }
        // Position.
        let status = self.player.status();
        let hold = {
            let st = self.st.borrow();
            st.pending_seek.is_some() || st.seek_hold_until.is_some_and(|t| now < t)
        };
        if !hold && status.item.is_some() {
            self.set_scale(&self.bar.seek, status.position_secs, None);
            self.bar.pos.set_text(&fmt_duration(status.position_secs));
        }
        let view = self.lyrics_view.borrow().clone();
        if let Some(v) = view.filter(|v| Some(v.track_id()) == self.now_id()) {
            v.update(status.position_secs);
        }
        if let Some(m) = self.mpris.borrow().as_ref() {
            m.set_position(mpris_server::Time::from_micros((status.position_secs * 1e6) as i64));
        }
        // Settle the bit-perfect verdict.
        let show = {
            let st = self.st.borrow();
            match &st.fidelity_candidate {
                Some((f, t)) if now.duration_since(*t) >= FIDELITY_SETTLE && st.fidelity_shown.as_ref() != Some(f) => {
                    Some(f.clone())
                }
                _ => None,
            }
        };
        if let Some(f) = show {
            self.show_fidelity(Some(&f));
        }
        // Save the queue: soon after it changes, and every 10 s while playing.
        let save = {
            let st = self.st.borrow();
            st.queue_dirty.is_some_and(|t| now.duration_since(t) > Duration::from_secs(1))
                || (st.play_state == PlayState::Playing
                    && st.last_save.is_none_or(|t| now.duration_since(t) > Duration::from_secs(10)))
        };
        if save {
            self.save();
        }
    }

    fn on_event(&self, ev: PlayerEvent) {
        match ev {
            PlayerEvent::TrackChanged(t) => {
                let (idx, id, info) = match t {
                    Some((item, info)) => (self.index_of(&item), Some(item.track_id), Some(info)),
                    None => (None, None, None),
                };
                {
                    let mut st = self.st.borrow_mut();
                    st.now = id;
                    st.info = info;
                }
                self.show_track(idx);
                let (info_fixed, lyrics_fixed) = {
                    let st = self.st.borrow();
                    (st.info_track.is_some(), st.lyrics_track.is_some())
                };
                // Rebuild the panel if a part of it follows the playing track.
                let p = self.current_panel();
                if (p.has_info() && !info_fixed) || (p.has_lyrics() && !lyrics_fixed) {
                    self.set_panel(p);
                }
                if let Some(i) = idx {
                    self.app().send_now_playing(i);
                }
                crate::coverview::track_changed(&self.app());
                if let Some(id) = id {
                    self.app().radio_track_changed(id);
                }
                self.refresh_panel(Panel::Queue);
                crate::mpris::update_metadata(self, idx);
                crate::tray::changed(&self.app());
                self.app().update_play_buttons();
                crate::desktop::track_changed(&self.app());
            }
            PlayerEvent::StateChanged(s) => {
                self.st.borrow_mut().play_state = s;
                self.show_state(s);
                crate::mpris::update_state(self, s);
                crate::tray::changed(&self.app());
                self.app().update_play_buttons();
                crate::desktop::state_changed(&self.app(), s);
            }
            PlayerEvent::Played(r) => self.record(r),
            PlayerEvent::QueueChanged => {
                if self.now_index().is_some() {
                    let app = self.app();
                    self.bar.title.set_tooltip_text(Some(&crate::source::tooltip(&app, app.playing_context().as_deref())));
                    app.autoplay_check();
                }
                self.show_queue_modes();
                self.refresh_panel(Panel::Queue);
                self.st.borrow_mut().queue_dirty = Some(Instant::now());
                crate::mpris::update_modes(self);
                self.app().update_play_buttons();
            }
            PlayerEvent::Seeked(p) => {
                self.st.borrow_mut().seek_hold_until = Some(Instant::now() + Duration::from_millis(150));
                self.set_scale(&self.bar.seek, p, None);
                self.bar.pos.set_text(&fmt_duration(p));
                crate::mpris::seeked(self, p);
            }
            PlayerEvent::Output(o) => {
                self.show_output(&o);
                if let Some(s) = &o.sink {
                    crate::mpris::update_volume(self, s.volume as f64);
                }
            }
            PlayerEvent::Devices(d) => {
                let app = self.app();
                *app.devices.borrow_mut() = d;
                if app.route() == Route::Settings {
                    app.refresh();
                }
            }
            PlayerEvent::Error { item, message } => {
                let what = item.and_then(|i| self.index_of(&i)).map(|i| self.app().store().tracks[i].title.clone());
                let text = match what {
                    Some(t) => format!("Skipped “{t}”: {message}"),
                    None => message,
                };
                let toast = adw::Toast::new(&glib::markup_escape_text(&text));
                toast.set_timeout(5);
                self.toasts.add_toast(toast);
            }
            PlayerEvent::DeviceLost(loss) => {
                let text = match loss {
                    Loss::Device(name) => format!("Paused: {name} went away"),
                    Loss::Unplugged(port) if vinile_playback::unplug::is_headphones(&port) => {
                        "Paused: the headphones were unplugged".to_string()
                    }
                    Loss::Unplugged(port) => format!("Paused: {port} was unplugged"),
                };
                crate::desktop::tell(&self.app(), &text);
            }
        }
    }

    fn record(&self, r: PlayRecord) {
        let app = self.app();
        let end = match r.end {
            EndReason::Finished => End::Finished,
            EndReason::Next => End::Next,
            EndReason::Interrupted => End::Interrupted,
            EndReason::Stopped => End::Stopped,
        };
        let ev = PlayEvent {
            track_id: r.item.track_id,
            started_at_ms: r.started_at.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0),
            ms_played: (r.played_secs * 1000.0).round() as i64,
            duration_ms: r.duration_secs.map(|d| (d * 1000.0).round() as i64),
            context: r.context_id,
            end,
        };
        let radio = ev.context.as_deref().is_some_and(|c| c.starts_with("radio:"));
        match app.lib.record_play(&ev) {
            Ok(o) => {
                if let Some(c) = ev.context.as_deref() {
                    app.note_played(c, ev.track_id, ev.started_at_ms, r.position_secs, r.duration_secs, matches!(r.end, EndReason::Finished | EndReason::Next));
                }
                if o.skipped && radio {
                    app.radio_skipped(ev.track_id);
                }
                tracing::info!("played track {} for {:.1}s ({:?}): counted {} skipped {}", r.item.track_id, r.played_secs, r.end, o.counted, o.skipped);
                if o.counted
                    && let Some(&t) = app.store().track_ix.get(&r.item.track_id) {
                        app.send_scrobble(t, ev.started_at_ms / 1000);
                    }
            }
            Err(e) => tracing::warn!("could not record a play: {e}"),
        }
        let shown = { let st = self.st.borrow(); st.info_track.or(st.now) };
        if shown == Some(r.item.track_id) {
            self.refresh_panel(Panel::Info);
        }
    }

    // ------------------------------------------------------------------ saved queue

    pub fn save(&self) {
        let mut st = self.st.borrow_mut();
        st.queue_dirty = None;
        st.last_save = Some(Instant::now());
        drop(st);
        let path = &self.state_file;
        let saved = Saved { queue: self.player.queue().clone(), position: self.player.status().position_secs };
        let Ok(json) = serde_json::to_vec(&saved) else { return };
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, path)).is_err() {
            tracing::warn!("could not save the queue to {}", path.display());
        }
    }

    fn restore(&self) {
        let path = &self.state_file;
        let Ok(bytes) = std::fs::read(path) else { return };
        let Ok(saved) = serde_json::from_slice::<Saved>(&bytes) else {
            tracing::warn!("ignoring an unreadable saved queue");
            return;
        };
        if saved.queue.current().is_some() {
            self.send(Command::Restore { queue: Box::new(saved.queue), position: saved.position });
        }
    }

    // ------------------------------------------------------------------ keyboard

    fn connect_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        // Capture phase: seen before the focused widget (a focused row or button would
        // otherwise eat Space); text fields still get their keys (checked below).
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(c) = w.upgrade() else { return glib::Propagation::Proceed };
            let app = c.app();
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
            let alt = mods.contains(gdk::ModifierType::ALT_MASK);
            let typing = gtk::prelude::GtkWindowExt::focus(&c.window)
                .is_some_and(|f| f.type_().is_a(gtk::Editable::static_type()) || f.type_().is_a(gtk::Text::static_type()));
            // The cover view takes Escape (close) and F (flip) while it is open.
            if crate::coverview::is_open() && !ctrl && !alt {
                match key {
                    gdk::Key::Escape => {
                        crate::coverview::close();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::f | gdk::Key::F => {
                        crate::coverview::flip();
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            // Keys that work even while typing.
            let handled = match (key, ctrl, shift, alt) {
                (gdk::Key::k | gdk::Key::K, true, false, false) => {
                    app.go(Route::Search);
                    if let Some(p) = app.focus_widget() {
                        p.grab_focus();
                    }
                    true
                }
                (gdk::Key::f | gdk::Key::F, true, false, false) => app.focus_filter(),
                (gdk::Key::comma, true, false, false) => {
                    app.go(Route::Settings);
                    true
                }
                (gdk::Key::Escape, false, false, false) if typing => {
                    gtk::prelude::GtkWindowExt::set_focus(&c.window, None::<&gtk::Widget>);
                    true
                }
                _ => false,
            };
            if handled {
                return glib::Propagation::Stop;
            }
            if typing {
                return glib::Propagation::Proceed;
            }
            // In a menu or a dialog, Space presses what has the focus there (as Enter does).
            let in_menu_or_dialog = gtk::prelude::GtkWindowExt::focus(&c.window)
                .is_some_and(|f| f.ancestor(gtk::Popover::static_type()).is_some() || f.ancestor(adw::Dialog::static_type()).is_some());
            let handled = match (key, ctrl, shift, alt) {
                (gdk::Key::space, false, false, false) if in_menu_or_dialog => false,
                (gdk::Key::space, false, false, false) => {
                    c.send(Command::PlayPause);
                    true
                }
                (gdk::Key::Right, true, false, false) => {
                    c.send(Command::Next);
                    true
                }
                (gdk::Key::Left, true, false, false) => {
                    c.send(Command::Previous);
                    true
                }
                (gdk::Key::Right, false, true, false) => {
                    c.send(Command::SeekBy(10.0));
                    true
                }
                (gdk::Key::Left, false, true, false) => {
                    c.send(Command::SeekBy(-10.0));
                    true
                }
                (gdk::Key::Left, false, false, true) => {
                    app.back();
                    true
                }
                (gdk::Key::Right, false, false, true) => {
                    app.forward();
                    true
                }
                (gdk::Key::l | gdk::Key::L, true, false, false) => {
                    app.toggle_like_playing();
                    true
                }
                (gdk::Key::i | gdk::Key::I, true, false, false) => {
                    c.st.borrow_mut().info_track = None;
                    c.toggle_panel(Panel::Info);
                    true
                }
                (gdk::Key::l | gdk::Key::L, true, true, false) => {
                    c.toggle_panel(Panel::Lyrics);
                    true
                }
                (gdk::Key::q | gdk::Key::Q, true, true, false) => {
                    c.toggle_panel(Panel::Queue);
                    true
                }
                (gdk::Key::question, true, _, false) | (gdk::Key::slash, true, true, false) => {
                    c.shortcuts_dialog();
                    true
                }
                _ => false,
            };
            if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.window.add_controller(keys);

        // Mouse back / forward buttons.
        let mouse = gtk::GestureClick::new();
        mouse.set_button(0);
        mouse.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        mouse.connect_pressed(move |g, _, _, _| {
            let Some(c) = w.upgrade() else { return };
            match g.current_button() {
                8 => c.app().back(),
                9 => c.app().forward(),
                _ => {}
            }
        });
        self.window.add_controller(mouse);
    }

    pub fn shortcuts_dialog(&self) {
        let d = adw::ShortcutsDialog::new();
        let sections: [(&str, &[(&str, &str)]); 4] = [
            (
                "Playback",
                &[
                    ("Play / pause", "space"),
                    ("Next track", "<Control>Right"),
                    ("Previous track", "<Control>Left"),
                    ("Forward 10 s", "<Shift>Right"),
                    ("Back 10 s", "<Shift>Left"),
                    ("Like the playing track", "<Control>l"),
                ],
            ),
            (
                "Navigation",
                &[
                    ("Search", "<Control>k"),
                    ("Filter this page", "<Control>f"),
                    ("Back", "<Alt>Left"),
                    ("Forward", "<Alt>Right"),
                    ("Settings", "<Control>comma"),
                ],
            ),
            (
                "Panels",
                &[
                    ("Track info", "<Control>i"),
                    ("Lyrics", "<Control><Shift>l"),
                    ("Queue", "<Control><Shift>q"),
                    ("Keyboard shortcuts", "<Control>question"),
                ],
            ),
            (
                "Rows and cards",
                &[
                    ("Open, or play a track", "Return"),
                    ("Its menu", "Menu <Shift>F10"),
                    ("Move up / down (playlist, queue, sidebar)", "<Alt>Up <Alt>Down"),
                    ("Take out of the queue", "Delete"),
                    ("Next / previous stop", "Tab <Shift>Tab"),
                    ("Between cards and rows", "Left Right Up Down"),
                    ("First / last row or card", "Home End"),
                ],
            ),
        ];
        for (title, items) in sections {
            let s = adw::ShortcutsSection::new(Some(title));
            for (t, a) in items {
                s.add(adw::ShortcutsItem::new(t, a));
            }
            d.add(s);
        }
        d.present(Some(&self.window));
    }

    pub fn set_mpris(&self, p: Rc<mpris_server::Player>) {
        *self.mpris.borrow_mut() = Some(p);
    }

    pub fn mpris(&self) -> Option<Rc<mpris_server::Player>> {
        self.mpris.borrow().clone()
    }

    /// The device and the bit-perfect verdict, as last reported.
    pub fn output_status(&self) -> (Option<OutputStatus>, Option<Fidelity>) {
        let st = self.st.borrow();
        (st.output.clone(), st.fidelity_shown.clone())
    }

    pub fn play_state(&self) -> PlayState {
        self.st.borrow().play_state
    }

    pub fn track(&self, idx: usize) -> crate::store::Track {
        self.app().store().tracks[idx].clone()
    }

    /// Save the queue, then stop and record the play that was in progress.
    pub fn shutdown(&self) {
        if self.st.borrow().shut_down {
            return;
        }
        self.st.borrow_mut().shut_down = true;
        self.save();
        if self.st.borrow().play_state == PlayState::Stopped {
            return;
        }
        self.send(Command::Stop);
        let deadline = Instant::now() + Duration::from_millis(600);
        while let Ok(ev) = self.player.events().recv_deadline(deadline) {
            match ev {
                PlayerEvent::Played(r) => self.record(r),
                PlayerEvent::StateChanged(PlayState::Stopped) => break,
                _ => {}
            }
        }
    }
}
