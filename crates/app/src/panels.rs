//! The right-hand panels: track info (tags read live from the file) and the queue.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib, pango};
use lofty::prelude::*;

use vinile_playback::decode::SourceInfo;
use vinile_playback::engine::Command;
use vinile_playback::queue::{QueueItem, Slot};

use crate::app::App;
use crate::nav::Route;
use crate::player::PlayerUi;
use crate::store::Store;
use crate::widgets::{cover, ellipsized, fmt_duration, fmt_when, icon_button, label, toggle_class};

pub fn panel_shell(title: &str, actions: &[gtk::Widget], body: &impl IsA<gtk::Widget>, on_close: Rc<dyn Fn()>) -> gtk::Widget {
    let p = gtk::Box::new(gtk::Orientation::Vertical, 0);
    p.add_css_class("sn-panel");
    p.set_size_request(340, -1);
    p.set_hexpand(false);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    head.add_css_class("sn-panel-head");
    let close = icon_button("window-close-symbolic", "Close panel", &["small", "sn-panel-close"]);
    close.connect_clicked(move |_| on_close());
    head.append(&close);
    let t = label(title, "");
    t.set_hexpand(true);
    head.append(&t);
    for a in actions {
        head.append(a);
    }
    head.set_margin_end(72); // room for the window controls overlaid at the top-right
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&head));
    p.append(&handle);
    let s = gtk::ScrolledWindow::new();
    s.set_hscrollbar_policy(gtk::PolicyType::Never);
    s.set_vexpand(true);
    s.set_child(Some(body));
    p.append(&s);
    p.upcast()
}

fn kv_grid(rows: &[(String, String)]) -> gtk::Grid {
    let g = gtk::Grid::new();
    g.set_column_spacing(12);
    g.set_row_spacing(5);
    for (r, (k, v)) in rows.iter().enumerate() {
        let kl = label(k, "sn-k");
        kl.set_valign(gtk::Align::Start);
        kl.set_wrap(true);
        kl.set_wrap_mode(pango::WrapMode::WordChar);
        kl.set_width_chars(11);
        kl.set_max_width_chars(11);
        g.attach(&kl, 0, r as i32, 1, 1);
        let vl = label(v, "sn-v");
        vl.set_wrap(true);
        vl.set_wrap_mode(pango::WrapMode::WordChar);
        vl.set_hexpand(true);
        vl.set_selectable(true);
        vl.set_width_chars(1);
        vl.set_max_width_chars(28);
        g.attach(&vl, 1, r as i32, 1, 1);
    }
    g
}

fn kv(k: &str, v: impl Into<String>) -> (String, String) {
    (k.to_string(), v.into())
}

fn link_label(app: &Rc<App>, parts: &[(String, Option<Route>)], class: &str) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let mut markup = String::new();
    for (i, (text, route)) in parts.iter().enumerate() {
        if i > 0 {
            markup.push_str(", ");
        }
        let t = glib::markup_escape_text(text);
        match route {
            Some(r) => markup.push_str(&format!("<a href=\"{}\">{t}</a>", crate::table::uri_for(r))),
            None => markup.push_str(&t),
        }
    }
    let l = label("", class);
    l.set_markup(&markup);
    l.set_wrap(true);
    l.add_css_class("link");
    let a = Rc::downgrade(app);
    l.connect_activate_link(move |_, uri| {
        if let Some(app) = a.upgrade() {
            app.open_uri(uri);
        }
        glib::Propagation::Stop
    });
    b.append(&l);
    b.upcast()
}

// ---------------------------------------------------------------- info

pub fn info_panel(app: &Rc<App>, idx: Option<usize>, playing: Option<SourceInfo>, on_close: Rc<dyn Fn()>) -> gtk::Widget {
    let store = app.store();
    let Some(idx) = idx else {
        let l = label("Play something, or choose “Track info” on any track, to see its details here.", "sn-bar-artist");
        l.set_margin_start(16);
        l.set_margin_end(16);
        l.set_wrap(true);
        return panel_shell("Track info", &[], &l, on_close);
    };
    let t = &store.tracks[idx];
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_start(16);
    body.set_margin_end(16);
    body.set_margin_bottom(16);
    body.append(&cover(t.art.as_ref(), 308, "r6"));
    let title = label(&t.title, "sn-now-title");
    title.set_margin_top(12);
    title.set_wrap(true);
    body.append(&title);
    let artists: Vec<(String, Option<Route>)> = if t.credits.is_empty() {
        vec![(t.artist.clone(), None)]
    } else {
        t.credits.iter().map(|(id, n)| (n.clone(), Some(Route::Artist(*id)))).collect()
    };
    body.append(&link_label(app, &artists, "sn-bar-artist"));
    if let Some(a) = t.album {
        body.append(&link_label(app, &[(store.albums[a].title.clone(), Some(Route::Album(store.albums[a].id)))], "sn-bar-artist"));
    }

    sound_section(app, &store, idx, &body);

    if let Some(info) = &playing {
        body.append(&label("PLAYING NOW", "sn-kv-head"));
        let mut rows = vec![kv(
            "Decoded",
            format!(
                "{} · {} · {} kHz · {} ch",
                info.codec,
                info.bits_per_sample.map(|b| format!("{b}-bit")).unwrap_or_else(|| "lossy".into()),
                crate::store::khz(info.spec.rate),
                info.spec.channels
            ),
        )];
        rows.push(kv("Sent as", format!("{:?}", info.spec.format)));
        if let Some(g) = info.gain_db {
            rows.push(kv("ReplayGain", format!("{g:+.1} dB applied")));
        }
        if info.trim_start > 0 || info.trim_end > 0 {
            rows.push(kv("Gapless", format!("{} + {} samples trimmed", info.trim_start, info.trim_end)));
        }
        body.append(&kv_grid(&rows));
    }

    body.append(&label("AUDIO", "sn-kv-head"));
    let mb = t.size as f64 / 1_048_576.0;
    body.append(&kv_grid(&[
        kv("Codec", t.codec.clone()),
        kv("Sample rate", format!("{} Hz", t.sample_rate)),
        kv("Bit depth", t.bit_depth.filter(|_| t.lossless).map(|b| format!("{b}-bit")).unwrap_or("— (lossy)".into())),
        kv("Bitrate", format!("{} kbps", t.bitrate)),
        kv("Channels", t.channels.to_string()),
        kv("Duration", fmt_duration(t.duration)),
        kv("File size", format!("{mb:.1} MB")),
    ]));

    body.append(&label("FILE", "sn-kv-head"));
    body.append(&kv_grid(&[kv("Path", t.rel.clone()), kv("Added", fmt_when(t.added_at * 1000))]));

    if let Ok(conn) = app.lib.reader()
        && let Ok(s) = app.lib.track_stats(&conn, t.id) {
            let when = |ms: Option<i64>| ms.map(fmt_when).unwrap_or_else(|| "—".into());
            body.append(&label("YOUR LISTENING", "sn-kv-head"));
            body.append(&kv_grid(&[
                kv("Plays", s.plays.to_string()),
                kv("Skips", s.skips.to_string()),
                kv("First played", when(s.first_played_ms)),
                kv("Last played", when(s.last_played_ms)),
                kv("Liked", if store.liked(idx) { "Yes" } else { "No" }),
            ]));
        }

    // Read off the main thread: neither a slow disk nor a damaged file may hold up the window.
    let tags = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&tags);
    let (path, tags) = (t.path.clone(), tags.downgrade());
    crate::background::run(
        move || Ok(read_tags(&path)),
        move |r| {
            if let (Some(b), Ok(rows)) = (tags.upgrade(), r)
                && !rows.is_empty()
            {
                b.append(&label("TAGS", "sn-kv-head"));
                b.append(&kv_grid(&rows));
            }
        },
    );
    let actions: Vec<gtk::Widget> = {
        let b = icon_button("folder-open-symbolic", "Open containing folder", &["small"]);
        let (a, p) = (Rc::downgrade(app), t.path.clone());
        b.connect_clicked(move |_| {
            if let Some(app) = a.upgrade() {
                app.open_folder(&p);
            }
        });
        vec![b.upcast()]
    };
    panel_shell("Track info", &actions, &body, on_close)
}

