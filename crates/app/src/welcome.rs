//! The first-run setup ("Welcome"): shown on a fresh profile (no library yet), and again at the
//! next start until it is finished or skipped. Three steps, in the order the data needs:
//!
//! 1. **Music folder**, before the library opens: the folder found (`XDG_MUSIC_DIR`) and how
//!    many tracks it holds, or another one. Chosen first, so the first scan reads the right one.
//! 2. **Your history**: the first scan's progress, and a backup to restore (matched against
//!    the library once the scan is done), or a fresh start.
//! 3. **Choices**, filled in from the backup: audio analysis, the Liked playlist (when one is
//!    in the music folder), weekly backups, and where to sign in again.
//!
//! Done (or Skip) → the app. No automatic backup runs before that. Every choice here is also
//! in Settings.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use vinile_library::backup::{Backup, Mode, Preview, RestoreOptions};

use crate::app::App;
use crate::widgets::{fmt_count, label, plural};

const STEPS: [&str; 3] = ["Music folder", "Your history", "Choices"];
/// The column's width.
const WIDTH: i32 = 600;

// ---------- the frame every step shares ----------

struct Frame {
    root: gtk::Widget,
    body: gtk::Box,
    back: gtk::Button,
    skip: gtk::Button,
    next: gtk::Button,
}

/// The icon, the greeting, the steps (`step` is the current one, from 0), a body for the
/// step's content, and Back / Skip setup / the main button.
fn frame(step: usize) -> Frame {
    let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    col.add_css_class("sn-welcome");
    col.set_halign(gtk::Align::Center);
    col.set_valign(gtk::Align::Center);
    col.set_size_request(WIDTH, -1);

    let icon = gtk::Image::from_icon_name(crate::APP_ID);
    icon.set_pixel_size(80);
    icon.add_css_class("sn-welcome-icon");
    col.append(&icon);
    let title = label("Welcome to Vinile", "sn-welcome-title");
    title.set_xalign(0.5);
    col.append(&title);
    let sub = label("Three short steps to set things up. Each one can be skipped, and everything here can be changed later in Settings.", "sn-welcome-sub");
    sub.set_xalign(0.5);
    sub.set_justify(gtk::Justification::Center);
    sub.set_wrap(true);
    sub.set_max_width_chars(60);
    col.append(&sub);

    let steps = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    steps.add_css_class("sn-welcome-steps");
    steps.set_halign(gtk::Align::Center);
    for (i, name) in STEPS.iter().enumerate() {
        if i > 0 {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            line.add_css_class("sn-welcome-step-line");
            line.set_valign(gtk::Align::Center);
            steps.append(&line);
        }
        let s = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        s.add_css_class("sn-welcome-step");
        let mark: gtk::Widget = if i < step {
            gtk::Image::from_icon_name("object-select-symbolic").upcast()
        } else {
            let n = label(&(i + 1).to_string(), "");
            n.set_xalign(0.5);
            n.upcast()
        };
        mark.add_css_class("sn-welcome-step-mark");
        mark.set_halign(gtk::Align::Center);
        mark.set_valign(gtk::Align::Center);
        s.append(&mark);
        s.append(&label(name, ""));
        s.add_css_class(match i.cmp(&step) {
            std::cmp::Ordering::Less => "done",
            std::cmp::Ordering::Equal => "current",
            std::cmp::Ordering::Greater => "later",
        });
        steps.append(&s);
    }
    steps.update_property(&[gtk::accessible::Property::Label(&format!("Step {} of {}: {}", step + 1, STEPS.len(), STEPS[step]))]);
    col.append(&steps);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 24);
    body.add_css_class("sn-settings");
    body.add_css_class("sn-welcome-body");
    col.append(&body);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.add_css_class("sn-welcome-footer");
    let back = gtk::Button::with_label("Back");
    back.add_css_class("sn-secondary");
    back.set_visible(false);
    footer.append(&back);
    let skip = gtk::Button::with_label("Skip setup");
    skip.add_css_class("sn-welcome-skip");
    skip.set_tooltip_text(Some("Start using Vinile now; everything here is also in Settings"));
    footer.append(&skip);
    let gap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    gap.set_hexpand(true);
    footer.append(&gap);
    let next = gtk::Button::with_label("Continue");
    next.add_css_class("sn-primary");
    footer.append(&next);
    col.append(&footer);

    // At most WIDTH wide, so long descriptions wrap instead of widening it.
    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(WIDTH);
    clamp.set_tightening_threshold(WIDTH);
    clamp.set_child(Some(&col));
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_child(Some(&clamp));
    scroll.set_vexpand(true);
    // The window has no title bar: drag it by the page.
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&scroll));
    handle.set_vexpand(true);
    handle.set_hexpand(true);
    handle.add_css_class("sn-welcome-page");
    Frame { root: handle.upcast(), body, back, skip, next }
}

