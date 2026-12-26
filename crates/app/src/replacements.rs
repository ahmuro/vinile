//! Files replaced by a new version (an old MP3 by a FLAC): the note after a scan with Undo,
//! and the actions in Insights: "Same song" for a suggestion, "Not the same", Undo, and
//! "Replaced by…" to pick the new file by hand. The library does the work (see
//! `vinile_library::replace`); this keeps the queue, the lists and the toasts in step.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use vinile_library::Library;
use vinile_library::model::norm;
use vinile_library::replace::{Gone, How, Replacement, base_title};
use vinile_playback::engine::Command;
use vinile_playback::queue::QueueItem;

use crate::app::App;
use crate::widgets::{fmt_count, fmt_duration, label, plural};

thread_local! {
    /// Replacements from scans, gathered for one note.
    static PENDING: RefCell<Vec<Replacement>> = const { RefCell::new(Vec::new()) };
}

/// Run `work` off the main thread, then `done` with its result on it.
fn in_background<T: Send + 'static>(
    app: &Rc<App>,
    work: impl FnOnce(&Library) -> anyhow::Result<T> + Send + 'static,
    done: impl FnOnce(&Rc<App>, anyhow::Result<T>) + 'static,
) {
    let (lib, a) = (app.lib.clone(), Rc::downgrade(app));
    crate::background::run(
        move || work(&lib),
        move |r| {
            if let Some(app) = a.upgrade() {
                done(&app, r);
            }
        },
    );
}

/// Queue items of the old file, and of the id the new file had, play the new file as the track.
fn follow_in_queue(app: &Rc<App>, r: &Replacement) {
    if let Some(p) = app.player.get() {
        let to = QueueItem { track_id: r.track_id, path: app.lib.root().join(&r.new_path) };
        p.send(Command::Remap { ids: vec![r.track_id, r.absorbed], to });
    }
}

/// After a scan replaced files: the queue follows, and a note comes shortly (one for a batch).
pub fn noticed(app: &Rc<App>, list: &[Replacement]) {
    if list.is_empty() {
        return;
    }
    for r in list {
        tracing::info!("replaced {} ({}) by {} ({}), track {}", r.old_path, r.old_format, r.new_path, r.new_format, r.track_id);
        follow_in_queue(app, r);
    }
    let first = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        let first = p.is_empty();
        p.extend(list.iter().cloned());
        first
    });
    if first {
        let a = Rc::downgrade(app);
        glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            if let Some(app) = a.upgrade() {
                let list = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
                announce(&app, list);
            }
        });
    }
}

/// "New file for Thief: MP3 320 → FLAC 16/44.1, history kept".
pub fn describe(app: &Rc<App>, list: &[Replacement]) -> String {
    let s = app.store();
    if let [r] = list {
        let title = s.track_ix.get(&r.track_id).map(|&t| s.tracks[t].title.clone()).unwrap_or_else(|| r.new_path.clone());
        return format!("New file for {title}: {} → {}, history kept", r.old_format, r.new_format);
    }
    let mut albums: Vec<usize> = list.iter().filter_map(|r| s.track_ix.get(&r.track_id).and_then(|&t| s.tracks[t].album)).collect();
    albums.sort_unstable();
    albums.dedup();
    match albums.as_slice() {
        [a] => format!("New files for {} tracks on {}, history kept", fmt_count(list.len()), s.albums[*a].title),
        _ => format!("New files for {}, history kept", plural(list.len(), "track", "tracks")),
    }
}

/// The note, with Undo.
fn announce(app: &Rc<App>, list: Vec<Replacement>) {
    if list.is_empty() {
        return;
    }
    let text = describe(app, &list);
    tracing::info!("library news: {text}");
    let t = adw::Toast::builder().title(glib::markup_escape_text(&text)).timeout(10).button_label("Undo").build();
    let a = Rc::downgrade(app);
    t.connect_button_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            undo(&app, list.clone());
        }
    });
    app.toasts.add_toast(t);
}

/// After the library changed here (not through a scan): new lists, and the new file analysed.
fn changed(app: &Rc<App>) {
    crate::pages::insights::forget();
    app.reload();
    app.analysis.send(crate::analysis::Job::Rescan);
}

