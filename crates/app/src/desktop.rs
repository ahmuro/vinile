//! Living on the desktop: playing on with the window closed, keeping the computer awake while
//! playing, a notification when the track changes, and shortcuts that work in any app. (One
//! Vinile at a time is GApplication's doing: see `main`. The tray icon is in `tray`.)

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

use vinile_playback::engine::{Command, PlayState};

use crate::app::App;
use crate::shortcuts::{self, Keys};

/// Shortcuts in any app, as Settings shows them.
#[derive(Clone, Default)]
pub enum ShortcutState {
    #[default]
    Off,
    /// Waiting for the desktop (its dialog may be open).
    Starting,
    On { keys: Keys, can_configure: bool },
    Failed(String),
}

#[derive(Default)]
pub struct Desktop {
    /// Check and screenshot runs leave your desktop alone: no notifications, no shortcuts, no
    /// tray icon.
    pub quiet: Cell<bool>,
    /// The tray icon in a check run too (`--tray`).
    pub tray_in_checks: Cell<bool>,
    pub tray: RefCell<Option<crate::tray::Tray>>,
    /// Keeps Vinile running while its window is closed.
    hold: RefCell<Option<gio::ApplicationHoldGuard>>,
    /// The suspend inhibitor held while playing (GTK's cookie).
    inhibit: Cell<Option<u32>>,
    /// The track last announced (it isn't announced again on resume).
    announced: Cell<Option<i64>>,
    session: RefCell<Option<shortcuts::Session>>,
    /// Bumped on every start and stop, so a late answer from the desktop is ignored.
    shortcut_turn: Cell<u64>,
    /// The Background portal was asked this run (sandboxed only).
    background_asked: Cell<bool>,
    pub shortcuts: RefCell<ShortcutState>,
}

impl Desktop {
    /// The computer is kept from suspending (while playing).
    pub fn inhibiting(&self) -> bool {
        self.inhibit.get().is_some()
    }

    /// The window is closed and Vinile is still open.
    pub fn in_background(&self) -> bool {
        self.hold.borrow().is_some()
    }
}

/// The window's close button (or Ctrl+W, or the desktop closing it).
pub fn close_requested(app: &Rc<App>) -> glib::Propagation {
    let player = app.player();
    // With the tray icon showing, Vinile stays whatever it is doing: its menu is the way out.
    let playing = player.play_state() == PlayState::Playing;
    if app.settings.borrow().keep_playing_on_close && (playing || crate::tray::shown(app)) {
        let d = &app.desktop;
        if d.hold.borrow().is_none() {
            *d.hold.borrow_mut() = Some(app.gtk_app.hold());
        }
        app.window.set_visible(false);
        tracing::info!("window closed; {}", if playing { "the music plays on" } else { "Vinile stays in the tray" });
        ask_background(app);
        return glib::Propagation::Stop;
    }
    player.shutdown();
    glib::Propagation::Proceed
}

/// In a sandbox, ask the desktop to let Vinile play on with its window closed (the Background
/// portal), and say what it is doing there: GNOME lists it among the apps running in the
/// background. Outside a sandbox there is nothing to ask. Once per run; the desktop remembers
/// the answer.
fn ask_background(app: &Rc<App>) {
    if !vinile_playback::output::sandboxed() || app.desktop.quiet.get() || app.desktop.background_asked.replace(true) {
        return;
    }
    const IFACE: &str = "org.freedesktop.portal.Background";
    glib::spawn_future_local(async move {
        let conn = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(c) => c,
            Err(e) => return tracing::info!("background: no session bus: {e}"),
        };
        let asked = shortcuts::request(&conn, IFACE, "RequestBackground", background_args).await;
        match asked.map(|r| r.lookup::<bool>("background").ok().flatten()) {
            Ok(Some(true)) => {
                tracing::info!("the desktop lets Vinile play on in the background");
                let _ = conn
                    .call_future(Some("org.freedesktop.portal.Desktop"), "/org/freedesktop/portal/desktop", IFACE, "SetStatus", Some(&status_args()), None, gio::DBusCallFlags::NONE, 5000)
                    .await;
            }
            Ok(_) => tracing::info!("the desktop doesn't let Vinile run in the background (its window is closed; the music plays on)"),
            Err(e) => tracing::info!("background: the desktop said: {e}"),
        }
    });
}

