//! Backups from the app: Back up now, Restore (preview first), and the weekly automatic one
//! kept in Vinile's data folder (the last 8).

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

use vinile_library::Library;
use vinile_library::backup::{self, Backup, ExportOptions, Mode, Preview, RestoreOptions, RestoreReport};

use crate::app::App;
use crate::settings::Settings;
use crate::widgets::{fmt_count, plural};

/// Automatic backups kept.
pub const KEEP_AUTO: usize = 8;
const AUTO_PREFIX: &str = "vinile-auto-";
/// Automatic backups made before the rename (Sonance) are still the app's own: counted for the
/// weekly check and rotated out like the others.
const OLD_AUTO_PREFIX: &str = "sonance-auto-";
const WEEK: Duration = Duration::from_secs(7 * 86_400);

thread_local! {
    /// A backup or restore is running (one at a time).
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

pub fn dir(app: &App) -> PathBuf {
    app.lib.paths().data.join("backups")
}

fn stamp(fmt: &str) -> String {
    glib::DateTime::now_local().ok().and_then(|d| d.format(fmt).ok()).map(|s| s.to_string()).unwrap_or_else(|| "backup".into())
}

pub fn suggested_name() -> String {
    format!("vinile-backup-{}.zip", stamp("%Y-%m-%d"))
}

fn settings_json(app: &App) -> Option<Vec<u8>> {
    serde_json::to_vec_pretty(&app.settings.borrow().as_saved()).ok()
}

/// Run `f` on a thread; `done` gets its result on the main loop.
fn off_thread<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    let (tx, rx) = crossbeam_channel::bounded(1);
    if std::thread::Builder::new().name(name.into()).spawn(move || {
        let _ = tx.send(f());
    }).is_err()
    {
        return;
    }
    let mut done = Some(done);
    glib::timeout_add_local(Duration::from_millis(50), move || match rx.try_recv() {
        Ok(v) => {
            if let Some(f) = done.take() {
                f(v);
            }
            glib::ControlFlow::Break
        }
        Err(crossbeam_channel::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(_) => glib::ControlFlow::Break,
    });
}

fn busy(app: &App) -> bool {
    if BUSY.with(Cell::get) {
        app.toast("A backup or restore is already running");
        return true;
    }
    false
}

/// What a backup holds, in a few words. `plays`: those that count (as Insights counts them).
pub fn summary(plays: usize, c: &backup::Counts) -> String {
    let mut parts = vec![plural(plays, "play", "plays"), plural(c.likes, "like", "likes")];
    if c.analysis > 0 {
        parts.push(format!("analysis of {}", plural(c.analysis, "track", "tracks")));
    }
    if c.playlists > 0 {
        parts.push(plural(c.playlists, "playlist", "playlists"));
    }
    parts.join(", ")
}

pub fn back_up_to(app: &Rc<App>, path: PathBuf, analysis: bool, playlists: bool, done: impl FnOnce(&Rc<App>, anyhow::Result<backup::Manifest>) + 'static) {
    if busy(app) {
        return;
    }
    BUSY.with(|b| b.set(true));
    let lib = app.lib.clone();
    let o = ExportOptions { analysis, playlists, settings: settings_json(app) };
    let a = Rc::downgrade(app);
    off_thread("vinile-backup", move || lib.export_backup(&path, &o), move |r| {
        BUSY.with(|b| b.set(false));
        if let Some(app) = a.upgrade() {
            done(&app, r);
        }
    });
}

/// Back up now: ask where, then write the zip.
pub fn choose_and_back_up(app: &Rc<App>, analysis: bool, playlists: bool) {
    let d = gtk::FileDialog::builder().title("Save a backup").modal(true).initial_name(suggested_name()).build();
    if let Some(home) = glib::user_special_dir(glib::UserDirectory::Documents).or_else(|| Some(glib::home_dir())) {
        d.set_initial_folder(Some(&gio::File::for_path(home)));
    }
    let a = Rc::downgrade(app);
    d.save(Some(&app.window), gio::Cancellable::NONE, move |res| {
        let (Some(app), Ok(file)) = (a.upgrade(), res) else { return };
        let Some(mut path) = file.path() else { return };
        if path.extension().is_none_or(|e| e != "zip") {
            path.set_extension("zip");
        }
        app.toast("Backing up…");
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        back_up_to(&app, path, analysis, playlists, move |app, r| match r {
            Ok(m) => app.toast(&format!("Saved {name}: {}", summary(m.counts.counted_plays, &m.counts))),
            Err(e) => app.toast(&format!("Could not save the backup: {e:#}")),
        });
    });
}

/// Restore from a file: pick it, then the preview.
pub fn choose_and_restore(app: &Rc<App>) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Vinile backups"));
    filter.add_pattern("*.zip");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let d = gtk::FileDialog::builder().title("Restore a backup").modal(true).filters(&filters).build();
    let backups = dir(app);
    if backups.is_dir() {
        d.set_initial_folder(Some(&gio::File::for_path(&backups)));
    }
    let a = Rc::downgrade(app);
    d.open(Some(&app.window), gio::Cancellable::NONE, move |res| {
        if let (Some(app), Ok(file)) = (a.upgrade(), res)
            && let Some(path) = file.path()
        {
            start_restore(&app, path);
        }
    });
}