fn group(title: &str, desc: Option<&str>) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::new();
    g.set_title(&glib::markup_escape_text(title));
    if let Some(d) = desc {
        g.set_description(Some(&glib::markup_escape_text(d)));
    }
    g
}

fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    let r = adw::ActionRow::new();
    r.set_title(&glib::markup_escape_text(title));
    r.set_subtitle(&glib::markup_escape_text(subtitle));
    r
}

fn switch(title: &str, subtitle: &str, on: bool) -> adw::SwitchRow {
    let r = adw::SwitchRow::new();
    r.set_title(&glib::markup_escape_text(title));
    r.set_subtitle(&glib::markup_escape_text(subtitle));
    r.set_active(on);
    r
}

fn button(text: &str) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.set_valign(gtk::Align::Center);
    b
}

fn done_mark() -> gtk::Image {
    let i = gtk::Image::from_icon_name("object-select-symbolic");
    i.add_css_class("sn-welcome-ok");
    i
}

/// `~/Music` rather than `/home/you/Music`.
fn shown_path(p: &Path) -> String {
    match glib::home_dir().as_path() {
        home if p.starts_with(home) && p != home => format!("~/{}", p.strip_prefix(home).unwrap_or(p).display()),
        _ => p.display().to_string(),
    }
}

// ---------- step 1: the music folder (before the library opens) ----------

/// What step 1 hands over: the window, the folder, chosen here, skip the rest.
type FolderDone = Box<dyn FnOnce(adw::ApplicationWindow, PathBuf, bool, bool)>;

