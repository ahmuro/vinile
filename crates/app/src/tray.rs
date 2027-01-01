//! The tray icon (StatusNotifierItem, over D-Bus): what plays, Play/Pause, Previous, Next, Show
//! and Quit, for desktops that have a tray: Plasma and others, and GNOME with the AppIndicator
//! extension. It belongs to "Keep playing when the window is closed" and has its own switch
//! under it.
//!
//! While the desktop shows the icon, closing the window leaves Vinile open, whatever it is
//! doing: the icon is the way back, and its menu the way out. So if the icon goes away while the
//! window is closed (the extension turned off, the panel gone), the window comes back.
//!
//! The icon runs on ksni's own threads. It holds a copy of what it shows (`Now`), and sends what
//! you do with it to the main thread as an `Ask`.

use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk_pixbuf, gio, glib};
use ksni::TrayMethods;
use ksni::menu::{MenuItem, StandardItem};

use vinile_playback::engine::{Command, PlayState};

use crate::app::App;

const ICON: &str = "io.github.ahmuro.Vinile-symbolic";
/// A title longer than this is cut: a menu is as wide as its widest item.
const MAX_TITLE: usize = 60;

/// What the icon shows.
#[derive(Clone, Default, PartialEq)]
struct Now {
    /// The track loaded: "Title — Artist".
    track: Option<String>,
    playing: bool,
}

impl Now {
    fn of(app: &App) -> Now {
        let p = app.player();
        let track = p.now_index().map(|i| {
            let t = p.track(i);
            if t.artist.is_empty() { t.title.clone() } else { format!("{} — {}", t.title, t.artist) }
        });
        Now { track, playing: p.play_state() == PlayState::Playing }
    }
}

/// What the icon asks of the main thread.
enum Ask {
    Player(Command),
    /// Show the window, with the desktop's permission to take the focus (Wayland).
    Show(Option<String>),
    Quit,
    /// The desktop started or stopped showing the icon.
    Shown,
}

struct Icon {
    now: Now,
    asks: async_channel::Sender<Ask>,
    shown: Arc<AtomicBool>,
    /// Drawn here only where the icon isn't installed (run from the build folder).
    drawn: Vec<ksni::Icon>,
}

impl Icon {
    fn ask(&self, a: Ask) {
        let _ = self.asks.try_send(a);
    }
}

/// A track's name as a menu item: cut if long, its underscores kept (one alone marks a key).
fn menu_text(s: &str) -> String {
    let mut t: String = s.chars().take(MAX_TITLE).collect();
    if s.chars().count() > MAX_TITLE {
        t = format!("{}…", t.trim_end());
    }
    t.replace('_', "__")
}

fn item(label: &str, enabled: bool, ask: impl Fn(Option<String>) -> Ask + Send + 'static) -> MenuItem<Icon> {
    StandardItem { label: label.into(), enabled, activate: Box::new(move |i: &mut Icon, token| i.ask(ask(token))), ..Default::default() }.into()
}

impl ksni::Tray for Icon {
    fn id(&self) -> String {
        crate::APP_ID.into()
    }

    fn title(&self) -> String {
        "Vinile".into()
    }

    fn icon_name(&self) -> String {
        if self.drawn.is_empty() { ICON.into() } else { String::new() }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.drawn.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        // (The description may hold markup.)
        let description = self.now.track.as_deref().map(|t| glib::markup_escape_text(t).to_string()).unwrap_or_default();
        ksni::ToolTip { title: "Vinile".into(), description, ..Default::default() }
    }

    fn activate(&mut self, _x: i32, _y: i32, token: Option<String>) {
        self.ask(Ask::Show(token));
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        self.ask(Ask::Player(Command::PlayPause));
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let loaded = self.now.track.is_some();
        let track = self.now.track.as_deref().map_or("Nothing playing".to_string(), menu_text);
        vec![
            item(&track, false, |_| Ask::Shown),
            MenuItem::Separator,
            item(if self.now.playing { "Pause" } else { "Play" }, loaded, |_| Ask::Player(Command::PlayPause)),
            item("Previous", loaded, |_| Ask::Player(Command::Previous)),
            item("Next", loaded, |_| Ask::Player(Command::Next)),
            MenuItem::Separator,
            item("Show Vinile", true, Ask::Show),
            item("Quit", true, |_| Ask::Quit),
        ]
    }

    fn tray_available(&self) {
        self.shown.store(true, Ordering::Relaxed);
        self.ask(Ask::Shown);
    }

