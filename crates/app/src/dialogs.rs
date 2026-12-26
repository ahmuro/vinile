//! Playlist dialogs: new, rename, change cover, delete (to the trash, after confirming).

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::app::App;
use crate::nav::Route;

fn name_dialog(app: &Rc<App>, heading: &str, initial: &str, ok: &str, done: impl Fn(&Rc<App>, String) + 'static) {
    let d = adw::AlertDialog::new(Some(heading), None);
    let entry = gtk::Entry::new();
    entry.set_text(initial);
    entry.set_activates_default(true);
    entry.add_css_class("sn-dialog-entry");
    d.set_extra_child(Some(&entry));
    d.add_responses(&[("cancel", "Cancel"), ("ok", ok)]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    d.set_response_enabled("ok", !initial.trim().is_empty());
    let d2 = d.clone();
    entry.connect_changed(move |e| d2.set_response_enabled("ok", !e.text().trim().is_empty()));
    let a = Rc::downgrade(app);
    let e = entry.clone();
    d.connect_response(None, move |_, r| {
        if r == "ok"
            && let Some(app) = a.upgrade() {
                done(&app, e.text().trim().to_string());
            }
    });
    d.present(Some(&app.window));
    entry.grab_focus();
}

/// Create a playlist (optionally with tracks) and open it.
pub fn new_playlist(app: &Rc<App>, tracks: Vec<usize>) {
    name_dialog(app, "New playlist", "", "Create", move |app, name| {
        let store = app.store();
        let ids: Vec<i64> = tracks.iter().map(|&t| store.tracks[t].id).collect();
        drop(store);
        match app.lib.create_playlist(&name, &ids) {
            Ok(pid) => {
                app.reload();
                app.toast(&format!("Created “{name}”"));
                app.go(Route::Playlist(pid));
            }
            Err(e) => app.toast(&format!("Could not create the playlist: {e}")),
        }
    });
}

/// "Save as playlist": today's tracks of a mix, frozen into a playlist file.
pub fn save_mix(app: &Rc<App>, mix_id: &str) {
    let set = app.current_mixes();
    let Some(m) = set.get(mix_id).map(|i| &set.mixes[i]) else { return };
    let date = glib::DateTime::now_local().ok().and_then(|d| d.format("%-d %b %Y").ok()).map(|s| s.to_string()).unwrap_or_default();
    let name = format!("{} · {date}", m.title);
    let tracks = m.tracks.clone();
    name_dialog(app, "Save as playlist", &name, "Save", move |app, name| {
        let store = app.store();
        let ids: Vec<i64> = tracks.iter().map(|&t| store.tracks[t].id).collect();
        drop(store);
        match app.lib.create_playlist(&name, &ids) {
            Ok(pid) => {
                app.reload();
                app.toast(&format!("Saved as “{name}”"));
                app.go(Route::Playlist(pid));
            }
            Err(e) => app.toast(&format!("Could not save the playlist: {e}")),
        }
    });
}

pub fn rename_playlist(app: &Rc<App>, pid: i64) {
    let store = app.store();
    let Some(&i) = store.playlist_ix.get(&pid) else { return };
    let title = store.playlists[i].title.clone();
    drop(store);
    let initial = title.clone();
    name_dialog(app, "Rename playlist", &initial, "Rename", move |app, name| {
        if name == title {
            return;
        }
        match app.rename_playlist(pid, &name) {
            Ok(()) => app.toast(&format!("Renamed to “{name}”")),
            Err(e) => app.toast(&format!("Could not rename: {e}")),
        }
    });
}

pub fn delete_playlist(app: &Rc<App>, pid: i64) {
    let store = app.store();
    let Some(&i) = store.playlist_ix.get(&pid) else { return };
    let (title, file) = (store.playlists[i].title.clone(), store.playlists[i].file.clone());
    drop(store);
    let d = adw::AlertDialog::new(
        Some(&format!("Delete “{title}”?")),
        Some(&format!("{file} will be moved to the trash. The tracks stay in your library.")),
    );
    d.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
    d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let a = Rc::downgrade(app);
    d.connect_response(None, move |_, r| {
        if r != "delete" {
            return;
        }
        let Some(app) = a.upgrade() else { return };
        let Ok(path) = app.lib.playlist_path(pid) else { return };
        let file = file.clone();
        let title = title.clone();
        match gio::File::for_path(&path).trash(gio::Cancellable::NONE) {
            Ok(()) => {
                removed(&app, pid, &path);
                app.toast(&format!("Moved “{title}” to the trash"));
            }
            // Some drives have no trash (removable or network mounts): offer to delete for good.
            Err(e) => {
                tracing::warn!("could not trash {}: {e}", path.display());
                let d = adw::AlertDialog::new(
                    Some("The trash is not available here"),
                    Some(&format!("{file} cannot be moved to the trash on this drive. Delete it permanently?")),
                );
                d.add_responses(&[("cancel", "Cancel"), ("delete", "Delete permanently")]);
                d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
                d.set_default_response(Some("cancel"));
                d.set_close_response("cancel");
                let (a, title) = (Rc::downgrade(&app), title.clone());
                d.connect_response(None, move |_, r| {
                    let Some(app) = a.upgrade() else { return };
                    if r != "delete" {
                        return;
                    }
                    match std::fs::remove_file(&path) {
                        Ok(()) => {
                            removed(&app, pid, &path);
                            app.toast(&format!("Deleted “{title}”"));
                        }
                        Err(e) => app.toast(&format!("Could not delete: {e}")),
                    }
                });
                d.present(Some(&app.window));
            }
        }
    });
    d.present(Some(&app.window));
}

/// After the playlist file is gone: update the library now (not waiting for the watcher).
fn removed(app: &Rc<App>, pid: i64, path: &std::path::Path) {
    let _ = app.lib.apply_paths(&[path.to_path_buf()]);
    if app.route() == Route::Playlist(pid) {
        app.go(Route::Home);
    }
    app.reload();
}

pub fn change_cover(app: &Rc<App>, pid: i64) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Images"));
    filter.add_mime_type("image/jpeg");
    filter.add_mime_type("image/png");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder().title("Choose a cover").modal(true).filters(&filters).build();
    let a = Rc::downgrade(app);
    dialog.open(Some(&app.window), gio::Cancellable::NONE, move |res| {
        let (Some(app), Ok(file)) = (a.upgrade(), res) else { return };
        let Some(path) = file.path() else { return };
        // Stored in the app's data folder (never next to the music), as a 640 px JPEG.
        let dir = app.lib.paths().data.join("playlist-covers");
        let name = format!("{pid}-{}.jpg", glib::real_time());
        let out = dir.join(&name);
        let a = Rc::downgrade(&app);
        crate::background::run(
            move || {
                std::fs::create_dir_all(&dir)?;
                let img = vinile_library::artwork::open(&path)?;
                crate::art::save_jpeg(&img.resize_to_fill(640, 640, image::imageops::FilterType::Lanczos3).to_rgb8(), &out)
            },
            move |saved| {
                let Some(app) = a.upgrade() else { return };
                match saved {
                    Ok(()) => app.set_playlist_cover(pid, Some(name)),
                    Err(e) => app.toast(&format!("Could not use that image: {e}")),
                }
            },
        );
    });
}