/// Step 1, in a window of its own that the app then carries on in. `found`: the folder from
/// the settings or `XDG_MUSIC_DIR`. `done` gets the window, the folder, whether it was chosen
/// here (it is then saved in the settings), and whether you skipped the rest of the setup.
pub fn folder_step(
    gtk_app: &adw::Application,
    size: Option<(i32, i32)>,
    found: Option<PathBuf>,
    done: impl FnOnce(adw::ApplicationWindow, PathBuf, bool, bool) + 'static,
) -> adw::ApplicationWindow {
    let window = crate::app::new_window(gtk_app);
    if let Some((w, h)) = size {
        window.set_default_size(w, h);
    }
    let f = frame(0);
    let g = group(
        "Your music folder",
        Some("Vinile only reads your music: it never changes, moves or re-tags your files. The only files it writes there are playlists (.m3u8)."),
    );
    let r = row("", "");
    let icon = gtk::Image::from_icon_name("folder-music-symbolic");
    icon.add_css_class("sn-welcome-row-icon");
    r.add_prefix(&icon);
    let choose = button("Choose another…");
    r.add_suffix(&choose);
    g.add(&r);
    f.body.append(&g);

    // The folder shown: (path, chosen here).
    let folder: Rc<RefCell<Option<(PathBuf, bool)>>> = Rc::new(RefCell::new(found.filter(|p| p.is_dir()).map(|p| (p, false))));
    let turn = Rc::new(Cell::new(0u32));
    let show: Rc<dyn Fn()> = {
        let (r, folder, turn, next, skip, choose) = (r.clone(), folder.clone(), turn.clone(), f.next.clone(), f.skip.clone(), choose.clone());
        Rc::new(move || {
            let Some((p, _)) = folder.borrow().clone() else {
                r.set_title("No music folder found");
                r.set_subtitle("Choose the folder your music is in.");
                choose.set_label("Choose…");
                next.set_sensitive(false);
                skip.set_sensitive(false);
                return;
            };
            r.set_title(&glib::markup_escape_text(&shown_path(&p)));
            r.set_tooltip_text(Some(&p.display().to_string()));
            r.set_subtitle("Counting your music…");
            choose.set_label("Choose another…");
            next.set_sensitive(true);
            skip.set_sensitive(true);
            // Count on a thread; a newer folder's count wins.
            turn.set(turn.get() + 1);
            let (me, turn, r) = (turn.get(), turn.clone(), r.clone());
            let count = gio::spawn_blocking(move || vinile_library::count_audio_files(&p));
            glib::spawn_future_local(async move {
                let Ok(n) = count.await else { return };
                if turn.get() == me {
                    r.set_subtitle(&if n == 0 {
                        "No music found here yet (MP3, FLAC, M4A, Ogg or WAV files).".to_string()
                    } else {
                        format!("{} found", plural(n, "track", "tracks"))
                    });
                }
            });
        })
    };
    show();

    {
        let (window, folder, show) = (window.clone(), folder.clone(), show.clone());
        choose.connect_clicked(move |_| {
            let d = gtk::FileDialog::builder().title("Choose your music folder").modal(true).build();
            if let Some((p, _)) = folder.borrow().as_ref() {
                d.set_initial_folder(Some(&gio::File::for_path(p)));
            }
            let (folder, show) = (folder.clone(), show.clone());
            d.select_folder(Some(&window), gio::Cancellable::NONE, move |res| {
                if let Some(p) = res.ok().and_then(|f| f.path()) {
                    *folder.borrow_mut() = Some((p, true));
                    show();
                }
            });
        });
    }
    // Continue or skip: the app opens in this window.
    let done: Rc<RefCell<Option<FolderDone>>> = Rc::new(RefCell::new(Some(Box::new(done))));
    for (b, skipped) in [(f.next.clone(), false), (f.skip.clone(), true)] {
        let (window, folder, done) = (window.clone(), folder.clone(), done.clone());
        b.connect_clicked(move |_| {
            let Some((p, chosen)) = folder.borrow().clone() else { return };
            if let Some(d) = done.borrow_mut().take() {
                // See `drop_default`: the app's window takes this one's place.
                drop_default(&window);
                d(window.clone(), p, chosen, skipped);
            }
        });
    }

    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&f.root));
    overlay.add_overlay(&crate::app::window_controls());
    window.set_content(Some(&overlay));
    window.set_default_widget(Some(&f.next));
    f.next.grab_focus();
    window
}

// ---------- steps 2 and 3, in the app's window ----------

/// The backup picked in step 2.
enum Pick {
    None,
    /// Chosen; waiting for the first scan to finish, to match its tracks.
    Waiting(PathBuf),
    Reading(PathBuf),
    Ready(PathBuf, Box<Backup>, Box<Preview>),
    Restoring(PathBuf),
    Restored(String),
    Failed(PathBuf, String),
}

/// Step 3's switches, read from the settings when it first shows (after a restore, again).
#[derive(Clone, Copy)]
struct Choices {
    analysis: bool,
    maest: bool,
    liked: bool,
    auto_backup: bool,
}

struct State {
    /// 1: your history, 2: choices.
    step: Cell<usize>,
    holder: gtk::Box,
    scan: RefCell<Option<(gtk::ProgressBar, adw::ActionRow)>>,
    pick: RefCell<Pick>,
    choices: Cell<Option<Choices>>,
    /// Start the weekly backups when done (in the Vinile you listen with).
    schedule_backups: bool,
}

thread_local! {
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
}

fn state() -> Option<Rc<State>> {
    STATE.with(|s| s.borrow().clone())
}

/// The setup is showing.
pub fn active() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

