//! Settings → Backup: back up now, restore from a file, and the automatic weekly backups.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::app::App;
use crate::backup;
use crate::pages::settings::{body, button, group, switch_row};

thread_local! {
    /// Choices for the next "Back up now" (for this session).
    static WITH_ANALYSIS: Cell<bool> = const { Cell::new(false) };
    static WITH_PLAYLISTS: Cell<bool> = const { Cell::new(true) };
}

fn size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e6 { format!("{:.1} MB", b / 1e6) } else { format!("{:.0} kB", (b / 1e3).max(1.0)) }
}

fn modified(t: std::time::SystemTime) -> String {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    crate::widgets::fmt_when(secs * 1000)
}

pub fn backup_tab(app: &Rc<App>) -> gtk::Widget {
    let b = body();

    let g = group(
        "Back up",
        Some("One file with your plays, likes, lyrics timing, where you left albums and playlists, the covers and pictures you chose, and your settings. Your music isn't included, and sign-ins stay in the keyring."),
    );
    let analysed = app.lib.reader().ok().and_then(|c| c.query_row("SELECT COUNT(*) FROM analysis WHERE error IS NULL", [], |r| r.get::<_, i64>(0)).ok()).unwrap_or(0);
    let mb = (analysed as f64 * 13.0 / 1000.0).max(1.0);
    g.add(&switch_row(
        "Include analysis results",
        &format!("About {mb:.0} MB for {} analysed tracks; restoring them skips analysing again", crate::widgets::fmt_count(analysed as usize)),
        WITH_ANALYSIS.with(Cell::get),
        |on| WITH_ANALYSIS.with(|c| c.set(on)),
    ));
    g.add(&switch_row(
        "Include copies of your playlists",
        "Restoring can write back playlists missing from your music folder",
        WITH_PLAYLISTS.with(Cell::get),
        |on| WITH_PLAYLISTS.with(|c| c.set(on)),
    ));
    let now = adw::ButtonRow::new();
    now.set_title("Back up now…");
    now.set_widget_name("backup-now");
    now.set_start_icon_name(Some("document-save-symbolic"));
    let a = Rc::downgrade(app);
    now.connect_activated(move |_| {
        if let Some(app) = a.upgrade() {
            backup::choose_and_back_up(&app, WITH_ANALYSIS.with(Cell::get), WITH_PLAYLISTS.with(Cell::get));
        }
    });
    g.add(&now);
    b.append(&g);

    let g = group("Restore", Some("You'll see how much of the backup matches your library before anything changes."));
    let r = adw::ButtonRow::new();
    r.set_title("Restore from a file…");
    r.set_start_icon_name(Some("document-open-symbolic"));
    let a = Rc::downgrade(app);
    r.connect_activated(move |_| {
        if let Some(app) = a.upgrade() {
            backup::choose_and_restore(&app);
        }
    });
    g.add(&r);
    b.append(&g);

    let g = group(
        "Automatic backups",
        Some(&format!("Once a week, kept in Vinile's data folder (the last {}). Playlists included, analysis left out.", backup::KEEP_AUTO)),
    );
    let a = Rc::downgrade(app);
    g.add(&switch_row("Back up every week", "", app.settings.borrow().auto_backup, move |on| {
        if let Some(app) = a.upgrade() {
            app.settings.borrow_mut().auto_backup = on;
            app.save_settings();
            if on {
                backup::auto_backup(&app);
            }
        }
    }));
    let dir = backup::dir(app);
    let open = button("Open folder", "flat");
    open.set_sensitive(dir.is_dir());
    let d2 = dir.clone();
    open.connect_clicked(move |_| {
        let uri = gio::File::for_path(&d2).uri();
        let _ = gio::AppInfo::launch_default_for_uri(&uri, gio::AppLaunchContext::NONE);
    });
    g.set_header_suffix(Some(&open));
    let list = vinile_library::Library::list_backups(&dir);
    if list.is_empty() {
        let r = adw::ActionRow::new();
        r.set_title("No backups here yet");
        g.add(&r);
    }
    for (path, t, bytes) in list {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // (Also as named before the rename from Sonance.)
        let kind = if name.starts_with("vinile-auto-") || name.starts_with("sonance-auto-") {
            "Weekly"
        } else if name.starts_with("vinile-before-restore-") || name.starts_with("sonance-before-restore-") {
            "Before a restore"
        } else {
            "Saved here"
        };
        let r = adw::ActionRow::new();
        r.set_title(&glib::markup_escape_text(&format!("{kind} · {}", modified(t))));
        r.set_subtitle(&glib::markup_escape_text(&format!("{name} · {}", size(bytes))));
        let btn = button("Restore…", "");
        let (a, p) = (Rc::downgrade(app), path.clone());
        btn.connect_clicked(move |_| {
            if let Some(app) = a.upgrade() {
                backup::start_restore(&app, p.clone());
            }
        });
        r.add_suffix(&btn);
        g.add(&r);
    }
    b.append(&g);
    b.upcast()
}