/// Read the backup and match its tracks, then ask.
pub fn start_restore(app: &Rc<App>, path: PathBuf) {
    read(app, path, |app, r| match r {
        Ok((b, p)) => restore_dialog(app, b, p),
        Err(e) => app.toast(&format!("Could not read the backup: {e:#}")),
    });
}

/// Read a backup and match its tracks against the library (on a thread).
pub fn read(app: &Rc<App>, path: PathBuf, done: impl FnOnce(&Rc<App>, anyhow::Result<(Backup, Preview)>) + 'static) {
    if busy(app) {
        return;
    }
    BUSY.with(|b| b.set(true));
    let lib = app.lib.clone();
    let a = Rc::downgrade(app);
    off_thread(
        "vinile-restore",
        move || -> anyhow::Result<(Backup, Preview)> {
            let b = backup::read_backup(&path)?;
            let p = b.preview(&lib)?;
            Ok((b, p))
        },
        move |r| {
            BUSY.with(|b| b.set(false));
            if let Some(app) = a.upgrade() {
                done(&app, r);
            }
        },
    );
}

pub fn when(ms: i64) -> String {
    glib::DateTime::from_unix_local(ms / 1000).ok().and_then(|d| d.format("%Y-%m-%d %H:%M").ok()).map(|s| s.to_string()).unwrap_or_default()
}

/// How many of the backup's tracks are in the library.
pub fn found_text(p: &Preview) -> String {
    // A backup keeps only the tracks that have something to restore (plays, likes, mixes…),
    // so this count is smaller than the library: say so, or it reads like tracks went missing.
    let total = p.matched + p.unmatched.len();
    if p.unmatched.is_empty() {
        format!(
            "It has history for {} (played, liked or in a mix), all of them in your library. Tracks without history have nothing to restore.",
            plural(total, "track", "tracks")
        )
    } else {
        format!(
            "It has history for {} (played, liked or in a mix). {} of them are in your library; {} aren't ({}, {}), so their part can't be restored.",
            plural(total, "track", "tracks"),
            fmt_count(p.matched),
            fmt_count(p.unmatched.len()),
            plural(p.unmatched_plays, "play", "plays"),
            plural(p.unmatched_likes, "like", "likes"),
        )
    }
}