/// Show steps 2 and 3 in front of the app (its first scan is under way). `step`: start at this
/// one (2 or 3, for checks); `backup`: as if chosen in step 2 (checks).
pub fn attach(app: &Rc<App>, step: usize, backup: Option<PathBuf>, schedule_backups: bool) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.set_vexpand(true);
    app.stage.add_named(&holder, Some("welcome"));
    app.stage.set_visible_child_full("welcome", gtk::StackTransitionType::None);
    app.bar.root.set_visible(false);
    let st = Rc::new(State {
        step: Cell::new(if step >= 3 { 2 } else { 1 }),
        holder,
        scan: RefCell::new(None),
        pick: RefCell::new(backup.map_or(Pick::None, Pick::Waiting)),
        choices: Cell::new(None),
        schedule_backups,
    });
    STATE.with(|s| *s.borrow_mut() = Some(st));
    if !app.scanning.get() {
        read_waiting(app);
    }
    render(app);
}

/// Progress of the first scan.
pub fn progress(_app: &Rc<App>, done: usize, total: usize) {
    let Some(st) = state() else { return };
    if let Some((bar, r)) = st.scan.borrow().as_ref() {
        bar.set_fraction(if total == 0 { 0.0 } else { done as f64 / total as f64 });
        r.set_subtitle(&format!("{} of {} tracks", fmt_count(done), fmt_count(total)));
    }
}

/// The first scan is done (or could not be): the library is there, and a backup chosen
/// meanwhile can be matched.
pub fn scan_finished(app: &Rc<App>) {
    if state().is_none() {
        return;
    }
    read_waiting(app);
    render(app);
}

/// A backup chosen while the scan ran: read and match it now.
fn read_waiting(app: &Rc<App>) {
    let Some(st) = state() else { return };
    let path = match &*st.pick.borrow() {
        Pick::Waiting(p) => p.clone(),
        _ => return,
    };
    *st.pick.borrow_mut() = Pick::Reading(path.clone());
    let p2 = path.clone();
    crate::backup::read(app, path, move |app, r| {
        let Some(st) = state() else { return };
        *st.pick.borrow_mut() = match r {
            Ok((b, p)) => Pick::Ready(p2, Box::new(b), Box::new(p)),
            Err(e) => Pick::Failed(p2, format!("Could not read it: {e:#}")),
        };
        render(app);
    });
}

fn choose_backup(app: &Rc<App>) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Vinile backups"));
    filter.add_pattern("*.zip");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let d = gtk::FileDialog::builder().title("Restore a backup").modal(true).filters(&filters).build();
    if let Some(dl) = glib::user_special_dir(glib::UserDirectory::Downloads) {
        d.set_initial_folder(Some(&gio::File::for_path(dl)));
    }
    let a = Rc::downgrade(app);
    d.open(Some(&app.window), gio::Cancellable::NONE, move |res| {
        let (Some(app), Some(path)) = (a.upgrade(), res.ok().and_then(|f| f.path())) else { return };
        let Some(st) = state() else { return };
        *st.pick.borrow_mut() = Pick::Waiting(path);
        if !app.scanning.get() {
            read_waiting(&app);
        }
        render(&app);
    });
}

/// Clear the window's default widget (a step's Next button) before the step goes. GTK doesn't
/// keep that button alive: once freed, the window still points at it, and hiding or removing
/// any widget later (a toast going) reads it: warnings, then now and then a crash.
fn drop_default(window: &impl IsA<gtk::Window>) {
    window.set_default_widget(None::<&gtk::Widget>);
}

/// Build the current step again (after a change of step or of what step 2 shows).
fn render(app: &Rc<App>) {
    let Some(st) = state() else { return };
    let f = frame(st.step.get());
    drop_default(&app.window);
    while let Some(c) = st.holder.first_child() {
        st.holder.remove(&c);
    }
    st.holder.append(&f.root);
    *st.scan.borrow_mut() = None;
    if st.step.get() == 1 {
        history(app, &st, &f);
    } else {
        choices(app, &st, &f);
    }
    let a = Rc::downgrade(app);
    f.skip.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            finish(&app, None);
        }
    });
    app.window.set_default_widget(Some(&f.next));
}

