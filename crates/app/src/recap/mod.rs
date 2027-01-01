//! Cards to share (Insights → Listening → "Save a card…"): what you listened to as a picture,
//! upright for a phone or square. Three kinds: a summary, the top artists, the top songs. Drawn
//! here in Vinile's own look (`draw`, `vinyl`); nothing is sent anywhere.

mod draw;
mod vinyl;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

pub use draw::{Kind, Shape};
use draw::{Colour, Content, Entry, Scene, Source};
use vinile_library::listening::{Listening, Range};

use crate::app::App;
use crate::pages::listening::{dates, now_ms, range_name};
use crate::widgets::label;

/// What is chosen in the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub kind: Kind,
    pub shape: Shape,
    /// The app's accent colour instead of number 1's.
    pub app_colour: bool,
}

thread_local! {
    /// As chosen last time.
    static CHOICE: Cell<Choice> = const { Cell::new(Choice { kind: Kind::Summary, shape: Shape::Tall, app_colour: false }) };
    /// The folder a card was saved in last time.
    static FOLDER: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// What the cards of this listening say, and where their pictures are.
fn content(app: &Rc<App>, l: &Listening) -> Content {
    let s = app.store();
    let of_track = |t: usize| Source { track: Some(s.tracks[t].path.clone()), file: s.tracks[t].art.as_ref().and_then(|a| a.large_path()).map(Path::to_path_buf) };
    let artists = l.top_artists.iter().take(5).map(|a| {
        // Their picture; else the cover of their album played most.
        let photo = app.artist_photo(a.id).and_then(|p| p.large_path().map(Path::to_path_buf));
        let picture = match photo {
            Some(file) => Source { track: None, file: Some(file) },
            None => a.cover.and_then(|t| s.track_ix.get(&t)).map(|&t| of_track(t)).unwrap_or_default(),
        };
        Entry { name: a.name.clone(), artist: String::new(), plays: a.plays, picture }
    });
    let songs = l.top_songs.iter().take(5).map(|t| {
        let picture = match s.track_ix.get(&t.track) {
            Some(&i) => of_track(i),
            // Its file is gone; its cover may still be in the cache.
            None => Source { track: None, file: t.art.as_ref().map(|h| app.lib.art().path(h, "640")) },
        };
        Entry { name: t.title.clone(), artist: t.artist.clone(), plays: t.plays, picture }
    });
    Content {
        title: match l.range {
            Range::Days30 => "My last 30 days".into(),
            Range::Months12 => "My last 12 months".into(),
            Range::All => "My listening".into(),
            Range::Year(y) => format!("My {y}"),
        },
        dates: dates(l, now_ms()),
        artists: artists.collect(),
        songs: songs.collect(),
        minutes: l.ms / 60_000,
        plays: l.plays,
        different_songs: l.songs,
        different_artists: l.artists,
        genre: l.genre.as_ref().map(|g| g.0.clone()),
    }
}

/// A finished card, and what the checks look at.
pub struct Card {
    pub texture: gdk::Texture,
    /// The least readable text and its contrast, when asked for.
    pub contrast: Option<(f32, String)>,
    /// Every text lies inside the card, and none over another.
    pub texts_in_place: bool,
}

/// Make a card: its pictures on a thread, the rest here. `done` gets it on the main loop.
pub fn make(app: &Rc<App>, l: &Listening, c: Choice, check: bool, done: impl FnOnce(anyhow::Result<Card>) + 'static) {
    let given = app.accent().unwrap_or(crate::theme::PRESETS[0].1);
    let colour = if c.app_colour { Colour::Given(given) } else { Colour::Picture { fallback: given } };
    let Some(fonts) = app.window.pango_context().font_map() else { return done(Err(anyhow::anyhow!("no fonts"))) };
    let (scene, job) = Scene::new(&fonts, &content(app, l), c.kind, c.shape, colour);
    let w = app.window.downgrade();
    let asked = std::time::Instant::now();
    crate::background::run(move || Ok(job.paint()), move |r| {
        done(r.and_then(|p| {
            let window = w.upgrade().ok_or_else(|| anyhow::anyhow!("the window is closed"))?;
            let renderer = window.renderer().ok_or_else(|| anyhow::anyhow!("nothing to draw with"))?;
            let icon = gtk::IconTheme::for_display(&gtk::prelude::WidgetExt::display(&window)).lookup_icon(crate::APP_ID, &[], 128, 2, gtk::TextDirection::None, gtk::IconLookupFlags::empty());
            let texture = scene.draw(&p, icon.upcast_ref(), &renderer).ok_or_else(|| anyhow::anyhow!("the card came out empty"))?;
            tracing::debug!("card {:?} {:?} made in {} ms", c.kind, c.shape, asked.elapsed().as_millis());
            Ok(Card { texture, contrast: check.then(|| scene.least_contrast(&p)), texts_in_place: scene.texts_in_place() })
        }))
    });
}

// ------------------------------------------------------------------------------- saving

/// "Vinile top songs, last 12 months (square).png"
fn file_name(c: Choice, r: Range) -> String {
    let kind = match c.kind {
        Kind::Summary => "summary",
        Kind::Artists => "top artists",
        Kind::Songs => "top songs",
    };
    let square = if c.shape == Shape::Square { " (square)" } else { "" };
    format!("Vinile {kind}, {}{square}.png", range_name(r).to_lowercase())
}

/// Where a file or folder really is, when it was chosen through the desktop's portal (Flatpak)
/// and shows here under a path of the portal's.
fn host_path(p: &Path) -> Option<PathBuf> {
    const ATTRIBUTE: &str = "xattr::document-portal.host-path";
    let info = gio::File::for_path(p).query_info(ATTRIBUTE, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok()?;
    // (Some versions end it with a zero byte, which GIO writes out.)
    info.attribute_as_string(ATTRIBUTE).map(|p| PathBuf::from(p.trim_end_matches("\\x00")))
}

/// Whether a file would land in the music folder, where Vinile writes nothing but playlists.
/// Asked of the file's folder: the file itself may not exist yet.
fn in_music_folder(root: &Path, file: &Path) -> bool {
    let places = |p: &Path| [Some(p.to_path_buf()), host_path(p)].into_iter().flatten().map(|p| p.canonicalize().unwrap_or(p)).collect::<Vec<_>>();
    let (roots, folders) = (places(root), file.parent().map(places).unwrap_or_default());
    folders.iter().any(|f| roots.iter().any(|r| f.starts_with(r)))
}

/// The chosen file, ending in ".png" where that can be added: not over another file, which the
/// dialog didn't ask about, and not through the portal, which only gives the name chosen.
fn with_png(path: PathBuf) -> PathBuf {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        return path;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".png");
    let longer = path.with_file_name(name);
    if longer.exists() || path.parent().is_some_and(|d| host_path(d).is_some()) { path } else { longer }
}

/// Write a card as a PNG (on a thread; the file is there whole or not at all).
pub fn save_to(app: &Rc<App>, card: &gdk::Texture, path: PathBuf, done: impl FnOnce(anyhow::Result<()>) + 'static) {
    if in_music_folder(app.lib.root(), &path) {
        return done(Err(anyhow::anyhow!("Vinile keeps pictures out of your music folder. Pick another folder.")));
    }
    let t = card.clone();
    crate::background::run(
        move || {
            gio::File::for_path(&path).replace_contents(&t.save_to_png_bytes(), None, false, gio::FileCreateFlags::NONE, gio::Cancellable::NONE)?;
            Ok(())
        },
        done,
    );
}

// ------------------------------------------------------------------------------- the dialog

struct View {
    app: std::rc::Weak<App>,
    listening: Listening,
    choice: Cell<Choice>,
    /// Counts the cards asked for: only the last one shows.
    turn: Cell<u64>,
    card: RefCell<Option<gdk::Texture>>,
    picture: gtk::Picture,
    spinner: adw::Spinner,
    buttons: [gtk::Button; 2],
    toasts: adw::ToastOverlay,
}

impl View {
    fn say(&self, text: &str) {
        let t = adw::Toast::new(text);
        t.set_use_markup(false);
        self.toasts.add_toast(t);
    }

    /// Make the chosen card; the one shown stays until it is ready.
    fn show(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else { return };
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        let choice = self.choice.get();
        CHOICE.with(|c| c.set(choice));
        self.buttons.iter().for_each(|b| b.set_sensitive(false));
        self.spinner.set_visible(true);
        let w = Rc::downgrade(self);
        make(&app, &self.listening, choice, false, move |r| {
            let Some(v) = w.upgrade().filter(|v| v.turn.get() == turn) else { return };
            v.spinner.set_visible(false);
            match r {
                Ok(c) => {
                    v.picture.set_paintable(Some(&c.texture));
                    *v.card.borrow_mut() = Some(c.texture);
                    v.buttons.iter().for_each(|b| b.set_sensitive(true));
                }
                Err(e) => v.say(&format!("Could not make the card: {e:#}")),
            }
        });
    }

    fn save(self: &Rc<Self>) {
        let (Some(app), Some(card)) = (self.app.upgrade(), self.card.borrow().clone()) else { return };
        let d = gtk::FileDialog::builder().title("Save the card").modal(true).initial_name(file_name(self.choice.get(), self.listening.range)).build();
        let folder = FOLDER.with(|f| f.borrow().clone()).or_else(|| glib::user_special_dir(glib::UserDirectory::Pictures)).unwrap_or_else(glib::home_dir);
        d.set_initial_folder(Some(&gio::File::for_path(folder)));
        let w = Rc::downgrade(self);
        d.save(Some(&app.window), gio::Cancellable::NONE, move |res| {
            let (Some(v), Ok(file)) = (w.upgrade(), res) else { return };
            let (Some(app), Some(path)) = (v.app.upgrade(), file.path().map(with_png)) else { return };
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let folder = path.parent().map(|d| host_path(d).unwrap_or_else(|| d.to_path_buf()));
            let w = Rc::downgrade(&v);
            save_to(&app, &card, path, move |r| {
                let Some(v) = w.upgrade() else { return };
                match r {
                    Ok(()) => {
                        FOLDER.with(|f| *f.borrow_mut() = folder);
                        v.say(&format!("Saved “{name}”"));
                    }
                    Err(e) => v.say(&format!("Not saved: {e:#}")),
                }
            });
        });
    }

    fn copy(&self) {
        let (Some(app), Some(card)) = (self.app.upgrade(), self.card.borrow().clone()) else { return };
        app.window.clipboard().set_texture(&card);
        self.say("Copied: paste it where you want it");
    }
}

/// A row of buttons of which one is on.
fn chips<T: Copy + PartialEq + 'static>(items: &[(&str, T)], current: T, chosen: impl Fn(T) + 'static) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let chosen = Rc::new(chosen);
    let mut first: Option<gtk::ToggleButton> = None;
    for &(name, value) in items {
        let b = gtk::ToggleButton::with_label(name);
        b.add_css_class("sn-chip-btn");
        match &first {
            Some(f) => b.set_group(Some(f)),
            None => first = Some(b.clone()),
        }
        b.set_active(value == current);
        let f = chosen.clone();
        b.connect_toggled(move |b| {
            if b.is_active() {
                f(value);
            }
        });
        row.append(&b);
    }
    row
}