/// What analysis says about the track: moods, tempo, styles, and similar tracks.
fn sound_section(app: &Rc<App>, store: &Store, idx: usize, body: &gtk::Box) {
    let id = store.tracks[idx].id;
    let sound = app.sound.borrow().clone();
    let analysed = sound.as_ref().filter(|s| s.index.contains(id));
    let Some(sound) = analysed else {
        if app.settings.borrow().analysis {
            body.append(&label("SOUND", "sn-kv-head"));
            body.append(&hint("Not analysed yet. Moods and similar tracks appear here once analysis reaches this track."));
        }
        return;
    };
    // Styles: up to three, each at least half as clear as the strongest (the model's scores
    // are low for music it finds ambiguous, so a fixed cut-off would hide many tracks').
    let styles: Vec<&str> = sound
        .styles
        .get(&id)
        .map(|st| {
            let top = st.first().map(|s| s.1).unwrap_or(0.0);
            st.iter().filter(|(_, v)| *v >= 0.05 && *v >= top * 0.5).take(3).map(|(n, _)| crate::analysis::Sound::style_name(*n)).collect()
        })
        .unwrap_or_default();
    let moods = sound.moods_of(id);
    body.append(&label("SOUND", "sn-kv-head"));

    // Moods that stand out for this track. Those you said it isn't stay, crossed out.
    {
        let excluded = app.mood_exclusions.borrow();
        if !moods.is_empty() {
            let chips = gtk::FlowBox::new();
            chips.set_selection_mode(gtk::SelectionMode::None);
            chips.set_max_children_per_line(6);
            chips.set_column_spacing(6);
            chips.set_row_spacing(6);
            chips.add_css_class("sn-mood-chips");
            for (mood, p) in moods {
                let off = excluded.contains(&(id, mood));
                let b = gtk::Button::with_label(mood.name());
                b.add_css_class("sn-chip-btn");
                b.add_css_class("sn-mood");
                toggle_class(&b, "off", off);
                let name = mood.name().to_lowercase();
                b.set_tooltip_text(Some(&if off {
                    format!("You said this isn’t {name}")
                } else {
                    format!("More {name} than {:.0}% of your library", (p * 100.0).floor().min(99.0))
                }));
                let a = Rc::downgrade(app);
                b.connect_clicked(move |b| {
                    if let Some(app) = a.upgrade() {
                        crate::menu::mood_menu(&app, id, mood, b.upcast_ref());
                    }
                });
                chips.append(&b);
            }
            body.append(&chips);
        } else {
            // Analysed, but middling on every mood next to the rest of the library.
            let h = hint("No mood stands out against the rest of your library.");
            h.set_widget_name("no-mood");
            h.set_xalign(0.0);
            h.set_margin_start(0);
            h.set_margin_top(2);
            h.set_margin_bottom(8);
            h.set_tooltip_text(Some("A mood shows when the track clearly has it and has more of it than three quarters of your library."));
            body.append(&h);
        }
    }
    // No tempo here: bliss's estimate is often off by double or half (radio allows for that).
    if !styles.is_empty() {
        body.append(&kv_grid(&[kv("Style", styles.join(" · "))]));
    }

    // Similar in your library (other versions of the same song left out).
    let key = |t: usize| crate::radio::song_key(&store.tracks[t].title, &store.tracks[t].artist);
    let own = key(idx);
    let mut seen = std::collections::HashSet::from([own]);
    let similar: Vec<usize> = sound
        .index
        .similar(id, 40, |_| false)
        .into_iter()
        .filter_map(|(t, _)| store.track_ix.get(&t).copied())
        .filter(|&t| seen.insert(key(t)))
        .take(15)
        .collect();
    if !sound.index.has_vector(id) {
        body.append(&label("SIMILAR IN YOUR LIBRARY", "sn-kv-head"));
        body.append(&hint("Similar tracks appear here once the similarity pass (MAEST) reaches this track."));
        return;
    }
    if similar.is_empty() {
        return;
    }
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let l = label("SIMILAR IN YOUR LIBRARY", "sn-kv-head");
    l.set_hexpand(true);
    head.append(&l);
    let radio = icon_button("vinile-radio-symbolic", "Start radio from this track", &["small", "sn-kv-head-btn"]);
    let a = Rc::downgrade(app);
    radio.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.start_radio(crate::radio::Seed::Tracks(vec![id]));
        }
    });
    head.append(&radio);
    body.append(&head);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.add_css_class("sn-similar");
    let context = format!("similar:{id}");
    let all = Rc::new(similar.clone());
    for (k, &t) in similar.iter().enumerate() {
        let r = qrow(app, store, t, false, None);
        let (a, ctx, all) = (Rc::downgrade(app), context.clone(), all.clone());
        on_click(&r, move || {
            if let Some(app) = a.upgrade() {
                app.play(&ctx, &all, k, false);
            }
        });
        list.append(&r);
    }
    body.append(&list);
}

/// Every text tag in the file, read now (the file may have changed since the scan).
fn read_tags(path: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Ok(tagged) = vinile_library::tags::open(path)
        && let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            for item in tag.items() {
                let Some(v) = item.value().text() else { continue };
                let key = format!("{:?}", item.key());
                if key.contains("Lyrics") || v.trim().is_empty() {
                    continue;
                }
                let key = friendly_key(&key).to_string();
                out.push((key, v.chars().take(160).collect()));
            }
        }
    // MP4 files whose tags lofty could not read in full: the lenient reader.
    let is_mp4 = path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "m4a" | "mp4" | "m4b"));
    if is_mp4 && out.len() < 3
        && let Some(ilst) = vinile_library::mp4::read_ilst(path) {
            out.clear();
            let mut items: Vec<(&String, &String)> = ilst.text.iter().collect();
            items.sort();
            for (k, v) in items {
                if k == "©lyr" || v.trim().is_empty() {
                    continue;
                }
                out.push((mp4_key(k), v.chars().take(160).collect()));
            }
            if let Some((n, of)) = ilst.track {
                out.push(("Track".into(), if of > 0 { format!("{n} of {of}") } else { n.to_string() }));
            }
            if let Some((n, of)) = ilst.disc {
                out.push(("Disc".into(), if of > 0 { format!("{n} of {of}") } else { n.to_string() }));
            }
        }
    out
}