/// Step 2: the first scan, and a backup to restore.
fn history(app: &Rc<App>, st: &Rc<State>, f: &Frame) {
    let g = group("Your library", None);
    if app.scanning.get() {
        let r = row("Reading your music…", "Starting");
        let bar = gtk::ProgressBar::new();
        bar.set_valign(gtk::Align::Center);
        bar.set_size_request(160, -1);
        r.add_suffix(&bar);
        g.add(&r);
        *st.scan.borrow_mut() = Some((bar, r));
    } else if let Some(why) = app.scan_error.borrow().as_ref() {
        g.add(&row("Your music could not be read", &format!("{why}. Vinile tries again at its next start, or from Settings → Library.")));
    } else {
        let s = app.store();
        let r = row(
            "Ready",
            &format!(
                "{} · {} · {} · {}",
                plural(s.tracks.len(), "track", "tracks"),
                plural(s.albums.iter().filter(|a| !a.tracks.is_empty()).count(), "album", "albums"),
                plural(s.artists.iter().filter(|a| !a.tracks.is_empty()).count(), "artist", "artists"),
                plural(s.playlists.len(), "playlist", "playlists"),
            ),
        );
        r.add_prefix(&done_mark());
        g.add(&r);
    }
    f.body.append(&g);

    let g = group(
        "Coming from another computer?",
        Some("A Vinile backup brings back your plays, likes, mixes and audio analysis, and your settings. Make one in Settings → Backup on the other computer."),
    );
    let next_label = |t: &str, on: bool| {
        f.next.set_label(t);
        f.next.set_sensitive(on);
    };
    let a = Rc::downgrade(app);
    let again = move |text: &str| {
        let b = button(text);
        let a = a.clone();
        b.connect_clicked(move |_| {
            if let Some(app) = a.upgrade() {
                choose_backup(&app);
            }
        });
        b
    };
    let clear = |text: &str| {
        let b = button(text);
        b.add_css_class("flat");
        let a = Rc::downgrade(app);
        b.connect_clicked(move |_| {
            let (Some(app), Some(st)) = (a.upgrade(), state()) else { return };
            *st.pick.borrow_mut() = Pick::None;
            render(&app);
        });
        b
    };
    let file = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let spinner = || {
        let s = adw::Spinner::new();
        s.set_valign(gtk::Align::Center);
        s
    };
    let mut restore: Option<Box<dyn Fn() -> (RestoreOptions, bool)>> = None;
    match &*st.pick.borrow() {
        Pick::None => {
            let r = row("Restore a backup", "A .zip from Settings → Backup. Or carry on to start fresh.");
            r.add_suffix(&again("Choose…"));
            g.add(&r);
            next_label("Continue", true);
        }
        Pick::Waiting(p) => {
            let r = row(&file(p), "Waiting for your music to be read, to match the backup's tracks with it…");
            r.add_suffix(&spinner());
            r.add_suffix(&clear("Don't restore"));
            g.add(&r);
            next_label("Restore", false);
        }
        Pick::Reading(p) => {
            let r = row(&file(p), "Reading the backup…");
            r.add_suffix(&spinner());
            g.add(&r);
            next_label("Restore", false);
        }
        Pick::Ready(path, b, p) => {
            let m = &b.manifest;
            let r = row(&file(path), &format!("Made on {} · {}", crate::backup::when(m.created), crate::backup::summary(b.counted_plays(), &m.counts)));
            r.add_suffix(&clear("Don't restore"));
            g.add(&r);
            let found = label(&crate::backup::found_text(p), "sn-welcome-note");
            found.set_wrap(true);
            let fr = adw::PreferencesRow::new();
            fr.set_child(Some(&found));
            fr.set_activatable(false);
            g.add(&fr);
            let settings = b.settings.is_some().then(|| switch("Its settings", "Your music folder, output device and sign-ins stay as they are here.", true));
            let analysis = (b.has_analysis() && m.counts.analysis > 0).then(|| switch("Its audio analysis", &format!("Results for {}, so they needn't be worked out again.", plural(m.counts.analysis, "track", "tracks")), true));
            let playlists = (!p.missing_playlists.is_empty()).then(|| {
                switch(
                    &format!("Write back {}", plural(p.missing_playlists.len(), "playlist", "playlists")),
                    "They're in the backup but not in your music folder.",
                    true,
                )
            });
            for s in [&settings, &analysis, &playlists].into_iter().flatten() {
                g.add(s);
            }
            restore = Some(Box::new(move || {
                let on = |s: &Option<adw::SwitchRow>| s.as_ref().is_some_and(|s| s.is_active());
                (RestoreOptions { mode: Mode::Merge, analysis: on(&analysis), playlists: on(&playlists) }, on(&settings))
            }));
            next_label("Restore", true);
        }
        Pick::Restoring(p) => {
            let r = row(&file(p), "Restoring…");
            r.add_suffix(&spinner());
            g.add(&r);
            next_label("Restoring…", false);
            f.skip.set_sensitive(false);
        }
        Pick::Restored(msg) => {
            let r = row("Restored", msg.strip_prefix("Restored ").unwrap_or(msg));
            r.add_prefix(&done_mark());
            g.add(&r);
            next_label("Continue", true);
        }
        Pick::Failed(p, e) => {
            let r = row(&file(p), e);
            r.add_suffix(&again("Choose another…"));
            g.add(&r);
            next_label("Continue", true);
        }
    }
    f.body.append(&g);

    let a = Rc::downgrade(app);
    f.next.connect_clicked(move |_| {
        let (Some(app), Some(st)) = (a.upgrade(), state()) else { return };
        let Some(options) = restore.as_ref() else {
            st.step.set(2);
            render(&app);
            return;
        };
        let (o, with_settings) = options();
        let Pick::Ready(path, b, _) = std::mem::replace(&mut *st.pick.borrow_mut(), Pick::None) else { return };
        *st.pick.borrow_mut() = Pick::Restoring(path.clone());
        render(&app);
        crate::backup::restore(&app, *b, o, with_settings, move |app, r| {
            let Some(st) = state() else { return };
            *st.pick.borrow_mut() = match r {
                Ok((_, msg)) => Pick::Restored(msg.to_string()),
                Err(e) => Pick::Failed(path, e.to_string()),
            };
            // Step 3 reads the restored settings.
            st.choices.set(None);
            render(app);
        });
    });
}

