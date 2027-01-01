//! Playlist dialogs: new, rename, change cover, delete (to the trash, after confirming), and the
//! question when a playlist already has what is being added.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use vinile_library::edit::AlreadyIn;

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

/// The question's words: `names` are the tracks the playlist has already (as “Title”), out of
/// `adding`; `copy` describes the file it has when that is another one ("MP3 320, from “Re”").
fn already_text(playlist: &str, adding: usize, names: &[String], copies: usize, copy: Option<&str>) -> (String, String) {
    let n = names.len();
    if adding == 1 {
        let name = &names[0];
        let body = match copy {
            Some(c) => format!("{name} is there as another file ({c}). Add this one too?"),
            None => format!("{name} is in this playlist. Add it again?"),
        };
        return (format!("Already in “{playlist}”"), body);
    }
    let heading = if n == adding { format!("All {n} tracks are already in “{playlist}”") } else { format!("{n} of {adding} tracks {} already in “{playlist}”", if n == 1 { "is" } else { "are" }) };
    const LISTED: usize = 5;
    let mut body = match names {
        [one] => one.clone(),
        _ if n > LISTED => format!("{} and {} more", names[..LISTED - 1].join(", "), n - (LISTED - 1)),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
        [] => String::new(),
    };
    body.push('.');
    match copies {
        0 => {}
        _ if copies == n => body.push_str(if n == 1 { " It is there as another file." } else { " They are there as other files." }),
        1 => body.push_str(" One of them is there as another file."),
        _ => body.push_str(&format!(" {copies} of them are there as other files.")),
    }
    (heading, body)
}

/// Some of the tracks being added (`known`) are in the playlist already: add them anyway, only
/// the others, or nothing.
pub fn already_in_playlist(app: &Rc<App>, pid: i64, ids: &[i64], at: Option<usize>, known: &[AlreadyIn]) {
    let new: Vec<i64> = ids.iter().copied().filter(|id| known.iter().all(|k| k.track != *id)).collect();
    let (heading, body) = {
        let s = app.store();
        let Some(&p) = s.playlist_ix.get(&pid) else { return };
        let track = |id: i64| s.track_ix.get(&id).map(|&t| &s.tracks[t]);
        let names: Vec<String> = known.iter().map(|k| track(k.track).map(|t| format!("“{}”", t.title)).unwrap_or_default()).collect();
        let copies = known.iter().filter(|k| k.track != k.present).count();
        let copy = known.first().filter(|k| k.track != k.present).and_then(|k| track(k.present)).map(|t| match t.album_title.as_str() {
            "" => t.short_quality(),
            album => format!("{}, from “{album}”", t.short_quality()),
        });
        already_text(&s.playlists[p].title, new.len() + known.len(), &names, copies, copy.as_deref())
    };
    let d = adw::AlertDialog::new(Some(&heading), Some(&body));
    d.add_response("cancel", "Cancel");
    if new.is_empty() {
        d.add_response("all", "Add anyway");
        d.set_default_response(Some("cancel"));
    } else {
        d.add_response("all", "Add all");
        d.add_response("new", &if new.len() == 1 { "Add the new one".to_string() } else { format!("Add the {} new ones", new.len()) });
        d.set_response_appearance("new", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("new"));
    }
    d.set_close_response("cancel");
    let (a, ids) = (Rc::downgrade(app), ids.to_vec());
    d.connect_response(None, move |_, r| {
        let Some(app) = a.upgrade() else { return };
        match r {
            "all" => app.add_to_playlist_now(pid, &ids, at),
            "new" => app.add_to_playlist_now(pid, &new, at),
            _ => {}
        }
    });
    d.present(Some(&app.window));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_says_which_tracks_are_there_already() {
        let names = |n: usize| (1..=n).map(|i| format!("“T{i}”")).collect::<Vec<_>>();
        let text = |adding, n, copies, copy| already_text("Road", adding, &names(n), copies, copy);
        assert_eq!(text(1, 1, 0, None), ("Already in “Road”".into(), "“T1” is in this playlist. Add it again?".into()));
        assert_eq!(text(1, 1, 1, Some("MP3 320")).1, "“T1” is there as another file (MP3 320). Add this one too?");
        assert_eq!(text(12, 1, 1, Some("MP3 320")), ("1 of 12 tracks is already in “Road”".into(), "“T1”. It is there as another file.".into()));
        assert_eq!(text(12, 3, 1, None), ("3 of 12 tracks are already in “Road”".into(), "“T1”, “T2” and “T3”. One of them is there as another file.".into()));
        assert_eq!(text(5, 5, 0, None), ("All 5 tracks are already in “Road”".into(), "“T1”, “T2”, “T3”, “T4” and “T5”.".into()));
        assert_eq!(text(9, 7, 7, None).1, "“T1”, “T2”, “T3”, “T4” and 3 more. They are there as other files.");
    }
}