/// Undo replacements: each track goes back to its old (missing) file, and each new file is
/// a track of its own again.
pub fn undo(app: &Rc<App>, list: Vec<Replacement>) {
    let ids: Vec<i64> = list.iter().map(|r| r.id).collect();
    in_background(
        app,
        // Each on its own: one that can't be undone leaves the others to be.
        move |lib| Ok(ids.into_iter().map(|id| lib.undo_replacement(id)).collect::<Vec<_>>()),
        move |app, r| {
            let (mut undone, mut problem) = (0, None);
            match r {
                Ok(results) => {
                    for (rep, r) in list.iter().zip(results) {
                        match r {
                            // Queue items now playing the new file under the old track's id
                            // become the new file's own track again.
                            Ok(n) => {
                                undone += 1;
                                if let Some(p) = app.player.get() {
                                    p.send(Command::Remap { ids: vec![rep.track_id], to: QueueItem { track_id: n, path: app.lib.root().join(&rep.new_path) } });
                                }
                            }
                            Err(e) => problem = Some(e),
                        }
                    }
                }
                Err(e) => problem = Some(e),
            }
            changed(app);
            match problem {
                None => app.toast(if list.len() == 1 { "Undone. The new file is a track of its own again." } else { "Undone. The new files are tracks of their own again." }),
                Some(e) if undone == 0 => app.toast(&format!("Couldn't undo: {e}")),
                Some(e) => app.toast(&format!("Undone for {undone} of {}. The rest couldn't be: {e}", plural(list.len(), "file", "files"))),
            }
        },
    );
}

/// Track `missing` carries on with the file of track `new`.
pub fn take_over(app: &Rc<App>, missing: i64, new: i64, how: How) {
    in_background(
        app,
        move |lib| lib.take_over(missing, new, how),
        move |app, r| match r {
            Ok(rep) => {
                follow_in_queue(app, &rep);
                changed(app);
                announce(app, vec![rep]);
            }
            Err(e) => app.toast(&format!("Couldn't replace it: {e}")),
        },
    );
}

/// After a scan found files that may be new versions of missing ones (not sure enough to do
/// on its own): a note with a way to look.
pub fn suggest(app: &Rc<App>, n: usize) {
    let text = if n == 1 {
        "A file that went missing may have a new version in your library".to_string()
    } else {
        format!("{} files that went missing may have new versions in your library", fmt_count(n))
    };
    tracing::info!("library news: {text}");
    let t = adw::Toast::builder().title(glib::markup_escape_text(&text)).timeout(10).button_label("Review").build();
    let a = Rc::downgrade(app);
    t.connect_button_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            review(&app);
        }
    });
    app.toasts.add_toast(t);
}

/// Insights → Replaced files with the possible new versions open.
pub fn review(app: &Rc<App>) {
    crate::pages::insights::forget();
    crate::pages::insights::open(app, "suggested");
}

/// "Not the same song": that file isn't suggested for that track again.
pub fn reject(app: &Rc<App>, missing: i64, candidate: i64) {
    if let Err(e) = app.lib.reject_replacement(missing, candidate) {
        app.toast(&format!("Couldn't save that: {e}"));
        return;
    }
    crate::pages::insights::forget();
    app.refresh();
}

/// "Thief — Can · MP3 128 · 5:03 · 12 plays · liked · in 2 playlists"
pub fn gone_summary(g: &Gone) -> String {
    let mut parts = vec![g.format.clone(), fmt_duration(g.duration_ms as f64 / 1000.0)];
    if g.plays > 0 {
        parts.push(plural(g.plays as usize, "play", "plays"));
    }
    if g.liked {
        parts.push("liked".into());
    }
    if g.playlists > 0 {
        parts.push(format!("in {}", plural(g.playlists as usize, "playlist", "playlists")));
    }
    parts.join(" · ")
}

fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// Choose the file that replaced a missing one, from the library (likeliest first, or
/// searched).
pub fn pick_new_file(app: &Rc<App>, g: Gone) {
    let d = adw::Dialog::new();
    d.set_title("Which file replaced it?");
    d.set_content_width(600);
    d.set_content_height(620);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.add_css_class("sn-pick");

    let head = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let t = label(&format!("{} — {}", g.title, g.artist), "sn-pick-title");
    t.set_xalign(0.0);
    t.set_wrap(true);
    head.append(&t);
    let sub = label(&format!("{} · {}", file_name(&g.path), gone_summary(&g)), "dim-label");
    sub.set_xalign(0.0);
    sub.set_wrap(true);
    head.append(&sub);
    let note = label(
        "The file you pick carries on as this track: its plays, like and playlist spots stay, and playlists name the new file.",
        "sn-pick-note",
    );
    note.set_xalign(0.0);
    note.set_wrap(true);
    head.append(&note);
    content.append(&head);

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search your library"));
    crate::a11y::name_field(&search, "Search your library");
    content.append(&search);
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    list.set_valign(gtk::Align::Start);
    let sw = gtk::ScrolledWindow::new();
    sw.set_vexpand(true);
    sw.set_hscrollbar_policy(gtk::PolicyType::Never);
    sw.set_child(Some(&list));
    content.append(&sw);
    view.set_content(Some(&content));
    d.set_child(Some(&view));

    let base = base_title(&g.title);
    let (artist, album) = (norm(&g.artist), norm(&g.album));
    let fill = {
        let (a, list, d) = (Rc::downgrade(app), list.clone(), d.downgrade());
        let missing = g.track;
        let dur = g.duration_ms as f64 / 1000.0;
        move |query: &str| {
            let Some(app) = a.upgrade() else { return };
            while let Some(c) = list.first_child() {
                list.remove(&c);
            }
            let s = app.store();
            let words: Vec<String> = norm(query).split_whitespace().map(str::to_string).collect();
            let mut found: Vec<(i32, i64, usize)> = s
                .tracks
                .iter()
                .enumerate()
                .filter_map(|(i, t)| {
                    let mut score = 0;
                    if base_title(&t.title) == base {
                        score += 4;
                    }
                    if norm(&t.artist) == artist {
                        score += 2;
                    }
                    if !album.is_empty() && norm(&t.album_title) == album {
                        score += 1;
                    }
                    let off = ((t.duration - dur).abs() * 1000.0) as i64;
                    if off <= 10_000 {
                        score += 1;
                    }
                    if words.is_empty() {
                        (score >= 2).then_some((score, off, i))
                    } else {
                        let hay = norm(&format!("{} {} {} {}", t.title, t.artist, t.album_title, t.rel));
                        words.iter().all(|w| hay.contains(w.as_str())).then_some((score, off, i))
                    }
                })
                .collect();
            found.sort_by_key(|&(score, off, i)| (-score, off, i));
            if found.is_empty() {
                let r = adw::ActionRow::new();
                r.set_title(if words.is_empty() { "Nothing similar in your library. Search for it above." } else { "Nothing found" });
                list.append(&r);
            }
            for &(_, _, i) in found.iter().take(60) {
                let t = &s.tracks[i];
                let r = adw::ActionRow::new();
                r.set_title(&glib::markup_escape_text(&format!("{} — {}", t.title, t.artist)));
                let mut sub = format!("{} · {} · {}", file_name(&t.rel), t.short_quality(), fmt_duration(t.duration));
                if !t.album_title.is_empty() {
                    sub.push_str(&format!(" · {}", t.album_title));
                }
                r.set_subtitle(&glib::markup_escape_text(&sub));
                r.add_prefix(&crate::widgets::cover(t.art.as_ref(), 40, ""));
                r.set_activatable(true);
                r.set_widget_name(&format!("pick-{}", t.id));
                let (a, d, id) = (Rc::downgrade(&app), d.clone(), t.id);
                r.connect_activated(move |_| {
                    if let Some(d) = d.upgrade() {
                        d.close();
                    }
                    if let Some(app) = a.upgrade() {
                        take_over(&app, missing, id, How::Manual);
                    }
                });
                list.append(&r);
            }
        }
    };
    fill("");
    search.connect_search_changed(move |e| fill(&e.text()));
    d.present(Some(&app.window));
    search.grab_focus();
}