    /// (`true`: wait for it to come back. GNOME takes the tray away while the screen is locked.)
    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        self.shown.store(false, Ordering::Relaxed);
        self.ask(Ask::Shown);
        true
    }
}

/// The icon as the app holds it. Dropping it takes the icon away.
pub struct Tray {
    /// Tells the icon to look at what plays again.
    look: async_channel::Sender<()>,
    shown: Cell<bool>,
}

/// The desktop shows the icon now.
pub fn shown(app: &App) -> bool {
    app.desktop.tray.borrow().as_ref().is_some_and(|t| t.shown.get())
}

/// What plays changed: show it.
pub fn changed(app: &App) {
    if let Some(t) = app.desktop.tray.borrow().as_ref() {
        // (Full: it is about to look anyway.)
        let _ = t.look.try_send(());
    }
}

/// Put the icon up or take it away, as the settings say.
pub fn follow_settings(app: &Rc<App>) {
    let want = {
        let s = app.settings.borrow();
        s.keep_playing_on_close && s.tray_icon && (!app.desktop.quiet.get() || app.desktop.tray_in_checks.get())
    };
    let there = app.desktop.tray.borrow().is_some();
    if want && !there {
        start(app);
    } else if !want && there {
        app.desktop.tray.borrow_mut().take();
    }
}

fn start(app: &Rc<App>) {
    let (asks, asked) = async_channel::unbounded();
    let (look, looks) = async_channel::bounded(1);
    // Until it says otherwise: starting doesn't report a tray that is there.
    let there = Arc::new(AtomicBool::new(true));
    *app.desktop.tray.borrow_mut() = Some(Tray { look, shown: Cell::new(false) });
    let icon = Icon { now: Now::of(app), asks: asks.clone(), shown: there.clone(), drawn: if installed() { Vec::new() } else { drawn() } };
    let w = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        // (A sandbox lets it have no name of its own on the bus; the icon works without.)
        let handle = match icon.assume_sni_available(true).disable_dbus_name(vinile_playback::output::sandboxed()).spawn().await {
            Ok(h) => h,
            Err(e) => return tracing::info!("no tray icon: {e}"),
        };
        let _ = asks.try_send(Ask::Shown);
        drop(asks);
        while looks.recv().await.is_ok() {
            let Some(now) = w.upgrade().map(|app| Now::of(&app)) else { break };
            // (`None`: nothing new, so nothing to tell the desktop.)
            handle.update(move |i| i.now = now).await;
        }
        handle.shutdown().await;
    });
    let w = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        while let Ok(ask) = asked.recv().await {
            let Some(app) = w.upgrade() else { return };
            match ask {
                Ask::Player(c) => app.player().send(c),
                Ask::Show(token) => {
                    if let Some(t) = token {
                        app.window.set_startup_id(&t);
                    }
                    tracing::info!("the tray icon asks for the window");
                    crate::desktop::show(&app);
                }
                Ask::Quit => crate::desktop::quit(&app),
                Ask::Shown => set_shown(&app, there.load(Ordering::Relaxed)),
            }
        }
    });
}

fn set_shown(app: &Rc<App>, on: bool) {
    let was = match app.desktop.tray.borrow().as_ref() {
        Some(t) => t.shown.replace(on),
        None => return,
    };
    if was == on {
        return;
    }
    tracing::info!("the desktop {} the tray icon", if on { "shows" } else { "doesn't show" });
    crate::pages::general_changed(app);
    // (In a sandbox there's no asking whether the screen is locked, see below: the window stays
    // closed, or every unlocking would bring it back.)
    if !on && app.desktop.in_background() && !vinile_playback::output::sandboxed() {
        // (Check runs don't wait as long.)
        come_back(Rc::downgrade(app), if app.desktop.quiet.get() { 2 } else { 10 });
    }
}

/// The icon went away with the window closed: bring the window back, unless the icon returns
/// shortly (the desktop restarting its panel) or the screen is locked (GNOME's extensions are off
/// until it is unlocked).
fn come_back(w: Weak<App>, seconds: u64) {
    glib::timeout_add_local_once(Duration::from_secs(seconds), move || {
        glib::spawn_future_local(async move {
            let gone = |app: &Rc<App>| app.desktop.in_background() && !shown(app);
            if !w.upgrade().is_some_and(|app| gone(&app)) {
                return;
            }
            let locked = locked().await;
            let Some(app) = w.upgrade().filter(gone) else { return };
            if locked {
                come_back(w, 30);
            } else {
                tracing::info!("the tray icon is gone: showing the window");
                crate::desktop::show(&app);
            }
        });
    });
}