/// `RequestBackground(parent_window, options)`: no autostart.
fn background_args(token: &str) -> glib::Variant {
    let o = glib::VariantDict::new(None);
    o.insert("handle_token", token);
    o.insert("reason", "To keep playing your music with its window closed");
    o.insert("autostart", false);
    glib::Variant::tuple_from_iter(["".to_variant(), o.end()])
}

/// `SetStatus(options)`: what GNOME shows for Vinile among the apps in the background.
fn status_args() -> glib::Variant {
    let o = glib::VariantDict::new(None);
    o.insert("message", "Playing music");
    glib::Variant::tuple_from_iter([o.end()])
}

/// Bring the window back (opening Vinile again, the desktop's media controls, the tray icon, a
/// notification).
pub fn show(app: &Rc<App>) {
    app.window.present();
    app.desktop.hold.borrow_mut().take();
}

/// Quit for good, also with the window closed (Quit in the media controls or the tray icon).
pub fn quit(app: &Rc<App>) {
    app.player().shutdown();
    app.desktop.hold.borrow_mut().take();
    app.gtk_app.quit();
}

/// Playing, paused or stopped.
pub fn state_changed(app: &Rc<App>, s: PlayState) {
    let d = &app.desktop;
    // Keep the computer from suspending while the music plays (the screen may still lock).
    match (s == PlayState::Playing, d.inhibit.get()) {
        (true, None) => {
            let cookie = app.gtk_app.inhibit(None::<&gtk::Window>, gtk::ApplicationInhibitFlags::SUSPEND, Some("Playing music"));
            d.inhibit.set((cookie != 0).then_some(cookie));
        }
        (false, Some(cookie)) => {
            app.gtk_app.uninhibit(cookie);
            d.inhibit.set(None);
        }
        _ => {}
    }
    match s {
        PlayState::Playing => track_changed(app),
        PlayState::Stopped => {
            d.announced.set(None);
            // The window is closed and the queue has ended: nothing is left to play, so quit
            // (after a moment: a stop on the way to the next file is no end). Not with the tray
            // icon, which still shows Vinile.
            if d.in_background() {
                let w = Rc::downgrade(app);
                glib::timeout_add_local_once(Duration::from_secs(3), move || {
                    if let Some(app) = w.upgrade()
                        && app.desktop.in_background()
                        && !crate::tray::shown(&app)
                        && app.player().play_state() == PlayState::Stopped
                    {
                        tracing::info!("the queue ended with the window closed: quitting");
                        quit(&app);
                    }
                });
            }
        }
        PlayState::Paused => {}
    }
}

/// A new track plays: say so, if asked to and the window isn't in front.
pub fn track_changed(app: &Rc<App>) {
    let player = app.player();
    let d = &app.desktop;
    let (Some(id), Some(idx)) = (player.now_id(), player.now_index()) else { return };
    if player.play_state() != PlayState::Playing || d.announced.get() == Some(id) {
        return;
    }
    d.announced.set(Some(id));
    if d.quiet.get() || !app.settings.borrow().notify_track_change || (app.window.is_visible() && app.window.is_active()) {
        return;
    }
    let t = player.track(idx);
    let n = gio::Notification::new(&t.title);
    let body = [t.artist.as_str(), t.album_title.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" — ");
    n.set_body(Some(&body));
    if let Some(p) = t.art.as_ref().and_then(|a| a.large_path()) {
        n.set_icon(&gio::FileIcon::new(&gio::File::for_path(p)));
    }
    // Normal, so it shows over the desktop for a moment: GNOME files low-priority ones straight
    // into the list without showing them.
    n.set_priority(gio::NotificationPriority::Normal);
    // One at a time: each replaces the last.
    app.gtk_app.send_notification(Some("track"), &n);
}