fn mp4_key(k: &str) -> String {
    let named = match k {
        "©nam" => "Title",
        "©ART" => "Artist",
        "©alb" => "Album",
        "aART" => "Album artist",
        "©day" => "Date",
        "©gen" => "Genre",
        "©wrt" => "Composer",
        "©cmt" => "Comment",
        "©too" => "Encoder",
        "cprt" => "Copyright",
        "soar" => "Artist sort",
        "soaa" => "Album artist sort",
        "soal" => "Album sort",
        "sonm" => "Title sort",
        _ => "",
    };
    if !named.is_empty() {
        return named.to_string();
    }
    match k.strip_prefix("----:") {
        Some(name) => {
            let lower = name.to_lowercase();
            let mut c = lower.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
        None => k.to_string(),
    }
}

fn friendly_key(k: &str) -> &str {
    match k {
        "TrackTitle" => "Title",
        "TrackArtist" => "Artist",
        "TrackArtists" => "Artists",
        "AlbumTitle" => "Album",
        "AlbumArtist" => "Album artist",
        "TrackNumber" => "Track",
        "TrackTotal" => "Tracks",
        "DiscNumber" => "Disc",
        "DiscTotal" => "Discs",
        "RecordingDate" => "Date",
        "OriginalReleaseDate" => "Original date",
        "ReleaseDate" => "Release date",
        "MusicBrainzRecordingId" => "MB recording",
        "MusicBrainzTrackId" => "MB track",
        "MusicBrainzArtistId" => "MB artist",
        "MusicBrainzReleaseArtistId" => "MB album artist",
        "MusicBrainzReleaseGroupId" => "MB release group",
        "MusicBrainzReleaseId" => "MB release",
        "ReplayGainTrackGain" => "RG track gain",
        "ReplayGainTrackPeak" => "RG track peak",
        "ReplayGainAlbumGain" => "RG album gain",
        "ReplayGainAlbumPeak" => "RG album peak",
        "FlagCompilation" => "Compilation",
        "TrackArtistSortOrder" => "Artist sort",
        "AlbumArtistSortOrder" => "Album artist sort",
        "EncoderSoftware" => "Encoder",
        "EncoderSettings" => "Encoder settings",
        other => other,
    }
}

// ---------------------------------------------------------------- queue

/// "Next from: …" — a readable name for a queue context id.
pub fn context_title(store: &Store, id: Option<&str>) -> String {
    let Some(id) = id else { return "Queue".into() };
    if let Some(seed) = crate::radio::Seed::parse(id) {
        return seed.title(store);
    }
    if id.starts_with("mix:") {
        return crate::mixes::context_title(id).unwrap_or_else(|| "Mix".into());
    }
    let (kind, rest) = id.split_once(':').unwrap_or((id, ""));
    let num = rest.parse::<i64>().ok();
    let found = match (kind, num) {
        ("album", Some(n)) => store.album_ix.get(&n).map(|&i| store.albums[i].title.clone()),
        ("artist", Some(n)) => store.artist_ix.get(&n).map(|&i| store.artists[i].name.clone()),
        ("genre", Some(n)) => store.genre_ix.get(&n).map(|&i| store.genres[i].name.clone()),
        ("playlist", Some(n)) => store.playlist_ix.get(&n).map(|&i| store.playlists[i].title.clone()),
        _ => None,
    };
    found.unwrap_or_else(|| match (kind, rest) {
        ("library", "liked") => "Liked tracks".into(),
        ("library", _) => "Your library".into(),
        ("search", q) if !q.is_empty() => format!("Search “{q}”"),
        ("similar", n) => n
            .parse::<i64>()
            .ok()
            .and_then(|n| store.track_ix.get(&n))
            .map(|&t| format!("Similar to {}", store.tracks[t].title))
            .unwrap_or_else(|| "Similar tracks".into()),
        ("search", _) => "Search".into(),
        ("home", "most-played") => "Most played".into(),
        ("insights", _) => "Your top songs".into(),
        ("recents", _) => "Recents".into(),
        _ => "Library".into(),
    })
}

const DRAG_PREFIX: &str = "vinile-queue:";

fn slot_text(s: Slot) -> String {
    match s {
        Slot::UpNext(i) => format!("{DRAG_PREFIX}u{i}"),
        Slot::Context(n) => format!("{DRAG_PREFIX}c{n}"),
    }
}

fn parse_slot(t: &str) -> Option<Slot> {
    let r = t.strip_prefix(DRAG_PREFIX)?;
    let n = r.get(1..)?.parse().ok()?;
    match r.get(..1)? {
        "u" => Some(Slot::UpNext(n)),
        "c" => Some(Slot::Context(n)),
        _ => None,
    }
}

/// The insertion point for a drop at `y` on a row at `slot` (above or below it).
fn drop_slot(slot: Slot, below: bool) -> Slot {
    match slot {
        Slot::UpNext(i) => Slot::UpNext(i + usize::from(below)),
        Slot::Context(n) => Slot::Context(n + usize::from(below)),
    }
}

/// Alt+↑ (`by` -1) or Alt+↓ (1) on the upcoming row at `slot`, with `n_up` rows in Next in
/// queue and `n_ctx` in Next from: where the row goes (`to`, counted before the move, as a drop
/// gives it) and where it is after. One place up or down, as the rows are shown: past the end
/// of Next in queue it becomes the first of Next from, and back. None at either end.
fn move_by_key(slot: Slot, by: i32, n_up: usize, n_ctx: usize) -> Option<(Slot, Slot)> {
    Some(match (slot, by) {
        (Slot::UpNext(i), -1) if i > 0 => (Slot::UpNext(i - 1), Slot::UpNext(i - 1)),
        (Slot::UpNext(i), 1) if i + 1 < n_up => (Slot::UpNext(i + 2), Slot::UpNext(i + 1)),
        (Slot::UpNext(_), 1) if n_ctx > 0 => (Slot::Context(0), Slot::Context(0)),
        (Slot::Context(0), -1) if n_up > 0 => (Slot::UpNext(n_up), Slot::UpNext(n_up)),
        (Slot::Context(n), -1) if n > 0 => (Slot::Context(n - 1), Slot::Context(n - 1)),
        (Slot::Context(n), 1) if n + 1 < n_ctx => (Slot::Context(n + 2), Slot::Context(n + 1)),
        _ => return None,
    })
}

/// Most context rows shown (the rest are counted in a note).
const MAX_CONTEXT_ROWS: usize = 250;
/// Most rows of what played since the context started.
const MAX_PLAYED_ROWS: usize = 200;

thread_local! {
    /// Where the queue and the history view were scrolled to (the panel is rebuilt on every
    /// queue change). The queue's is counted from its "Now playing" title, so a new track
    /// keeps the same view: what played moves up, out of sight above.
    static QUEUE_SCROLL: std::cell::Cell<(f64, f64)> = const { std::cell::Cell::new((0.0, 0.0)) };
    /// The queue panel on screen and its "Now playing" row.
    static QUEUE_NOW: RefCell<Option<(glib::WeakRef<gtk::ScrolledWindow>, glib::WeakRef<gtk::Grid>)>> = const { RefCell::new(None) };
    /// The row moved with Alt+↑ / Alt+↓: the rebuilt panel gives it the focus back.
    static QUEUE_FOCUS: std::cell::Cell<Option<(Slot, std::time::Instant)>> = const { std::cell::Cell::new(None) };
}

/// Bring the queue's "Now playing" row into view (if it is out of sight) and make it pulse.
pub fn show_now_playing() {
    let Some((s, r)) = QUEUE_NOW.with(|q| q.borrow().as_ref().and_then(|(s, r)| s.upgrade().zip(r.upgrade()))) else { return };
    if let Some(b) = r.compute_bounds(&s) {
        let (y, h) = (b.y() as f64, b.height() as f64);
        if y < 0.0 || y + h > s.height() as f64 {
            crate::widgets::smooth_scroll(&s, s.vadjustment().value() + y - 32.0);
        }
    }
    r.remove_css_class("flash");
    r.add_css_class("flash");
    let rw = r.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_millis(1300), move || {
        if let Some(r) = rw.upgrade() {
            r.remove_css_class("flash");
        }
    });
}