/// Whether GNOME's screen is locked.
async fn locked() -> bool {
    let Ok(conn) = gio::bus_get_future(gio::BusType::Session).await else { return false };
    const NAME: &str = "org.gnome.ScreenSaver";
    let r = conn.call_future(Some(NAME), "/org/gnome/ScreenSaver", NAME, "GetActive", None, None, gio::DBusCallFlags::NO_AUTO_START, 3000).await;
    r.ok().and_then(|v| v.child_value(0).get::<bool>()).unwrap_or(false)
}

/// The icon is where desktops look for one (every package puts it there).
fn installed() -> bool {
    let file = format!("icons/hicolor/symbolic/apps/{ICON}.svg");
    glib::system_data_dirs().into_iter().chain([glib::user_data_dir()]).any(|d| d.join(&file).exists())
}

/// The app's icon as a picture, for a desktop that can't find it by name.
fn drawn() -> Vec<ksni::Icon> {
    let path = format!("/io/github/ahmuro/Vinile/icons/hicolor/scalable/apps/{}.svg", crate::APP_ID);
    let Ok(p) = gdk_pixbuf::Pixbuf::from_resource_at_scale(&path, 48, 48, true) else { return Vec::new() };
    let Some(p) = (if p.has_alpha() { Some(p) } else { p.add_alpha(false, 0, 0, 0).ok() }) else { return Vec::new() };
    let (w, h, stride) = (p.width() as usize, p.height() as usize, p.rowstride() as usize);
    let bytes = p.read_pixel_bytes();
    vec![ksni::Icon { width: w as i32, height: h as i32, data: argb(&bytes, w, h, stride) }]
}

/// RGBA rows to the ARGB the tray takes.
fn argb(rgba: &[u8], w: usize, h: usize, stride: usize) -> Vec<u8> {
    (0..h).flat_map(|y| rgba[y * stride..y * stride + w * 4].as_chunks::<4>().0).flat_map(|&[r, g, b, a]| [a, r, g, b]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray as _;

    fn labels(i: &Icon) -> Vec<(String, bool)> {
        i.menu()
            .into_iter()
            .filter_map(|m| match m {
                MenuItem::Standard(s) => Some((s.label, s.enabled)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_menu_shows_what_plays() {
        let (asks, asked) = async_channel::unbounded();
        let mut i = Icon { now: Now::default(), asks, shown: Arc::default(), drawn: Vec::new() };
        let l = labels(&i);
        assert_eq!(l[0], ("Nothing playing".into(), false));
        assert!(l[1..4].iter().all(|(_, on)| !on) && l[4..].iter().all(|(_, on)| *on), "nothing to play, but a way back and out: {l:?}");
        i.now = Now { track: Some("snake_case — Artist".into()), playing: true };
        let l = labels(&i);
        assert_eq!(l[0].0, "snake__case — Artist");
        assert_eq!(l[1], ("Pause".into(), true));
        i.now.playing = false;
        assert_eq!(labels(&i)[1].0, "Play");
        // Each item asks for what it says.
        for m in i.menu() {
            if let MenuItem::Standard(s) = m
                && s.enabled
            {
                (s.activate)(&mut i, Some("token".into()));
            }
        }
        let got: Vec<&str> = std::iter::from_fn(|| asked.try_recv().ok())
            .map(|a| match a {
                Ask::Player(Command::PlayPause) => "play",
                Ask::Player(Command::Previous) => "previous",
                Ask::Player(Command::Next) => "next",
                Ask::Show(Some(t)) if t == "token" => "show",
                Ask::Quit => "quit",
                _ => "?",
            })
            .collect();
        assert_eq!(got, ["play", "previous", "next", "show", "quit"]);
    }

    #[test]
    fn a_long_title_is_cut() {
        assert_eq!(menu_text("Short"), "Short");
        let t = menu_text(&"é".repeat(200));
        assert_eq!(t.chars().count(), MAX_TITLE + 1);
        assert!(t.ends_with('…'));
    }

    #[test]
    fn pixels_are_turned_around_row_by_row() {
        // Two rows of one pixel, each with two bytes of padding.
        assert_eq!(argb(&[1, 2, 3, 4, 0, 0, 5, 6, 7, 8, 0, 0], 1, 2, 6), [4, 1, 2, 3, 8, 5, 6, 7]);
    }
}