fn restore_dialog(app: &Rc<App>, b: Backup, p: Preview) {
    let m = &b.manifest;
    let body = format!("Made on {} · {}", when(m.created), summary(b.counted_plays(), &m.counts));
    let d = adw::AlertDialog::new(Some("Restore this backup?"), Some(&body));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.add_css_class("sn-restore");

    let l = crate::widgets::label(&found_text(&p), "sn-restore-found");
    l.set_widget_name("restore-found");
    l.set_wrap(true);
    l.set_xalign(0.0);
    content.append(&l);
    if !p.unmatched.is_empty() {
        let e = gtk::Expander::new(Some("Show the tracks not found"));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        for (t, plays, liked) in p.unmatched.iter().take(100) {
            let mut text = format!("{} — {}", t.artist, t.title);
            if *plays > 0 {
                text.push_str(&format!(" · {}", plural(*plays, "play", "plays")));
            }
            if *liked {
                text.push_str(" · liked");
            }
            let row = crate::widgets::label(&text, "sn-restore-missing");
            row.set_xalign(0.0);
            row.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.set_tooltip_text(Some(&t.path));
            list.append(&row);
        }
        if p.unmatched.len() > 100 {
            list.append(&crate::widgets::label(&format!("and {} more", fmt_count(p.unmatched.len() - 100)), "sn-restore-missing"));
        }
        let sw = gtk::ScrolledWindow::new();
        sw.set_child(Some(&list));
        sw.set_max_content_height(180);
        sw.set_propagate_natural_height(true);
        e.set_child(Some(&sw));
        content.append(&e);
    }

    let merge = gtk::CheckButton::with_label("Add to what's here");
    let replace = gtk::CheckButton::with_label("Make it as it was in the backup");
    replace.set_group(Some(&merge));
    merge.set_active(true);
    let hint = |text: &str| {
        let l = crate::widgets::label(text, "sn-restore-hint");
        l.set_wrap(true);
        l.set_xalign(0.0);
        l
    };
    content.append(&merge);
    content.append(&hint("Plays are added (none counted twice), likes and the rest are kept and completed."));
    content.append(&replace);
    content.append(&hint("Plays, likes and the rest made here are replaced by the backup's."));

    let opt = |text: &str, on: bool| {
        let c = gtk::CheckButton::with_label(text);
        c.set_active(on);
        content.append(&c);
        c
    };
    let analysis = b.has_analysis().then(|| opt(&format!("Analysis results ({} tracks)", fmt_count(m.counts.analysis)), true));
    let settings = b.settings.is_some().then(|| opt("Settings (your music folder, output device and sign-ins stay as they are here)", true));
    let playlists = (!p.missing_playlists.is_empty()).then(|| {
        opt(&format!("Write back {} missing from your music folder", plural(p.missing_playlists.len(), "playlist", "playlists")), true)
    });
    let safety = crate::widgets::label("Before restoring, Vinile saves how things are now (Settings → Backup).", "sn-restore-note");
    safety.set_wrap(true);
    safety.set_xalign(0.0);
    content.append(&safety);
    d.set_extra_child(Some(&content));
    d.add_responses(&[("cancel", "Cancel"), ("restore", "Restore")]);
    d.set_response_appearance("restore", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    {
        let d2 = d.clone();
        replace.connect_toggled(move |r| {
            d2.set_response_appearance("restore", if r.is_active() { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
        });
    }
    let a = Rc::downgrade(app);
    let held = std::cell::RefCell::new(Some((b, p)));
    d.connect_response(None, move |_, r| {
        if r != "restore" {
            return;
        }
        let (Some(app), Some((b, p))) = (a.upgrade(), held.borrow_mut().take()) else { return };
        let o = RestoreOptions {
            mode: if replace.is_active() { Mode::Replace } else { Mode::Merge },
            analysis: analysis.as_ref().is_some_and(|c| c.is_active()),
            playlists: playlists.as_ref().is_some_and(|c| c.is_active()),
        };
        let with_settings = settings.as_ref().is_some_and(|c| c.is_active());
        restore(&app, b, p, o, with_settings, |_, _| {});
    });
    d.present(Some(&app.window));
}

/// What `restore` ends with: the report and the sentence saying what came back, or why not.
pub type Restored<'a> = Result<(&'a RestoreReport, &'a str), &'a str>;

/// Save how things are now, then restore. `done` gets the outcome (the first-run setup shows it;
/// elsewhere a toast says it).
pub fn restore(app: &Rc<App>, b: Backup, p: Preview, o: RestoreOptions, with_settings: bool, done: impl FnOnce(&Rc<App>, Restored) + 'static) {
    if busy(app) {
        done(app, Err("A backup or restore is already running"));
        return;
    }
    BUSY.with(|x| x.set(true));
    let quiet = crate::welcome::active();
    if !quiet {
        app.toast("Restoring…");
    }
    let lib = app.lib.clone();
    let safety = dir(app).join(format!("vinile-before-restore-{}.zip", stamp("%Y-%m-%d-%H%M%S")));
    let settings_now = settings_json(app);
    let a = Rc::downgrade(app);
    off_thread(
        "vinile-restore",
        move || -> anyhow::Result<(Backup, RestoreReport)> {
            std::fs::create_dir_all(safety.parent().unwrap_or(Path::new(".")))?;
            lib.export_backup(&safety, &ExportOptions { analysis: false, playlists: true, settings: settings_now })?;
            let r = lib.restore_backup(&b, &p, o)?;
            Ok((b, r))
        },
        move |r| {
            BUSY.with(|x| x.set(false));
            let Some(app) = a.upgrade() else { return };
            match r {
                Ok((b, report)) => {
                    let mut notes = Vec::new();
                    if with_settings && let Some(json) = &b.settings {
                        notes.extend(apply_settings(&app, json));
                    }
                    app.reload();
                    if let Some(msg) = app.relink_liked_playlist() {
                        notes.push(msg);
                    }
                    let mut parts = vec![plural(report.plays, "play", "plays"), plural(report.likes, "like", "likes")];
                    if report.analysis > 0 {
                        parts.push(format!("analysis of {}", plural(report.analysis, "track", "tracks")));
                    }
                    if !report.playlists_written.is_empty() {
                        parts.push(plural(report.playlists_written.len(), "playlist", "playlists"));
                    }
                    let mut msg = format!("Restored {}", parts.join(", "));
                    for n in &notes {
                        msg.push_str(&format!(". {n}"));
                    }
                    if !quiet {
                        app.toast(&msg);
                    }
                    crate::pages::settings_changed(&app);
                    done(&app, Ok((&report, &msg)));
                }
                Err(e) => {
                    let msg = format!("Could not restore: {e:#}");
                    if !quiet {
                        app.toast(&msg);
                    }
                    done(&app, Err(&msg));
                }
            }
        },
    );
}

/// Take the backup's settings, except what belongs to this computer or its accounts.
/// Returns notes for the toast.
fn apply_settings(app: &Rc<App>, json: &[u8]) -> Vec<String> {
    let Ok(mut s) = serde_json::from_slice::<Settings>(json) else { return vec!["Its settings could not be read".into()] };
    // The profile's own values (a check run's hold set aside), and the hold put back below.
    let held = app.settings.borrow().held_online.is_some();
    let cur = app.settings.borrow().as_saved();
    s.music_dir = cur.music_dir.clone();
    s.output_device = cur.output_device.clone();
    s.analysis_threads = cur.analysis_threads;
    s.analysis_gpu = cur.analysis_gpu;
    s.analysis_gpu_error = cur.analysis_gpu_error.clone();
    s.scrobble = cur.scrobble;
    s.now_playing = cur.now_playing;
    s.liked_playlist = cur.liked_playlist.clone();
    s.welcome_pending = cur.welcome_pending;
    if held {
        s.hold_offline();
    }
    let (analysis, maest) = (s.analysis, s.analysis_maest);
    let (rg, lib_opts) = (s.replaygain, s.library_options());
    *app.settings.borrow_mut() = s;
    app.save_settings();
    app.apply_compact();
    if rg != cur.replaygain {
        app.set_replaygain(rg);
    }
    app.lib.set_options(lib_opts);
    // As the switches in Settings → Analysis do; in the first-run setup, its last step
    // decides (analysis starts with a download).
    if crate::welcome::active() {
        return Vec::new();
    }
    if analysis != cur.analysis {
        app.analysis.send(crate::analysis::Job::Enable(analysis));
    }
    if maest != cur.analysis_maest {
        app.analysis.send(crate::analysis::Job::Maest(maest));
    }
    Vec::new()
}

/// The automatic backup: a few minutes after start-up, then every 6 hours, back up when the
/// last automatic one is a week old (playlists included, analysis left out), keeping 8.
pub fn schedule_auto(app: &Rc<App>) {
    let a = Rc::downgrade(app);
    glib::timeout_add_local_once(Duration::from_secs(120), move || {
        if let Some(app) = a.upgrade() {
            auto_backup(&app);
            let a = Rc::downgrade(&app);
            glib::timeout_add_local(Duration::from_secs(6 * 3600), move || match a.upgrade() {
                Some(app) => {
                    auto_backup(&app);
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
        }
    });
}

/// Automatic backups in the folder, newest first.
pub fn auto_backups(app: &App) -> Vec<(PathBuf, std::time::SystemTime, u64)> {
    Library::list_backups(&dir(app))
        .into_iter()
        .filter(|(p, _, _)| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(AUTO_PREFIX) || n.to_string_lossy().starts_with(OLD_AUTO_PREFIX)))
        .collect()
}

pub fn auto_backup(app: &Rc<App>) {
    if !app.settings.borrow().auto_backup || BUSY.with(Cell::get) {
        return;
    }
    let recent = auto_backups(app).first().is_some_and(|(_, t, _)| t.elapsed().is_ok_and(|e| e < WEEK));
    if recent {
        return;
    }
    let d = dir(app);
    if std::fs::create_dir_all(&d).is_err() {
        return;
    }
    let path = d.join(format!("{AUTO_PREFIX}{}.zip", stamp("%Y-%m-%d")));
    back_up_to(app, path, false, true, |app, r| match r {
        Ok(_) => {
            // Keep the newest 8 automatic ones (only files this feature made).
            for (old, _, _) in auto_backups(app).into_iter().skip(KEEP_AUTO) {
                let _ = std::fs::remove_file(old);
            }
            crate::pages::settings_changed(app);
        }
        Err(e) => tracing::warn!("automatic backup: {e:#}"),
    });
}