/// Make `w` a drop target for queue rows: dropping inserts at `at(below)`, with the usual
/// line above or below as feedback.
fn queue_drop_target(w: &gtk::Widget, send: impl Fn(Command) + Clone + 'static, at: impl Fn(bool) -> Slot + Clone + 'static, only_below: bool) {
    let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
    let ww = w.downgrade();
    let at2 = at.clone();
    drop.connect_drop(move |_, v, _, y| {
        let Some(from) = v.get::<String>().ok().and_then(|t| parse_slot(&t)) else { return false };
        let below = only_below || ww.upgrade().is_some_and(|w| y > w.height() as f64 / 2.0);
        send(Command::MoveUpcoming { from, to: at2(below) });
        true
    });
    let ww = w.downgrade();
    drop.connect_motion(move |_, _, y| {
        if let Some(w) = ww.upgrade() {
            let below = only_below || y > w.height() as f64 / 2.0;
            toggle_class(&w, "drop-above", !below);
            toggle_class(&w, "drop-below", below);
        }
        gdk::DragAction::MOVE
    });
    let ww = w.downgrade();
    drop.connect_leave(move |_| {
        if let Some(w) = ww.upgrade() {
            w.remove_css_class("drop-above");
            w.remove_css_class("drop-below");
        }
    });
    w.add_controller(drop);
}