/// The dialog: a preview of the card, what goes on it, and where it goes.
pub fn open(app: &Rc<App>, l: &Listening) {
    let d = adw::Dialog::new();
    d.set_title("Save a card");
    d.set_content_width(560);
    d.set_content_height(780);
    let view = adw::ToolbarView::new();
    let bar = adw::HeaderBar::new();
    let title = adw::WindowTitle::new("Save a card", &range_name(l.range));
    bar.set_title_widget(Some(&title));
    view.add_top_bar(&bar);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 14);
    b.add_css_class("sn-recap");

    let picture = gtk::Picture::new();
    picture.add_css_class("sn-recap-card");
    picture.set_alternative_text(Some("Preview of the card"));
    picture.set_content_fit(gtk::ContentFit::Contain);
    picture.set_can_shrink(true);
    picture.set_size_request(-1, 220);
    picture.set_vexpand(true);
    let spinner = adw::Spinner::new();
    spinner.set_size_request(32, 32);
    spinner.set_halign(gtk::Align::Center);
    spinner.set_valign(gtk::Align::Center);
    let preview = gtk::Overlay::new();
    preview.set_child(Some(&picture));
    preview.add_overlay(&spinner);

    let button = |text: &str, class: &str| {
        let b = gtk::Button::with_label(text);
        b.add_css_class(class);
        b.add_css_class("sn-recap-btn");
        b
    };
    let (copy, save) = (button("Copy", "sn-secondary"), button("Save image…", "sn-primary"));
    let v = Rc::new(View {
        app: Rc::downgrade(app),
        listening: l.clone(),
        choice: Cell::new(CHOICE.with(Cell::get)),
        turn: Cell::new(0),
        card: RefCell::new(None),
        picture,
        spinner,
        buttons: [copy.clone(), save.clone()],
        toasts: adw::ToastOverlay::new(),
    });
    let now = v.choice.get();
    // (The dialog keeps the view: see `connect_closed`.)
    let change = |f: fn(&mut Choice, usize)| {
        let w = Rc::downgrade(&v);
        move |i: usize| {
            let Some(v) = w.upgrade() else { return };
            let mut c = v.choice.get();
            f(&mut c, i);
            if c != v.choice.replace(c) {
                v.show();
            }
        }
    };
    const KINDS: [Kind; 3] = [Kind::Summary, Kind::Artists, Kind::Songs];
    const SHAPES: [Shape; 2] = [Shape::Tall, Shape::Square];
    let at = |found: Option<usize>| found.unwrap_or(0);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let kinds = chips(&[("Summary", 0), ("Artists", 1), ("Songs", 2)], at(KINDS.iter().position(|k| *k == now.kind)), change(|c, i| c.kind = KINDS[i]));
    kinds.set_hexpand(true);
    head.append(&kinds);
    head.append(&chips(&[("Vertical", 0), ("Square", 1)], at(SHAPES.iter().position(|s| *s == now.shape)), change(|c, i| c.shape = SHAPES[i])));
    b.append(&head);
    b.append(&preview);

    let foot = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let colour = gtk::Switch::new();
    colour.set_valign(gtk::Align::Center);
    colour.set_active(now.app_colour);
    colour.set_tooltip_text(Some("Off: the colour comes from the picture of your number 1"));
    let name = label("Use the app's accent colour", "sn-recap-colour");
    name.set_wrap(true);
    name.set_hexpand(true);
    name.set_mnemonic_widget(Some(&colour));
    colour.update_relation(&[gtk::accessible::Relation::LabelledBy(&[name.upcast_ref()])]);
    let set = change(|c, on| c.app_colour = on == 1);
    colour.connect_active_notify(move |s| set(s.is_active() as usize));
    foot.append(&colour);
    foot.append(&name);
    foot.append(&copy);
    foot.append(&save);
    b.append(&foot);

    let w = Rc::downgrade(&v);
    save.connect_clicked(move |_| {
        if let Some(v) = w.upgrade() {
            v.save();
        }
    });
    let w = Rc::downgrade(&v);
    copy.connect_clicked(move |_| {
        if let Some(v) = w.upgrade() {
            v.copy();
        }
    });
    v.toasts.set_child(Some(&b));
    view.set_content(Some(&v.toasts));
    d.set_child(Some(&view));
    d.set_default_widget(Some(&save));
    v.show();
    // The dialog's own handler keeps the view until it closes.
    let held = RefCell::new(Some(v));
    d.connect_closed(move |_| {
        held.borrow_mut().take();
    });
    d.present(Some(&app.window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_are_named_for_what_they_show() {
        let c = Choice { kind: Kind::Songs, shape: Shape::Square, app_colour: false };
        assert_eq!(file_name(c, Range::Months12), "Vinile top songs, last 12 months (square).png");
        assert_eq!(file_name(Choice { kind: Kind::Summary, shape: Shape::Tall, ..c }, Range::Year(2026)), "Vinile summary, 2026.png");
    }

    #[test]
    fn the_music_folder_is_refused() {
        let tmp = std::env::temp_dir().join(format!("vinile-recap-{}", std::process::id()));
        let (music, other) = (tmp.join("Music"), tmp.join("Music pictures"));
        std::fs::create_dir_all(music.join("Albums")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::os::unix::fs::symlink(&music, tmp.join("link")).unwrap();
        assert!(in_music_folder(&music, &music.join("card.png")));
        assert!(in_music_folder(&music, &music.join("Albums/card.png")));
        assert!(in_music_folder(&music, &tmp.join("link/Albums/card.png")), "through a link");
        assert!(in_music_folder(&tmp.join("link"), &music.join("card.png")), "the folder itself is a link");
        assert!(!in_music_folder(&music, &other.join("card.png")), "a name that only begins the same");
        assert!(!in_music_folder(&music, &tmp.join("card.png")));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// Chosen through the portal, a file shows under a path of its own, and its folder says
    /// where it really is.
    #[test]
    fn a_folder_chosen_through_the_portal_is_known() {
        let tmp = std::env::temp_dir().join(format!("vinile-portal-{}", std::process::id()));
        let (music, other, doc) = (tmp.join("Music"), tmp.join("Pictures"), tmp.join("doc/1a2b"));
        for d in [&music, &other, &doc] {
            std::fs::create_dir_all(d).unwrap();
        }
        let leads_to = |p: &Path| {
            let f = gio::File::for_path(&doc);
            f.set_attribute_string("xattr::document-portal.host-path", &p.to_string_lossy(), gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).is_ok()
        };
        // (Not every file system keeps such attributes.)
        if leads_to(&music) {
            assert!(in_music_folder(&music, &doc.join("new card.png")), "a file that isn't there yet");
            assert!(in_music_folder(&doc, &music.join("card.png")), "the music folder itself came through the portal");
            assert_eq!(with_png(doc.join("card")), doc.join("card"), "only the name chosen can be written");
            assert!(leads_to(&other));
            assert!(!in_music_folder(&music, &doc.join("new card.png")));
        }
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn png_is_added_to_a_name_without_it_but_never_over_a_file() {
        let tmp = std::env::temp_dir().join(format!("vinile-png-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        assert_eq!(with_png(tmp.join("card.PNG")), tmp.join("card.PNG"));
        assert_eq!(with_png(tmp.join("No. 1")), tmp.join("No. 1.png"));
        std::fs::write(tmp.join("card.png"), "another picture").unwrap();
        assert_eq!(with_png(tmp.join("card")), tmp.join("card"));
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