/// Step 3: analysis, the Liked playlist, weekly backups, sign-ins.
fn choices(app: &Rc<App>, st: &Rc<State>, f: &Frame) {
    let liked_name = vinile_library::edit::file_name_for(crate::liked::TITLE).unwrap_or_default();
    let liked_exists = app.settings.borrow().liked_playlist.is_none() && app.store().playlists.iter().any(|p| p.rel == liked_name);
    let c = st.choices.get().unwrap_or_else(|| {
        let s = app.settings.borrow();
        Choices { analysis: s.analysis, maest: s.analysis_maest, liked: false, auto_backup: s.auto_backup }
    });
    st.choices.set(Some(c));
    let set = |change: fn(&mut Choices, bool)| {
        move |r: &adw::SwitchRow| {
            if let Some(st) = state()
                && let Some(mut c) = st.choices.get()
            {
                change(&mut c, r.is_active());
                st.choices.set(Some(c));
            }
        }
    };

    let g = group(
        "Audio analysis",
        Some("Vinile listens to each track once to learn how it sounds. That gives radio, “similar in your library” and moods. It runs in the background at the lowest priority, and only reads your files."),
    );
    let counts = app.lib.reader().ok().and_then(|c| vinile_library::Library::analysis_counts(&c, vinile_analysis::VERSION).ok()).unwrap_or_default();
    let download = format!(
        "The first time, it downloads the analysis models from essentia.upf.edu ({:.0} MB).",
        vinile_analysis::models::total_size() as f64 / 1e6
    );
    let what = match (counts.done, counts.total) {
        (d, t) if t > 0 && d >= t => format!("All {} are analysed already (from your backup). New ones are analysed as they arrive.", plural(t, "track", "tracks")),
        (d, t) if d > 0 => format!("{} analysed already (from your backup); the other {} would be analysed in the background. {download}", plural(d, "track is", "tracks are"), fmt_count(t - d)),
        _ => download,
    };
    let r = switch("Analyse my music", &what, c.analysis);
    r.connect_active_notify(set(|c, on| c.analysis = on));
    g.add(&r);
    // The choice is easier once it runs, with the time left in view: say where that is.
    let finer = switch(
        "Finer similarity (MAEST)",
        &format!(
            "A larger model ({:.0} MB), slightly better at what sounds alike. It takes several times as long: hours, without a graphics card. Turn it off at any time in Settings → Analysis, where you see the time left. What is done is kept.",
            vinile_analysis::models::MAEST.size as f64 / 1e6
        ),
        c.maest,
    );
    finer.set_visible(c.analysis);
    finer.connect_active_notify(set(|c, on| c.maest = on));
    let f2 = finer.downgrade();
    r.connect_active_notify(move |r| {
        if let Some(f) = f2.upgrade() {
            f.set_visible(r.is_active());
        }
    });
    g.add(&finer);
    f.body.append(&g);

    if liked_exists {
        let g = group("Your likes as a playlist", None);
        let r = switch(
            &format!("Keep {liked_name} in step with your likes"),
            "It's in your music folder. Liking a track adds it there, and taking a track out of it unlikes it, here or in any other player.",
            c.liked,
        );
        r.connect_active_notify(set(|c, on| c.liked = on));
        g.add(&r);
        f.body.append(&g);
    }

    let g = group("Backups", None);
    let r = switch("Back up every week", "Plays, likes, mixes and playlists, kept in Vinile’s data folder (the last 8).", c.auto_backup);
    r.connect_active_notify(set(|c, on| c.auto_backup = on));
    g.add(&r);
    f.body.append(&g);

    let g = group("Scrobbling", None);
    let r = row("Last.fm, Libre.fm and ListenBrainz", "Sign-ins stay on the computer they were made on (they aren't in backups). Sign in again in Settings → Online.");
    let open = button("Open");
    let a = Rc::downgrade(app);
    open.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            finish(&app, state().and_then(|st| st.choices.get()));
            crate::pages::settings::set_tab(4);
            app.go(crate::nav::Route::Settings);
        }
    });
    r.add_suffix(&open);
    g.add(&r);
    f.body.append(&g);

    f.back.set_visible(true);
    let a = Rc::downgrade(app);
    f.back.connect_clicked(move |_| {
        let (Some(app), Some(st)) = (a.upgrade(), state()) else { return };
        st.step.set(1);
        render(&app);
    });
    f.next.set_label("Done");
    let a = Rc::downgrade(app);
    f.next.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            finish(&app, state().and_then(|st| st.choices.get()));
        }
    });
}