pub fn queue_panel(app: &Rc<App>, player: &PlayerUi, history: bool, on_close: Rc<dyn Fn()>) -> gtk::Widget {
    let store = app.store();
    let (now, up_next, upcoming, more, past, context_id, earlier, then) = {
        let q = player.player.queue();
        let ix = |i: &QueueItem| store.track_ix.get(&i.track_id).copied();
        (
            q.current().and_then(ix),
            q.up_next().map(ix).collect::<Vec<_>>(),
            q.context_upcoming(MAX_CONTEXT_ROWS).into_iter().map(ix).collect::<Vec<_>>(),
            q.context_upcoming_len().saturating_sub(MAX_CONTEXT_ROWS),
            q.history().iter().rev().take(200).map(ix).collect::<Vec<_>>(),
            q.context_id.clone(),
            q.earlier().into_iter().map(ix).collect::<Vec<_>>(),
            q.then().map(|(c, items)| (c.to_string(), items.iter().map(ix).collect::<Vec<_>>())),
        )
    };
    let body = gtk::Box::new(gtk::Orientation::Vertical, 1);
    body.set_margin_start(8);
    body.set_margin_end(8);
    body.set_margin_bottom(56); // room for the floating button
    let send = {
        let a = Rc::downgrade(app);
        move |cmd: Command| {
            if let Some(app) = a.upgrade() {
                app.player().send(cmd);
            }
        }
    };
    // A section title, with an optional "Clear" on the right.
    let section = |t: &str, clear: Option<Command>| -> gtk::Box {
        let h = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        h.add_css_class("sn-qhead");
        let l = label(t, "sn-kv-head");
        l.set_margin_start(8);
        l.set_hexpand(true);
        l.set_ellipsize(pango::EllipsizeMode::End);
        h.append(&l);
        if let Some(cmd) = clear {
            let b = gtk::Button::with_label("Clear");
            b.add_css_class("sn-qclear");
            b.set_valign(gtk::Align::End);
            b.set_focus_on_click(false);
            let s = send.clone();
            let cmd = RefCell::new(Some(cmd));
            b.connect_clicked(move |_| {
                if let Some(c) = cmd.borrow_mut().take() {
                    s(c);
                }
            });
            h.append(&b);
        }
        h
    };
    let mut now_row: Option<gtk::Grid> = None;
    // The "Now playing" title: the queue's scroll position is kept from it.
    let mut anchor: Option<gtk::Box> = None;

    if history {
        body.append(&section("RECENTLY PLAYED", None));
        if past.iter().all(Option::is_none) {
            body.append(&hint("Nothing played yet in this session."));
        }
        for t in past.into_iter().flatten() {
            let r = qrow(app, &store, t, false, None);
            let (a, id, path) = (Rc::downgrade(app), store.tracks[t].id, store.tracks[t].path.clone());
            on_click(&r, move || {
                if let Some(app) = a.upgrade() {
                    let p = app.player();
                    p.send(Command::PlayNext(vec![QueueItem { track_id: id, path: path.clone() }]));
                    p.send(Command::Next);
                }
            });
            body.append(&r);
        }
    } else {
        // Shown while a row is dragged when "Next in queue" is empty, as its drop zone.
        let zone = gtk::Revealer::new();
        // What came before the current track since playback began from this context, above
        // (scroll up to see it). Double-click goes back to it: nothing moves, the rows after
        // it are upcoming again in the same order.
        if now.is_some() && !earlier.is_empty() {
            body.append(&section("PREVIOUS", None));
            let skip = earlier.len().saturating_sub(MAX_PLAYED_ROWS);
            if skip > 0 {
                body.append(&hint(&format!("…and {} earlier", crate::widgets::fmt_count(skip))));
            }
            let n = earlier.len();
            for (j, t) in earlier.iter().enumerate().skip(skip) {
                let Some(t) = *t else { continue };
                let r = qrow(app, &store, t, false, None);
                r.add_css_class("played");
                let s = send.clone();
                on_click(&r, move || s(Command::PlayPlayed(n - j)));
                body.append(&r);
            }
        }
        if let Some(t) = now {
            let h = section("NOW PLAYING", None);
            body.append(&h);
            anchor = Some(h);
            let r = qrow(app, &store, t, true, None);
            let s = send.clone();
            on_click(&r, move || s(Command::PlayCurrent));
            body.append(&r);
            now_row = Some(r);
        }
        // Every upcoming row: double-click plays, ⊖ removes, drag reorders (also across the
        // two sections). From the keyboard: Enter, Delete, Alt+↑ / Alt+↓.
        let (n_up, n_ctx) = (up_next.len(), upcoming.len() + more);
        let upcoming_row = |t: usize, slot: Slot, play: Command| -> gtk::Grid {
            let s = send.clone();
            let remove: Rc<dyn Fn()> = Rc::new(move || s(Command::RemoveUpcoming(slot)));
            let r = qrow(app, &store, t, false, Some(remove));
            crate::a11y::describe(&r, "Enter plays it, Delete removes it, Alt+Up and Alt+Down move it");
            let s = send.clone();
            crate::a11y::on_move_keys(&r, move |by| {
                let Some((to, after)) = move_by_key(slot, by, n_up, n_ctx) else { return };
                QUEUE_FOCUS.with(|f| f.set(Some((after, std::time::Instant::now()))));
                s(Command::MoveUpcoming { from: slot, to });
            });
            if QUEUE_FOCUS.with(|f| f.get()).is_some_and(|(at, when)| at == slot && when.elapsed().as_secs() < 2) {
                let rw = r.downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(r) = rw.upgrade() {
                        r.grab_focus();
                    }
                });
            }
            let s = send.clone();
            let play = RefCell::new(Some(play));
            on_click(&r, move || {
                if let Some(c) = play.borrow_mut().take() {
                    s(c);
                }
            });
            let src = gtk::DragSource::new();
            src.set_actions(gdk::DragAction::MOVE);
            src.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&slot_text(slot).to_value())));
            let z = zone.downgrade();
            src.connect_drag_begin(move |_, _| {
                if let Some(z) = z.upgrade() {
                    z.set_reveal_child(true);
                }
            });
            let z = zone.downgrade();
            src.connect_drag_end(move |_, _, _| {
                if let Some(z) = z.upgrade() {
                    z.set_reveal_child(false);
                }
            });
            r.add_controller(src);
            queue_drop_target(r.upcast_ref(), send.clone(), move |below| drop_slot(slot, below), false);
            r
        };

        if !up_next.is_empty() {
            let h = section("NEXT IN QUEUE", Some(Command::ClearUpNext));
            queue_drop_target(h.upcast_ref(), send.clone(), |_| Slot::UpNext(0), true);
            body.append(&h);
            for (i, t) in up_next.iter().enumerate() {
                let Some(t) = *t else { continue };
                body.append(&upcoming_row(t, Slot::UpNext(i), Command::PlayUpNext(i)));
            }
        } else if now.is_some() {
            let z = gtk::Box::new(gtk::Orientation::Vertical, 0);
            z.add_css_class("sn-qzone");
            let l = label("Drop here to play next", "sn-bar-artist");
            l.set_halign(gtk::Align::Center);
            z.append(&l);
            queue_drop_target(z.upcast_ref(), send.clone(), |_| Slot::UpNext(0), true);
            zone.set_child(Some(&z));
            zone.set_transition_type(gtk::RevealerTransitionType::SlideDown);
            zone.set_transition_duration(120);
            body.append(&zone);
        }
        if !upcoming.is_empty() {
            let title = format!("NEXT FROM: {}", context_title(&store, context_id.as_deref()).to_uppercase());
            let h = section(&title, Some(Command::ClearContextUpcoming));
            queue_drop_target(h.upcast_ref(), send.clone(), |_| Slot::Context(0), true);
            body.append(&h);
            for (n, t) in upcoming.iter().enumerate() {
                let Some(t) = *t else { continue };
                body.append(&upcoming_row(t, Slot::Context(n), Command::PlayUpcoming(n)));
            }
            if more > 0 {
                body.append(&hint(&format!("…and {} more", crate::widgets::fmt_count(more))));
            }
        }
        // Autoplay: the radio lined up to follow when the queue runs out.
        if let Some((ctx, items)) = &then
            && now.is_some()
        {
            let title = format!("AUTOPLAY: {}", context_title(&store, Some(ctx)).to_uppercase());
            body.append(&section(&title, None));
            for (n, t) in items.iter().enumerate() {
                let Some(t) = *t else { continue };
                let r = qrow(app, &store, t, false, None);
                let s = send.clone();
                on_click(&r, move || s(Command::PlayThen(n)));
                body.append(&r);
            }
        }
        if now.is_none() && up_next.is_empty() && upcoming.is_empty() {
            body.append(&hint("Nothing queued. Double-click a track to play it, or use “Add to queue” in a track's menu."));
        } else {
            let h = hint("Double-click to play · drag to reorder");
            h.add_css_class("sn-hint");
            body.append(&h);
        }
    }

    // Save first: the history button stays in the same place in both views (Save is hidden in
    // the history), so it switches back with a click in the same spot.
    let mut actions: Vec<gtk::Widget> = Vec::new();
    if !history {
        let save = icon_button("document-save-symbolic", "Save as playlist", &["small"]);
        // The list as shown: what came before, now, then everything to come.
        let mut tracks: Vec<usize> = Vec::new();
        for t in earlier.iter().flatten().copied().chain(now).chain(up_next.iter().flatten().copied()).chain(upcoming.iter().flatten().copied()) {
            if !tracks.contains(&t) {
                tracks.push(t);
            }
        }
        save.set_sensitive(!tracks.is_empty());
        let a = Rc::downgrade(app);
        save.connect_clicked(move |_| {
            if let Some(app) = a.upgrade() {
                crate::dialogs::new_playlist(&app, tracks.clone());
            }
        });
        actions.push(save.upcast());
    }
    let hist = icon_button("document-open-recent-symbolic", if history { "Show what plays next" } else { "Show recently played" }, &["small"]);
    toggle_class(&hist, "on", history);
    let a = Rc::downgrade(app);
    hist.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.player().toggle_queue_history();
        }
    });
    actions.push(hist.upcast());

    // The body scrolls inside an overlay that holds the "back to Now playing" button.
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&body));
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&scroller));
    let saved = QUEUE_SCROLL.with(|c| if history { c.get().1 } else { c.get().0 });
    // Where "Now playing" starts in the list (0 when there is none).
    let anchor_y = {
        let (aw, bw) = (anchor.as_ref().map(|a| a.downgrade()), body.downgrade());
        move || -> Option<f64> {
            match &aw {
                None => Some(0.0),
                Some(a) => a.upgrade().zip(bw.upgrade()).and_then(|(a, b)| a.compute_bounds(&b)).map(|r| r.y() as f64),
            }
        }
    };
    // Saved positions are taken only once this one is restored.
    let restored = Rc::new(std::cell::Cell::new(false));
    if history || anchor.is_none() {
        crate::widgets::restore_scroll(&scroller, saved);
        restored.set(true);
    } else {
        // Room at the end, so "Now playing" can reach the top even near the end of the queue.
        let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&spacer);
        let id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Default::default();
        let (id2, ay, sp, r) = (id.clone(), anchor_y.clone(), spacer.downgrade(), restored.clone());
        let handler = scroller.vadjustment().connect_changed(move |adj| {
            if adj.page_size() <= 0.0 {
                return;
            }
            let (Some(y), Some(sp)) = (ay(), sp.upgrade()) else { return };
            let target = (y + saved).max(0.0);
            let max = adj.upper() - adj.page_size();
            if target > max + 0.5 {
                sp.set_size_request(-1, sp.height_request().max(0) + (target - max).ceil() as i32);
                return;
            }
            if let Some(h) = id2.borrow_mut().take() {
                adj.disconnect(h);
            }
            // After the layout this signal comes from (set during it, the view would keep
            // showing the old offset).
            let (aw, r) = (adj.downgrade(), r.clone());
            glib::idle_add_local_once(move || {
                if let Some(a) = aw.upgrade() {
                    a.set_value(target);
                }
                r.set(true);
            });
        });
        *id.borrow_mut() = Some(handler);
        let (aw, r) = (scroller.vadjustment().downgrade(), restored.clone());
        glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
            if let (Some(a), Some(h)) = (aw.upgrade(), id.borrow_mut().take()) {
                a.disconnect(h);
                r.set(true);
            }
        });
    }
    QUEUE_NOW.with(|q| *q.borrow_mut() = now_row.as_ref().map(|r| (scroller.downgrade(), r.downgrade())));
    if let Some(row) = now_row {
        let (rev, button, img) = crate::widgets::float_button("go-up-symbolic", "Now playing", "Scroll to the playing track");
        rev.set_halign(gtk::Align::Center);
        overlay.add_overlay(&rev);
        let (sw, rw) = (scroller.downgrade(), row.downgrade());
        button.connect_clicked(move |_| {
            if let (Some(s), Some(r)) = (sw.upgrade(), rw.upgrade())
                && let Some(b) = r.compute_bounds(&s) {
                    // Bring the row (and its section title) to the top.
                    let to = s.vadjustment().value() + b.y() as f64 - 32.0;
                    crate::widgets::smooth_scroll(&s, to);
                }
        });
        let update = {
            let (sw, rw, revw) = (scroller.downgrade(), row.downgrade(), rev.downgrade());
            move || {
                let (Some(s), Some(r), Some(rev)) = (sw.upgrade(), rw.upgrade(), revw.upgrade()) else { return };
                let Some(b) = r.compute_bounds(&s) else { return };
                let (y, h, vh) = (b.y(), b.height(), s.height() as f32);
                let above = y + h < 0.0;
                let below = y > vh;
                img.set_icon_name(Some(if below { "go-down-symbolic" } else { "go-up-symbolic" }));
                crate::widgets::reveal(&rev, above || below);
            }
        };
        let u = update.clone();
        scroller.vadjustment().connect_value_changed(move |_| u());
        scroller.connect_map(move |_| update());
    }
    scroller.vadjustment().connect_value_changed(move |a| {
        if !restored.get() {
            return;
        }
        let v = if history { a.value() } else { a.value() - anchor_y().unwrap_or(0.0) };
        QUEUE_SCROLL.with(|c| {
            let (q, h) = c.get();
            c.set(if history { (q, v) } else { (v, h) });
        });
    });
    panel_frame(if history { "History" } else { "Queue" }, &actions, &overlay, on_close).upcast()
}