/// Something you need to know while the window is closed (shown as a toast otherwise).
pub fn tell(app: &Rc<App>, text: &str) {
    if app.window.is_visible() {
        let toast = adw::Toast::new(&glib::markup_escape_text(text));
        toast.set_timeout(5);
        app.toasts.add_toast(toast);
    } else if !app.desktop.quiet.get() {
        let n = gio::Notification::new("Vinile");
        n.set_body(Some(text));
        app.gtk_app.send_notification(Some("notice"), &n);
    }
}

fn set_shortcuts(app: &Rc<App>, s: ShortcutState) {
    *app.desktop.shortcuts.borrow_mut() = s;
    crate::pages::general_changed(app);
}

/// Ask the desktop for the shortcuts (Settings → General, and at start when turned on).
pub fn start_shortcuts(app: &Rc<App>) {
    let d = &app.desktop;
    if d.quiet.get() {
        return;
    }
    stop_shortcuts(app);
    let turn = d.shortcut_turn.get();
    *d.shortcuts.borrow_mut() = ShortcutState::Starting;
    let w = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        let (wa, wc) = (w.clone(), w.clone());
        let activated = move |id: &str| {
            let Some(app) = wa.upgrade() else { return };
            match id {
                "play-pause" => app.player().send(Command::PlayPause),
                "previous" => app.player().send(Command::Previous),
                "next" => app.player().send(Command::Next),
                "like" => app.toggle_like_playing(),
                "show" => show(&app),
                _ => {}
            }
        };
        let changed = move |keys: Keys| {
            let Some(app) = wc.upgrade() else { return };
            let can = matches!(&*app.desktop.shortcuts.borrow(), ShortcutState::On { can_configure: true, .. });
            set_shortcuts(&app, ShortcutState::On { keys, can_configure: can });
        };
        let result = shortcuts::start(crate::APP_ID, activated, changed).await;
        let Some(app) = w.upgrade() else { return };
        if app.desktop.shortcut_turn.get() != turn {
            // Turned off (or on again) meanwhile.
            if let Ok((s, _)) = result {
                s.close();
            }
            return;
        }
        match result {
            Ok((session, keys)) => {
                tracing::info!("shortcuts in any app: {keys:?}");
                let can_configure = session.can_configure;
                *app.desktop.session.borrow_mut() = Some(session);
                set_shortcuts(&app, ShortcutState::On { keys, can_configure });
            }
            Err(e) => {
                tracing::info!("shortcuts in any app: {e}");
                set_shortcuts(&app, ShortcutState::Failed(e));
            }
        }
    });
}

pub fn stop_shortcuts(app: &Rc<App>) {
    let d = &app.desktop;
    d.shortcut_turn.set(d.shortcut_turn.get() + 1);
    if let Some(s) = d.session.borrow_mut().take() {
        s.close();
    }
    *d.shortcuts.borrow_mut() = ShortcutState::Off;
}

/// Open the desktop's own page for changing the keys.
pub fn configure_shortcuts(app: &Rc<App>) {
    if let Some(s) = app.desktop.session.borrow().as_ref() {
        s.configure();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_background_portal_gets_the_signatures_it_publishes() {
        // org.freedesktop.portal.Background: RequestBackground(s, a{sv}), SetStatus(a{sv}).
        let r = super::background_args("vinile1");
        assert_eq!(r.type_().as_str(), "(sa{sv})");
        let o = gtk::glib::VariantDict::new(Some(&r.child_value(1)));
        assert_eq!(o.lookup_value("handle_token", None).and_then(|v| v.get::<String>()).as_deref(), Some("vinile1"));
        assert_eq!(o.lookup_value("autostart", None).and_then(|v| v.get::<bool>()), Some(false));
        assert_eq!(super::status_args().type_().as_str(), "(a{sv})");
    }
}