/// Skip the rest of the setup (checks).
pub fn skip(app: &Rc<App>) {
    finish(app, None);
}

/// Close the setup (with step 3's choices, or as they are when skipped) and show the app.
fn finish(app: &Rc<App>, choices: Option<Choices>) {
    let Some(st) = STATE.with(|s| s.borrow_mut().take()) else { return };
    if let Some(c) = choices {
        let mut s = app.settings.borrow_mut();
        s.analysis = c.analysis;
        s.analysis_maest = c.maest;
        s.auto_backup = c.auto_backup;
    }
    // A restore here left analysis to this moment: start (or stop) it as the settings now say.
    let (analysis, maest) = {
        let s = app.settings.borrow();
        (s.analysis, s.analysis_maest)
    };
    app.analysis.send(crate::analysis::Job::Maest(maest));
    app.analysis.send(crate::analysis::Job::Enable(analysis));
    if choices.is_some_and(|c| c.liked) {
        app.set_liked_playlist(true);
    }
    app.settings.borrow_mut().welcome_pending = false;
    app.save_settings();
    app.bar.root.set_visible(true);
    app.stage.set_visible_child_name("app");
    drop_default(&app.window);
    let holder = st.holder.clone();
    let stage = app.stage.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || stage.remove(&holder));
    app.refresh();
    if st.schedule_backups {
        crate::backup::schedule_auto(app);
    }
    tracing::info!("first-run setup {}", if choices.is_some() { "done" } else { "skipped" });
}