fn hint(text: &str) -> gtk::Label {
    let l = label(text, "sn-bar-artist");
    l.set_margin_start(8);
    l.set_margin_top(12);
    l.set_wrap(true);
    l
}

/// Double-click plays the row (as in the track lists); a single press can start a drag.
/// Enter on the focused row does the same.
fn on_click(w: &gtk::Grid, f: impl Fn() + 'static) {
    let f = Rc::new(f);
    let g = f.clone();
    crate::a11y::on_enter(w, move || g());
    let click = gtk::GestureClick::new();
    click.connect_pressed(move |g, n, x, y| {
        // A click on a button inside the row (remove) is not a row click.
        let target = g.widget().and_then(|w| w.pick(x, y, gtk::PickFlags::DEFAULT));
        if target.is_some_and(|t| t.ancestor(gtk::Button::static_type()).is_some()) {
            return;
        }
        if n == 2 {
            f();
        }
    });
    w.add_controller(click);
}

fn qrow(app: &Rc<App>, store: &Store, t: usize, now: bool, remove: Option<Rc<dyn Fn()>>) -> gtk::Grid {
    let tr = &store.tracks[t];
    // A grid, as a box never takes the focus: the row is one stop for Tab.
    let r = gtk::Grid::builder().column_spacing(10).accessible_role(gtk::AccessibleRole::Button).build();
    r.set_focusable(true);
    r.set_focus_on_click(false);
    r.add_css_class("sn-qrow");
    if now {
        r.add_css_class("now");
    }
    crate::a11y::name(&r, &format!("{}, {}, {}{}", tr.title, tr.artist, fmt_duration(tr.duration), if now { ", playing" } else { "" }));
    let mut col = 0;
    let mut add = |w: &gtk::Widget| {
        r.attach(w, col, 0, 1, 1);
        col += 1;
    };
    add(cover(tr.art.as_ref(), 36, "").upcast_ref());
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    text.append(&ellipsized(&tr.title, if now { "sn-row-title playing" } else { "sn-row-title" }));
    text.append(&ellipsized(&tr.artist, "sn-bar-artist"));
    add(text.upcast_ref());
    add(label(&fmt_duration(tr.duration), "sn-dur").upcast_ref());
    if let Some(f) = remove {
        let b = icon_button("vinile-list-remove-symbolic", "Remove from the queue", &["small", "sn-qremove"]);
        b.set_can_focus(false);
        let g = f.clone();
        b.connect_clicked(move |_| g());
        add(b.upcast_ref());
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, mods| {
            if matches!(key, gdk::Key::Delete | gdk::Key::KP_Delete) && mods.is_empty() {
                f();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        r.add_controller(keys);
    }
    let a = Rc::downgrade(app);
    crate::a11y::on_menu_key(&r, move |w| {
        if let Some(app) = a.upgrade() {
            let sec = crate::table::Section::from_tracks(&app, "queue", &[t], true);
            crate::menu::track_menu(&app, &[(sec, 0)], w, None);
        }
    });
    // Right-click: the usual track menu.
    let menu = gtk::GestureClick::new();
    menu.set_button(3);
    let a = Rc::downgrade(app);
    let rw = r.downgrade();
    menu.connect_pressed(move |_, _, x, y| {
        let (Some(app), Some(r)) = (a.upgrade(), rw.upgrade()) else { return };
        let sec = crate::table::Section::from_tracks(&app, "queue", &[t], true);
        crate::menu::track_menu(&app, &[(sec, 0)], r.upcast_ref(), Some((x, y)));
    });
    r.add_controller(menu);
    r
}

// ---------------------------------------------------------------- lyrics

/// The live part of a lyrics panel showing timed lines for the playing track.
pub struct LyricsView {
    track_id: i64,
    lines: Vec<crate::lyrics::Line>,
    labels: Vec<gtk::Label>,
    scroller: gtk::ScrolledWindow,
    /// The column of lines: positions are measured in it (not in the scrolled viewport, whose
    /// coordinates move with the scroll).
    column: gtk::Box,
    current: std::cell::Cell<Option<usize>>,
    /// The current line still has to be brought into place (the view wasn't laid out yet, or
    /// the auto-scroll was paused).
    pending: std::cell::Cell<bool>,
    /// Nothing scrolled yet: the first time goes straight to the line, without animation.
    fresh: std::cell::Cell<bool>,
    offset: std::cell::Cell<f64>,
    offset_label: gtk::Label,
    /// The user scrolled: no auto-scroll until then.
    hold_until: std::cell::Cell<Option<std::time::Instant>>,
    anim: RefCell<Option<adw::TimedAnimation>>,
}

impl LyricsView {
    pub fn track_id(&self) -> i64 {
        self.track_id
    }

    pub fn offset(&self) -> f64 {
        self.offset.get()
    }

    /// Follow playback (called about ten times a second).
    pub fn update(&self, position: f64) {
        let cur = crate::lyrics::current_line(&self.lines, position - self.offset.get());
        if cur != self.current.get() {
            let old = self.current.replace(cur);
            for (i, l) in self.labels.iter().enumerate() {
                toggle_class(l, "current", Some(i) == cur);
                toggle_class(l, "past", cur.is_some_and(|c| i < c));
            }
            if old.is_some() || cur.is_some() {
                self.pending.set(true);
            }
        }
        if !self.pending.get() || self.hold_until.get().is_some_and(|t| std::time::Instant::now() < t) {
            return;
        }
        let Some(target) = cur.and_then(|c| self.labels.get(c)) else {
            self.pending.set(false);
            return;
        };
        let adj = self.scroller.vadjustment();
        // Not laid out yet (the panel was just built): try again at the next tick.
        if adj.page_size() <= 0.0 || target.height() <= 0 {
            return;
        }
        let Some(p) = target.compute_point(&self.column, &gtk::graphene::Point::new(0.0, 0.0)) else { return };
        self.pending.set(false);
        let to = (p.y() as f64 - adj.page_size() * 0.38).clamp(0.0, (adj.upper() - adj.page_size()).max(0.0));
        if self.fresh.replace(false) {
            adj.set_value(to);
            return;
        }
        let anim_target = adw::CallbackAnimationTarget::new({
            let adj = adj.clone();
            move |v| adj.set_value(v)
        });
        let anim = adw::TimedAnimation::new(&self.scroller, adj.value(), to, 280, anim_target);
        anim.set_easing(adw::Easing::EaseOutCubic);
        anim.play();
        *self.anim.borrow_mut() = Some(anim);
    }

    fn nudge(&self, app: &App, by: f64) {
        let o = ((self.offset.get() + by) * 10.0).round() / 10.0;
        self.offset.set(o);
        self.offset_label.set_text(&offset_text(o));
        let _ = app.lib.set_lyrics_offset(self.track_id, (o * 1000.0).round() as i64);
        self.current.set(None);
    }
}

fn offset_text(o: f64) -> String {
    if o.abs() < 0.05 { "±0.0 s".into() } else { format!("{o:+.1} s") }
}

/// A panel whose body manages its own scrolling.
fn panel_frame(title: &str, actions: &[gtk::Widget], body: &impl IsA<gtk::Widget>, on_close: Rc<dyn Fn()>) -> gtk::Box {
    let p = gtk::Box::new(gtk::Orientation::Vertical, 0);
    p.add_css_class("sn-panel");
    p.set_size_request(340, -1);
    p.set_hexpand(false);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    head.add_css_class("sn-panel-head");
    let close = icon_button("window-close-symbolic", "Close panel", &["small", "sn-panel-close"]);
    close.connect_clicked(move |_| on_close());
    head.append(&close);
    let t = label(title, "");
    t.set_hexpand(true);
    head.append(&t);
    for a in actions {
        head.append(a);
    }
    head.set_margin_end(72);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&head));
    p.append(&handle);
    body.as_ref().set_vexpand(true);
    p.append(body);
    p
}

fn message(icon: &str, title: &str, body: &str) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
    b.set_valign(gtk::Align::Center);
    b.set_vexpand(true);
    b.set_margin_start(24);
    b.set_margin_end(24);
    let i = gtk::Image::from_icon_name(icon);
    i.set_pixel_size(32);
    i.add_css_class("sn-lyrics-icon");
    b.append(&i);
    let t = label(title, "sn-now-title");
    t.set_halign(gtk::Align::Center);
    b.append(&t);
    if !body.is_empty() {
        let l = label(body, "sn-bar-artist");
        l.set_halign(gtk::Align::Center);
        l.set_justify(gtk::Justification::Center);
        l.set_wrap(true);
        b.append(&l);
    }
    b
}

/// Lyrics for a track. Timed lines follow playback when the track is the one playing.
pub fn lyrics_panel(app: &Rc<App>, idx: Option<usize>, playing: bool, on_close: Rc<dyn Fn()>) -> (gtk::Widget, Option<Rc<LyricsView>>) {
    use crate::lyrics::{Body, as_plain};
    use crate::online::LyricsState;
    let Some(t) = idx else {
        let m = message("vinile-lyrics-symbolic", "No track", "Play something to see its lyrics here.");
        return (panel_frame("Lyrics", &[], &m, on_close).upcast(), None);
    };
    let store = app.store();
    let tr = &store.tracks[t];
    let track_id = tr.id;
    let mut actions: Vec<gtk::Widget> = Vec::new();
    let mut view: Option<Rc<LyricsView>> = None;
    let retry_button = |text: &str| {
        let b = gtk::Button::with_label(text);
        b.add_css_class("sn-secondary");
        b.set_halign(gtk::Align::Center);
        b.set_margin_top(8);
        let a = Rc::downgrade(app);
        b.connect_clicked(move |_| {
            if let Some(app) = a.upgrade() {
                app.lyrics(t, true);
                app.player().refresh_lyrics();
            }
        });
        b
    };
    let body: gtk::Widget = match app.lyrics(t, false) {
        LyricsState::Loading => {
            let b = message("vinile-lyrics-symbolic", "Looking for lyrics…", "");
            b.prepend(&adw::Spinner::new());
            b.first_child().unwrap().next_sibling().unwrap().set_visible(false);
            b.upcast()
        }
        LyricsState::Offline => {
            let b = message("network-offline-symbolic", "Couldn't reach LRCLIB", "Check the connection and try again.");
            b.append(&retry_button("Try again"));
            b.upcast()
        }
        LyricsState::Ready(None) => {
            let online = app.settings.borrow().online_lyrics;
            let hint = if online {
                "Neither the file nor LRCLIB has lyrics for this track."
            } else {
                "The file has none. Online lyrics (LRCLIB) are turned off in Settings → Online."
            };
            let b = message("vinile-lyrics-symbolic", "No lyrics", hint);
            if online {
                b.append(&retry_button("Search again"));
            }
            b.upcast()
        }
        LyricsState::Ready(Some(l)) => {
            let source = label(l.source.label(), "sn-lyrics-source");
            let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
            content.add_css_class("sn-lyrics");
            let scroller = gtk::ScrolledWindow::new();
            scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
            scroller.set_vexpand(true);
            match &l.body {
                Body::Synced(lines) if playing => {
                    let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
                    col.add_css_class("sn-lyric-lines");
                    let offset = app.lib.reader().ok().and_then(|c| vinile_library::Library::lyrics_offset(&c, track_id).ok()).unwrap_or(0) as f64 / 1000.0;
                    let mut labels = Vec::new();
                    for line in lines {
                        let lbl = label(if line.text.is_empty() { "♪" } else { &line.text }, "sn-lyric");
                        lbl.set_wrap(true);
                        lbl.set_wrap_mode(pango::WrapMode::WordChar);
                        lbl.set_xalign(0.0);
                        let click = gtk::GestureClick::new();
                        let (a, time) = (Rc::downgrade(app), line.time);
                        click.connect_released(move |_, _, _, _| {
                            if let Some(app) = a.upgrade() {
                                let o = app.player().lyrics_offset();
                                app.player().send(Command::Seek((time + o).max(0.0)));
                            }
                        });
                        lbl.add_controller(click);
                        lbl.set_cursor_from_name(Some("pointer"));
                        col.append(&lbl);
                        labels.push(lbl);
                    }
                    // Room to bring the last lines to the middle.
                    let pad = gtk::Box::new(gtk::Orientation::Vertical, 0);
                    pad.set_size_request(-1, 240);
                    col.append(&pad);
                    scroller.set_child(Some(&col));
                    let offset_label = label(&offset_text(offset), "sn-lyrics-offset");
                    offset_label.set_tooltip_text(Some("Timing of these lyrics"));
                    let v = Rc::new(LyricsView {
                        track_id,
                        lines: lines.clone(),
                        labels,
                        scroller: scroller.clone(),
                        column: col.clone(),
                        current: std::cell::Cell::new(None),
                        pending: std::cell::Cell::new(false),
                        fresh: std::cell::Cell::new(true),
                        offset: std::cell::Cell::new(offset),
                        offset_label: offset_label.clone(),
                        hold_until: std::cell::Cell::new(None),
                        anim: RefCell::new(None),
                    });
                    // Scrolling by hand pauses the auto-scroll for a few seconds.
                    let sc = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
                    let w = Rc::downgrade(&v);
                    sc.connect_scroll(move |_, _, _| {
                        if let Some(v) = w.upgrade() {
                            v.hold_until.set(Some(std::time::Instant::now() + std::time::Duration::from_secs(4)));
                        }
                        glib::Propagation::Proceed
                    });
                    scroller.add_controller(sc);
                    for (icon, tip, by) in [("list-remove-symbolic", "Lyrics earlier (−0.5 s)", -0.5), ("list-add-symbolic", "Lyrics later (+0.5 s)", 0.5)] {
                        let b = icon_button(icon, tip, &["small"]);
                        let (w, a) = (Rc::downgrade(&v), Rc::downgrade(app));
                        b.connect_clicked(move |_| {
                            if let (Some(v), Some(app)) = (w.upgrade(), a.upgrade()) {
                                v.nudge(&app, by);
                            }
                        });
                        actions.push(b.upcast());
                        if by < 0.0 {
                            actions.push(offset_label.clone().upcast());
                        }
                    }
                    view = Some(v);
                }
                Body::Synced(lines) => scroller.set_child(Some(&plain_lyrics(&as_plain(lines)))),
                Body::Plain(text) => scroller.set_child(Some(&plain_lyrics(text))),
                Body::Instrumental => {
                    scroller.set_child(Some(&message("vinile-lyrics-symbolic", "Instrumental", "LRCLIB lists this track as instrumental.")))
                }
            }
            content.append(&scroller);
            source.set_halign(gtk::Align::Start);
            content.append(&source);
            content.upcast()
        }
    };
    let frame = panel_frame("Lyrics", &actions, &body, on_close);
    frame.add_css_class("sn-lyrics-panel");
    // Blurred cover behind the lyrics.
    let overlay = gtk::Overlay::new();
    match tr.art.as_ref() {
        Some(a) => {
            overlay.set_child(Some(&crate::backdrop::Backdrop::new(&a.blurred(), 0.5)));
            overlay.add_css_class(&app.palettes.class_for(&a.palette));
        }
        None => overlay.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0))),
    }
    let shade = gtk::Box::new(gtk::Orientation::Vertical, 0);
    shade.add_css_class("sn-lyrics-shade");
    overlay.add_overlay(&shade);
    overlay.add_overlay(&frame);
    overlay.set_measure_overlay(&frame, true);
    overlay.add_css_class("sn-lyrics-wrap");
    (overlay.upcast(), view)
}

fn plain_lyrics(text: &str) -> gtk::Widget {
    let l = label(text, "sn-lyric-plain");
    l.set_wrap(true);
    l.set_wrap_mode(pango::WrapMode::WordChar);
    l.set_selectable(true);
    l.set_xalign(0.0);
    l.set_valign(gtk::Align::Start);
    l.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vinile_playback::queue::Queue;

    fn item(id: i64) -> QueueItem {
        QueueItem { track_id: id, path: format!("/m/{id}.flac").into() }
    }

    /// Next in queue, then Next from, as the panel lists them (track ids).
    fn shown(q: &Queue) -> (Vec<i64>, Vec<i64>) {
        (q.up_next().map(|i| i.track_id).collect(), q.context_upcoming(100).iter().map(|i| i.track_id).collect())
    }

    fn slot_of(q: &Queue, id: i64) -> Option<Slot> {
        let (up, ctx) = shown(q);
        up.iter().position(|&x| x == id).map(Slot::UpNext).or_else(|| ctx.iter().position(|&x| x == id).map(Slot::Context))
    }

    /// Alt+↑ / Alt+↓ on every row of a queue, both ways: the row moves one place as shown
    /// (across the two sections too), lands where the panel then puts the focus, and nothing
    /// else changes order.
    #[test]
    fn keyboard_moves_go_one_place_and_keep_the_focus_on_the_row() {
        let make = || {
            let mut q = Queue::new();
            q.set_context(Some("album:1".into()), (1..=4).map(item).collect(), 0, false);
            q.add_to_queue(vec![item(10), item(11)]);
            q
        };
        let flat = |q: &Queue| {
            let (a, b) = shown(q);
            a.into_iter().chain(b).collect::<Vec<_>>()
        };
        let before = flat(&make());
        assert_eq!(before, vec![10, 11, 2, 3, 4]);
        for (k, &id) in before.iter().enumerate() {
            for by in [-1, 1] {
                let mut q = make();
                let (n_up, n_ctx) = (q.up_next().count(), q.context_upcoming_len());
                let slot = slot_of(&q, id).unwrap();
                let Some((to, after)) = move_by_key(slot, by, n_up, n_ctx) else {
                    // Only at the very top (just after what plays) and the very bottom.
                    assert!((k == 0 && by < 0) || (k + 1 == before.len() && by > 0), "{id} {by}");
                    continue;
                };
                q.move_upcoming(slot, to);
                assert_eq!(slot_of(&q, id), Some(after), "{id} {by}: {:?}", shown(&q));
                let mut want = before.clone();
                let j = if by < 0 { k - 1 } else { k + 1 };
                if j == k + 1 || j + 1 == k {
                    // Crossing between the sections keeps the row where it is in the list.
                    let cross = matches!((slot, after), (Slot::UpNext(_), Slot::Context(_)) | (Slot::Context(_), Slot::UpNext(_)));
                    if !cross {
                        want.swap(k, j);
                    }
                }
                assert_eq!(flat(&q), want, "{id} {by}");
            }
        }
    }
}
