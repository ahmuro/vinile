//! The application hub: window shell, navigation, the library snapshot, and every action the
//! pages, menus and panels call (play, like, playlist edits…).

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use adw::prelude::*;
use crossbeam_channel::Receiver;
use gtk::{gio, glib};

use vinile_library::edit::EntryRef;
use vinile_library::{Library, LibraryEvent};
use vinile_playback::engine::Command;
use vinile_playback::output::OutputDevice;
use vinile_playback::queue::QueueItem;

use crate::art::Palettes;
use crate::bar::Bar;
use crate::list::PageList;
use crate::nav::{History, Route};
use crate::player::PlayerUi;
use crate::settings::{ReplayGain, Settings};
use crate::store::{Rg, Store};

/// A Play button that turns into Pause while what it plays is playing.
struct PlayButton {
    button: glib::WeakRef<gtk::Button>,
    icon: Option<glib::WeakRef<gtk::Image>>,
    label: Option<(glib::WeakRef<gtk::Label>, &'static str)>,
    /// What it plays is what the player has loaded (playing or paused).
    loaded: Rc<dyn Fn(&App) -> bool>,
}

/// A built page.
pub struct Page {
    #[allow(dead_code)] // kept for debugging and the M6 page cache
    pub route: Route,
    pub root: gtk::Widget,
    pub list: Option<Rc<PageList>>,
    /// The page's filter field (Ctrl+F).
    pub filter: Option<gtk::SearchEntry>,
    /// What gets focus when the page opens (the search field).
    pub focus: Option<gtk::Widget>,
}

impl Page {
    pub fn of_list(route: Route, list: Rc<PageList>, filter: Option<gtk::SearchEntry>) -> Page {
        Page { route, root: list.root.clone().upcast(), list: Some(list), filter, focus: None }
    }
}

/// ReplayGain values per track id, and the mode, shared with the player thread.
#[derive(Default)]
pub struct GainTable {
    pub mode: RwLock<ReplayGain>,
    pub values: RwLock<std::collections::HashMap<i64, Rg>>,
}

impl GainTable {
    /// Linear gain for a track (peak-limited so it never clips), `None` = untouched.
    pub fn gain(&self, id: i64) -> Option<f32> {
        let mode = *self.mode.read().unwrap();
        if mode == ReplayGain::Off {
            return None;
        }
        let v = self.values.read().unwrap();
        let rg = v.get(&id)?;
        let (gain, peak) = match mode {
            ReplayGain::Album => (rg.album_gain.or(rg.track_gain), rg.album_peak.or(rg.track_peak)),
            _ => (rg.track_gain.or(rg.album_gain), rg.track_peak.or(rg.album_peak)),
        };
        let mut g = 10f32.powf(gain? / 20.0);
        if let Some(p) = peak.filter(|p| *p > 0.0) {
            g = g.min(1.0 / p);
        }
        Some(g)
    }
}

pub type AnalysisWatcher = Box<dyn Fn(&crate::analysis::AnalysisState)>;

/// Tracks a scan or folder changes brought, not yet announced.
#[derive(Default)]
struct ScanNews {
    added: Vec<i64>,
    removed: usize,
    updated: usize,
}

fn read_moods(lib: &Library) -> std::collections::HashSet<(i64, vinile_analysis::Mood)> {
    let marks = lib.reader().ok().and_then(|c| Library::mood_exclusions(&c).ok()).unwrap_or_default();
    marks.into_iter().filter_map(|(t, m)| Some((t, vinile_analysis::Mood::from_id(&m)?))).collect()
}

/// "Now Playing" is sent after this much playing (checked every step).
const NOW_PLAYING_AFTER: Duration = Duration::from_secs(5);
const NOW_PLAYING_STEP: Duration = Duration::from_millis(250);

type Undo = Rc<RefCell<Option<Box<dyn FnOnce(&Rc<App>)>>>>;
/// Entries taken out of a playlist, with where each was.
pub(crate) type Removed = Vec<(usize, vinile_library::PlaylistEntry)>;

pub struct App {
    pub gtk_app: adw::Application,
    pub window: adw::ApplicationWindow,
    pub lib: Arc<Library>,
    pub settings: RefCell<Settings>,
    pub settings_path: PathBuf,
    store: RefCell<Rc<Store>>,
    /// Counts library snapshots; the sidebar is rebuilt when it was made from an older one.
    store_gen: Cell<u64>,
    sidebar_gen: Cell<u64>,
    pub palettes: Palettes,
    pub toasts: adw::ToastOverlay,
    /// The Undo of the last note that offered one (checks run it as if it was clicked), and
    /// that note: a newer Undo takes its place at once rather than waiting behind it.
    last_undo: RefCell<Option<Undo>>,
    undo_toast: RefCell<Option<adw::Toast>>,
    /// Which track change the pending "Now Playing" belongs to, and the last track it went
    /// out for (or would have, with no service connected: checks read it).
    now_playing_turn: Cell<u64>,
    pub now_playing_sent: Cell<Option<i64>>,
    /// Entries the Liked playlist lost to the last unlike: (track ids, playlist, entries), so
    /// undoing it puts them back where they were.
    pub(crate) unliked_entries: RefCell<Option<(Vec<i64>, i64, Removed)>>,
    sidebar_slot: gtk::Box,
    /// Pages are overlays of this (its child is an empty filler); a page rebuilt in place sits
    /// on top of the old one until it is ready.
    content: gtk::Overlay,
    pub panel_slot: gtk::Box,
    pub bar: Bar,
    /// The app ("app"), with the first-run setup in front of it while that runs.
    pub stage: gtk::Stack,
    pub player: OnceCell<Rc<PlayerUi>>,
    history: RefCell<History>,
    page: RefCell<Option<Page>>,
    lib_events: Receiver<LibraryEvent>,
    watcher: RefCell<Option<vinile_library::watch::Watcher>>,
    pub gain: Arc<GainTable>,
    pub scanning: Cell<bool>,
    /// Why the last scan could not be done (until the next one starts).
    pub scan_error: RefCell<Option<String>>,
    pub devices: RefCell<Vec<OutputDevice>>,
    /// Shown in Settings → Library.
    pub last_scan: RefCell<Option<vinile_library::Report>>,
    /// What scans and folder changes brought since the last note about it, gathered for a
    /// moment (copying an album in comes as several changes) before one note says so.
    scan_news: RefCell<Option<ScanNews>>,
    play_buttons: RefCell<Vec<PlayButton>>,
    pub online: crate::online::Online,
    /// What the sidebar last showed as playing (context, playing): rebuilt when it changes.
    sidebar_playing: RefCell<(Option<String>, bool)>,
    pub analysis: crate::analysis::Analysis,
    /// The window closed with music playing, sleep, notifications, shortcuts in any app.
    pub desktop: crate::desktop::Desktop,
    pub analysis_state: RefCell<crate::analysis::AnalysisState>,
    /// What analysis knows (similarity, moods, styles); `None` until the first snapshot.
    pub sound: RefCell<Option<Arc<crate::analysis::Sound>>>,
    /// "Not this mood" marks: (track id, mood).
    pub mood_exclusions: RefCell<std::collections::HashSet<(i64, vinile_analysis::Mood)>>,
    pub radio: RefCell<Option<crate::radio::Session>>,
    /// Called with each analysis status (the Settings page while it is open).
    pub analysis_watchers: RefCell<Vec<AnalysisWatcher>>,
    /// The generated playlists as last made (see [`App::mixes`]).
    pub mix_set: RefCell<Option<Rc<crate::mixes::MixSet>>>,
    /// Bumped to have the mixes made again (an import, a track taken out of a mix).
    pub mix_generation: Cell<u64>,
    /// Home → Continue playing, as last shown (cards refer to it by index).
    pub continue_items: RefCell<Vec<crate::resume::ContinueItem>>,
    /// The paired phone.
    pub phone: crate::phone::PhoneSync,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    /// `window`: the one the first-run setup opened (it carries on in it), else a new one.
    pub fn new(
        gtk_app: &adw::Application,
        lib: Arc<Library>,
        lib_events: Receiver<LibraryEvent>,
        settings: Settings,
        settings_path: PathBuf,
        window: Option<adw::ApplicationWindow>,
    ) -> Rc<App> {
        let window = window.unwrap_or_else(|| new_window(gtk_app));
        let palettes = Palettes::default();
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &palettes.provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("sn-root");
        let main = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        main.set_vexpand(true);
        let sidebar_slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
        main.append(&sidebar_slot);
        let content = gtk::Overlay::new();
        content.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
        content.set_hexpand(true);
        content.set_vexpand(true);
        content.add_css_class("sn-content");
        main.append(&content);
        let panel_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        panel_slot.set_hexpand(false);
        main.append(&panel_slot);
        // The app, and in front of it the first-run setup while that runs (`welcome.rs`).
        let stage = gtk::Stack::new();
        stage.set_transition_type(gtk::StackTransitionType::Crossfade);
        stage.set_transition_duration(250);
        stage.add_named(&main, Some("app"));
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&stage));
        overlay.add_overlay(&window_controls());
        overlay.set_vexpand(true);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&overlay));
        toasts.set_vexpand(true);
        root.append(&toasts);
        let bar = crate::bar::player_bar();
        root.append(&bar.root);
        window.set_content(Some(&root));
        crate::a11y::watch_keys(&window);
        crate::a11y::watch_pointer(&window);

        let gain = Arc::new(GainTable::default());
        *gain.mode.write().unwrap() = settings.replaygain;
        let online = crate::online::Online::start(
            lib.clone(),
            settings_path.parent().map(std::path::Path::to_path_buf).unwrap_or_default(),
            settings.online_images,
        );
        // Not while the first-run setup is unfinished: its last step decides (analysis starts
        // with a download).
        let analysis = crate::analysis::Analysis::start(
            lib.clone(),
            settings.analysis && !settings.welcome_pending,
            settings.analysis_threads,
            settings.analysis_gpu,
            settings.analysis_maest,
        );
        let mood_exclusions = read_moods(&lib);
        let t = std::time::Instant::now();
        let store = crate::store::load(&lib).unwrap_or_else(|e| {
            tracing::error!("could not read the library: {e:#}");
            Store::default()
        });
        tracing::debug!("library snapshot read in {} ms", t.elapsed().as_millis());
        let app = Rc::new(App {
            gtk_app: gtk_app.clone(),
            window,
            stage,
            lib,
            settings: RefCell::new(settings),
            settings_path,
            store: RefCell::new(Rc::new(store)),
            store_gen: Cell::new(0),
            sidebar_gen: Cell::new(u64::MAX),
            palettes,
            toasts,
            last_undo: RefCell::new(None),
            undo_toast: RefCell::new(None),
            now_playing_turn: Cell::new(0),
            now_playing_sent: Cell::new(None),
            unliked_entries: RefCell::new(None),
            sidebar_slot,
            content,
            panel_slot,
            bar,
            player: OnceCell::new(),
            history: RefCell::new(History::new(Route::Home)),
            page: RefCell::new(None),
            lib_events,
            watcher: RefCell::new(None),
            gain,
            scanning: Cell::new(false),
            scan_error: RefCell::new(None),
            devices: RefCell::new(Vec::new()),
            last_scan: RefCell::new(None),
            scan_news: RefCell::new(None),
            play_buttons: RefCell::new(Vec::new()),
            online,
            sidebar_playing: RefCell::new((None, false)),
            analysis,
            desktop: Default::default(),
            analysis_state: RefCell::new(crate::analysis::AnalysisState::default()),
            sound: RefCell::new(None),
            mood_exclusions: RefCell::new(mood_exclusions),
            radio: RefCell::new(None),
            analysis_watchers: RefCell::new(Vec::new()),
            mix_set: RefCell::new(None),
            mix_generation: Cell::new(0),
            continue_items: RefCell::new(Vec::new()),
            phone: Default::default(),
        });
        app.update_gain_values();
        app.apply_compact();
        app.apply_theme();
        crate::theme::follow_desktop(&app);
        // Wherever the keyboard takes the focus in a page, the sticky header mustn't cover it.
        // When a click takes it (or the row it was on goes away after one), the page stays
        // where it was.
        let a = Rc::downgrade(&app);
        app.window.connect_focus_widget_notify(move |w| {
            let Some(app) = a.upgrade() else { return };
            let (key, click) = (crate::a11y::key_just_pressed(), crate::a11y::pointer_just_used());
            if (key || click)
                && let Some(f) = gtk::prelude::GtkWindowExt::focus(w)
                && let Some(pl) = app.page_list()
                && f.is_ancestor(&pl.list)
            {
                if click {
                    pl.stay();
                } else {
                    pl.keep_focus_clear();
                }
            }
        });
        app
    }

    pub fn player(&self) -> &Rc<PlayerUi> {
        self.player.get().expect("player started")
    }

    pub fn store(&self) -> Rc<Store> {
        self.store.borrow().clone()
    }

    /// Changes whenever the library snapshot is replaced.
    pub fn store_gen(&self) -> u64 {
        self.store_gen.get()
    }

    fn set_store(&self, s: Store) {
        *self.store.borrow_mut() = Rc::new(s);
        self.store_gen.set(self.store_gen.get() + 1);
    }

    pub fn route(&self) -> Route {
        self.history.borrow().current.clone()
    }

    pub fn can_back(&self) -> bool {
        self.history.borrow().can_back()
    }

    pub fn can_forward(&self) -> bool {
        self.history.borrow().can_forward()
    }

    /// How far the current page can scroll.
    pub fn scroll_max(&self) -> f64 {
        self.page.borrow().as_ref().and_then(|p| p.list.as_ref().map(|l| l.scroll_max())).unwrap_or(0.0)
    }

    /// How far the current page is scrolled.
    pub fn scroll_here(&self) -> f64 {
        self.page.borrow().as_ref().and_then(|p| p.list.as_ref().map(|l| l.scroll_value())).unwrap_or(0.0)
    }

    pub fn go(self: &Rc<Self>, r: Route) {
        crate::coverview::close();
        if r == self.route() {
            return;
        }
        let here = self.scroll_here();
        self.history.borrow_mut().go(r.clone(), here);
        self.show(&r, None);
    }

    pub fn back(self: &Rc<Self>) {
        let here = self.scroll_here();
        let v = self.history.borrow_mut().back(here);
        if let Some(v) = v {
            self.show(&v.route, Some(v.scroll));
        }
    }

    pub fn forward(self: &Rc<Self>) {
        let here = self.scroll_here();
        let v = self.history.borrow_mut().forward(here);
        if let Some(v) = v {
            self.show(&v.route, Some(v.scroll));
        }
    }

    /// Build the first page and the sidebar.
    pub fn show_current(self: &Rc<Self>) {
        let r = self.route();
        self.show(&r, None);
    }

    /// Scroll the current page to the row of track `t` (the first one, if it's there twice).
    /// Where track `t`'s row is on the current page: its top and the view's height (checks).
    pub fn page_row_y(&self, t: usize) -> Option<(f64, f64)> {
        self.page.borrow().as_ref()?.list.as_ref()?.track_row_y(t)
    }

    /// The current page's widget (checks: other pages may still be on their way out).
    pub fn page_root(&self) -> Option<gtk::Widget> {
        self.page.borrow().as_ref().map(|p| p.root.clone())
    }

    /// Store indices of the selected track rows on the current page (checks).
    pub fn page_selected_tracks(&self) -> Vec<usize> {
        self.page
            .borrow()
            .as_ref()
            .and_then(|p| p.list.clone())
            .map(|l| l.selected_rows().iter().filter_map(|(s, i)| s.row(*i).track).collect())
            .unwrap_or_default()
    }

    /// Select track `t`'s row on the current page and bring it into view (Insights).
    pub fn reveal_and_select(&self, t: usize) {
        if let Some(l) = self.page.borrow().as_ref().and_then(|p| p.list.clone()) {
            l.select_track(t);
            l.reveal_track(t);
        }
    }

    pub fn reveal_track(&self, t: usize) {
        if let Some(l) = self.page.borrow().as_ref().and_then(|p| p.list.clone()) {
            l.reveal_track(t);
        }
    }

    /// Scroll the current page (developer option).
    pub fn scroll_to(&self, v: f64) {
        if let Some(l) = self.page.borrow().as_ref().and_then(|p| p.list.clone()) {
            l.restore_scroll(v);
        }
    }

    fn show(self: &Rc<Self>, r: &Route, scroll: Option<f64>) {
        // A page that no longer exists (deleted playlist…) falls back to Home.
        let store = self.store();
        let exists = match r {
            Route::Album(id) => store.album_ix.contains_key(id),
            Route::Artist(id) => store.artist_ix.contains_key(id),
            Route::Genre(id) => store.genre_ix.contains_key(id),
            Route::Playlist(id) => store.playlist_ix.contains_key(id),
            Route::Mix(id) => self.mixes().get(id).is_some(),
            _ => true,
        };
        drop(store);
        let r = if exists {
            r.clone()
        } else {
            // The page is gone (a deleted playlist, a mix not made today…): Home or Explore
            // takes its place in the history too.
            let instead = if matches!(r, Route::Mix(_)) { Route::Explore } else { Route::Home };
            self.history.borrow_mut().current = instead.clone();
            instead
        };
        let t0 = std::time::Instant::now();
        let page = crate::pages::build(self, &r);
        let built = t0.elapsed();
        // Pages on screen (normally one; two while a rebuilt page settles).
        let filler = self.content.child();
        let mut pages: Vec<gtk::Widget> = Vec::new();
        let mut c = self.content.first_child();
        while let Some(w) = c {
            c = w.next_sibling();
            if Some(&w) != filler.as_ref() {
                pages.push(w);
            }
        }
        // Rebuilt where it was (an edit, a reload): the page now on screen stays until the new
        // one is back at the same scroll position, instead of the new one flashing its top.
        let settle = match (scroll, &page.list) {
            (Some(v), Some(l)) if v > 0.0 => Some((v, l.clone())),
            _ => None,
        };
        // Lined up on the top row only when it is the same page rebuilt (not Back/Forward).
        let anchor = self.page.borrow().as_ref().filter(|p| p.route == r).and_then(|p| p.list.as_ref()).map(|l| l.anchor()).unwrap_or_default();
        let shown = pages.iter().rev().find(|w| w.opacity() > 0.0).cloned().filter(|_| settle.is_some());
        for w in pages.iter().filter(|w| Some(*w) != shown.as_ref()) {
            self.content.remove_overlay(w);
        }
        self.content.add_overlay(&page.root);
        self.content.set_measure_overlay(&page.root, true);
        if let (Some((v, list)), Some(old)) = (settle, shown) {
            list.take_over(&self.content, &old, v, anchor);
        }
        if tracing::enabled!(tracing::Level::DEBUG)
            && let Some(clock) = self.window.frame_clock() {
                let id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Default::default();
                let id2 = id.clone();
                let name = format!("{r:?}");
                let h = clock.connect_after_paint(move |c| {
                    tracing::debug!("page {name}: built in {} ms, first frame after {} ms", built.as_millis(), t0.elapsed().as_millis());
                    if let Some(h) = id2.borrow_mut().take() {
                        c.disconnect(h);
                    }
                });
                *id.borrow_mut() = Some(h);
            }
        if let (Some(v), Some(l)) = (scroll, &page.list) {
            l.restore_scroll(v);
        }
        if let Some(f) = &page.focus {
            f.grab_focus();
        }
        *self.page.borrow_mut() = Some(page);
        // A new page only moves the sidebar's highlight; a new snapshot (playlists may have
        // changed) rebuilds it.
        if self.sidebar_gen.get() == self.store_gen.get() {
            crate::sidebar::route_changed(self);
        } else {
            self.refresh_sidebar();
        }
    }

    /// Rebuild the current page (keeping its scroll position) and the sidebar.
    pub fn refresh(self: &Rc<Self>) {
        let r = self.route();
        let here = self.scroll_here();
        // Keep what was typed in the page's filter (and the focus in it).
        let (text, focused) = self
            .page
            .borrow()
            .as_ref()
            .and_then(|p| p.filter.clone())
            .map(|f| (f.text().to_string(), f.has_focus() || f.focus_child().is_some()))
            .unwrap_or_default();
        self.show(&r, Some(here));
        if let Some(f) = self.page.borrow().as_ref().and_then(|p| p.filter.clone()) {
            if !text.is_empty() && f.text() != text {
                f.set_text(&text);
            }
            if focused {
                f.grab_focus();
                gtk::prelude::EditableExt::set_position(&f, -1);
            }
        }
    }

    pub fn refresh_sidebar(self: &Rc<Self>) {
        self.sidebar_gen.set(self.store_gen.get());
        *self.sidebar_playing.borrow_mut() = (self.playing_context(), self.is_playing());
        // The keyboard focus stays on the same entry (playing something rebuilds the sidebar).
        let focus = gtk::prelude::GtkWindowExt::focus(&self.window);
        let was = focus.filter(|f| f.is_ancestor(&self.sidebar_slot)).map(|f| crate::a11y::text_of(&f));
        let first = self.sidebar_slot.first_child().is_none();
        while let Some(c) = self.sidebar_slot.first_child() {
            self.sidebar_slot.remove(&c);
        }
        let side = crate::sidebar::build(self);
        self.sidebar_slot.append(&side);
        let find = |pick: &dyn Fn(&gtk::Button) -> bool| -> Option<gtk::Button> {
            let mut stack = vec![side.clone()];
            while let Some(w) = stack.pop() {
                if let Some(b) = w.downcast_ref::<gtk::Button>()
                    && pick(b)
                {
                    return Some(b.clone());
                }
                let mut c = w.last_child();
                while let Some(k) = c {
                    c = k.prev_sibling();
                    stack.push(k);
                }
            }
            None
        };
        if let Some(text) = was.filter(|t| !t.is_empty()) {
            if let Some(b) = find(&|b| crate::a11y::text_of(b.upcast_ref()) == text) {
                b.grab_focus();
            }
        } else if first {
            // At the start, the focus is on the page you are on (not on the player bar, the
            // first thing GTK finds), so Tab goes on into the page.
            let start = gtk::prelude::GtkWindowExt::focus(&self.window);
            let in_bar = |f: &gtk::Widget| self.player.get().is_some_and(|p| f.is_ancestor(&p.bar.root));
            if start.is_none_or(|f| in_bar(&f))
                && let Some(b) = find(&|b| b.has_css_class("current"))
            {
                b.grab_focus();
            }
        }
    }

    /// Re-read the library snapshot (after a scan, a file change or an edit) and redraw.
    pub fn reload(self: &Rc<Self>) {
        let t = std::time::Instant::now();
        match crate::store::load(&self.lib) {
            Ok(s) => self.set_store(s),
            Err(e) => {
                tracing::error!("could not reload the library: {e:#}");
                return;
            }
        }
        tracing::debug!("library snapshot reloaded in {} ms", t.elapsed().as_millis());
        self.update_gain_values();
        if let Some(p) = self.player.get() {
            p.store_changed();
        }
        self.refresh();
        self.check_liked_playlist();
    }

    /// Re-read the snapshot after only a playlist's entries changed: the page is rebuilt only
    /// when it shows that playlist (the rest keeps its rows; track indices don't change).
    pub fn reload_keep_page(self: &Rc<Self>, playlist: Option<i64>) {
        match crate::store::load(&self.lib) {
            Ok(s) => self.set_store(s),
            Err(e) => {
                tracing::error!("could not reload the library: {e:#}");
                return;
            }
        }
        if let Some(p) = self.player.get() {
            p.store_changed();
        }
        if playlist.is_some_and(|id| self.route() == Route::Playlist(id)) {
            self.refresh();
        } else {
            self.refresh_sidebar();
            self.rebind_rows();
        }
    }

    /// Redraw the visible rows only (likes, the playing mark).
    pub fn rebind_rows(&self) {
        if let Some(l) = self.page.borrow().as_ref().and_then(|p| p.list.clone()) {
            l.refresh_rows(self);
        }
    }

    fn update_gain_values(&self) {
        let s = self.store();
        let map = s.tracks.iter().map(|t| (t.id, t.rg.clone())).collect();
        *self.gain.values.write().unwrap() = map;
    }

    pub fn toast(&self, text: &str) {
        let t = adw::Toast::new(&glib::markup_escape_text(text));
        t.set_timeout(4);
        self.toasts.add_toast(t);
    }

    /// A note with Undo (shown 10 s; the undo runs at most once).
    pub fn toast_undo(self: &Rc<Self>, text: &str, undo: impl FnOnce(&Rc<App>) + 'static) {
        let t = adw::Toast::builder()
            .title(glib::markup_escape_text(text))
            .timeout(10)
            .button_label("Undo")
            .priority(adw::ToastPriority::High)
            .build();
        if let Some(old) = self.undo_toast.replace(Some(t.clone())) {
            old.dismiss();
        }
        let f: Undo = Rc::new(RefCell::new(Some(Box::new(undo))));
        *self.last_undo.borrow_mut() = Some(f.clone());
        let a = Rc::downgrade(self);
        t.connect_button_clicked(move |_| {
            let undo = f.borrow_mut().take();
            if let (Some(app), Some(undo)) = (a.upgrade(), undo) {
                undo(&app);
            }
        });
        self.toasts.add_toast(t);
    }

    /// Checks: press Undo on the last note that offered it. False if there was none left.
    pub fn undo_last(self: &Rc<Self>) -> bool {
        let f = self.last_undo.borrow_mut().take();
        match f.and_then(|f| f.borrow_mut().take()) {
            Some(undo) => {
                undo(self);
                true
            }
            None => false,
        }
    }

    pub fn save_settings(&self) {
        self.settings.borrow().save(&self.settings_path);
    }

    pub fn apply_compact(&self) {
        let on = self.settings.borrow().compact_rows;
        crate::widgets::toggle_class(&self.window, "compact", on);
    }

    /// The current page's list, if it is one.
    pub fn page_list(&self) -> Option<Rc<PageList>> {
        self.page.borrow().as_ref().and_then(|p| p.list.clone())
    }

    /// The widget the current page wants focused (the search field).
    pub fn focus_widget(&self) -> Option<gtk::Widget> {
        self.page.borrow().as_ref().and_then(|p| p.focus.clone())
    }

    pub fn focus_filter(&self) -> bool {
        match self.page.borrow().as_ref().and_then(|p| p.filter.clone()) {
            Some(f) => {
                f.grab_focus();
                true
            }
            None => false,
        }
    }

    // ------------------------------------------------------------------ library

    /// Start watching and run the start-up reconcile in the background.
    pub fn start_library(self: &Rc<Self>) {
        match self.lib.watch() {
            Ok(w) => *self.watcher.borrow_mut() = Some(w),
            Err(e) => tracing::warn!("not watching the music folder: {e:#}"),
        }
        self.scan(false);
    }

    pub fn scan(self: &Rc<Self>, force: bool) {
        if self.scanning.replace(true) {
            return;
        }
        self.scan_error.take();
        self.refresh_sidebar();
        let lib = self.lib.clone();
        let started = std::thread::Builder::new()
            .name("vinile-scan".into())
            .spawn(move || match lib.reconcile(force) {
                // A scan that read many files (a first scan) leaves freed memory with the
                // allocator (in each reading thread's arena): give it back to the system
                // (about 35 MB after 20,000 files).
                #[cfg(target_env = "gnu")]
                Ok(r) if r.added.len() + r.updated.len() >= 1000 => {
                    unsafe { libc::malloc_trim(0) };
                }
                Ok(_) => {}
                // `poll_library` hears of it, and says so.
                Err(e) => tracing::error!("scan failed: {e:#}"),
            });
        if let Err(e) = started {
            self.scan_failed(format!("could not start: {e}"));
        }
    }

    /// A scan could not be done: say so, and let the next one start.
    fn scan_failed(self: &Rc<Self>, why: String) {
        self.scanning.set(false);
        // The first-run setup says it on its page.
        if !crate::welcome::active() {
            self.toast(&format!("Could not scan your music folder: {why}"));
        }
        *self.scan_error.borrow_mut() = Some(why);
        self.refresh_sidebar();
        crate::pages::settings::scan_ended(self);
        crate::welcome::scan_finished(self);
    }

    /// Called from the main loop's tick.
    pub fn poll_library(self: &Rc<Self>) {
        let mut reload = false;
        let mut repaired: Vec<String> = Vec::new();
        let mut playlists_changed: Vec<i64> = Vec::new();
        let mut suggested: Vec<i64> = Vec::new();
        let mut finished = false;
        while let Ok(ev) = self.lib_events.try_recv() {
            match ev {
                LibraryEvent::ScanStarted => {}
                LibraryEvent::ScanProgress { done, total } => crate::welcome::progress(self, done, total),
                LibraryEvent::ScanFinished(r) => {
                    self.scanning.set(false);
                    finished = true;
                    reload |= !r.is_empty();
                    self.note_scan_news(&r);
                    crate::replacements::noticed(self, &r.replaced);
                    suggested.extend(r.suggested.iter().copied());
                    // New or changed audio waits for analysis, and the snapshot follows the change.
                    if !r.added.is_empty() || !r.updated.is_empty() || !r.restored.is_empty() || !r.replaced.is_empty() || !r.missing.is_empty() {
                        self.analysis.send(crate::analysis::Job::Rescan);
                    }
                    repaired.extend(r.playlists_repaired.iter().cloned());
                    playlists_changed.extend(r.playlists_changed.iter().copied());
                    tracing::info!(
                        "scan: +{} ~{} missing {} renamed {} in {} ms",
                        r.added.len(),
                        r.updated.len(),
                        r.missing.len(),
                        r.renamed.len(),
                        r.elapsed_ms
                    );
                    *self.last_scan.borrow_mut() = Some(*r);
                    self.refresh_sidebar();
                }
                LibraryEvent::ScanFailed(why) => self.scan_failed(why),
                LibraryEvent::Changed(r) => {
                    reload |= !r.is_empty();
                    self.note_scan_news(&r);
                    crate::replacements::noticed(self, &r.replaced);
                    suggested.extend(r.suggested.iter().copied());
                    if !r.added.is_empty() || !r.updated.is_empty() || !r.restored.is_empty() || !r.replaced.is_empty() || !r.missing.is_empty() {
                        self.analysis.send(crate::analysis::Job::Rescan);
                    }
                    repaired.extend(r.playlists_repaired.iter().cloned());
                    playlists_changed.extend(r.playlists_changed.iter().copied());
                }
            }
        }
        if !repaired.is_empty() {
            repaired.sort();
            repaired.dedup();
            self.toast(&format!("Updated paths in {} after files were renamed", repaired.join(", ")));
        }
        if !suggested.is_empty() {
            suggested.sort_unstable();
            suggested.dedup();
            crate::replacements::suggest(self, suggested.len());
        }
        if reload {
            self.reload();
            // The Liked playlist was changed by another program (Vinile's own writes don't
            // show up here): its tracks are what you like.
            if self.liked_playlist().is_some_and(|id| playlists_changed.contains(&id)) {
                self.likes_from_playlist(true);
            }
        }
        if finished {
            if !reload {
                crate::pages::settings::scan_ended(self);
            }
            crate::welcome::scan_finished(self);
        }
    }

    /// The Albums page sorted by "Recently added" (this time only).
    pub fn show_recently_added(self: &Rc<Self>) {
        crate::pages::collections::open_albums_by_added();
        if self.route() == Route::Albums {
            self.refresh();
        } else {
            self.go(Route::Albums);
        }
    }

    /// Gather what a scan or a folder change added, removed or updated; a note follows shortly.
    fn note_scan_news(self: &Rc<Self>, r: &vinile_library::Report) {
        let (added, removed, updated) = (r.added.len() + r.restored.len(), r.missing.len(), r.updated.len());
        // The first-run setup shows the first scan itself.
        if added + removed + updated == 0 || crate::welcome::active() {
            return;
        }
        let mut news = self.scan_news.borrow_mut();
        let first = news.is_none();
        let n = news.get_or_insert_with(ScanNews::default);
        n.added.extend(r.added.iter().chain(&r.restored).copied());
        n.removed += removed;
        n.updated += updated;
        drop(news);
        if first {
            let a = Rc::downgrade(self);
            glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                if let Some(app) = a.upgrade() {
                    app.announce_scan_news();
                }
            });
        }
    }

    /// "12 new tracks from In Rainbows added to your library", with a green check and a way to
    /// see them.
    fn announce_scan_news(self: &Rc<Self>) {
        let Some(n) = self.scan_news.borrow_mut().take() else { return };
        let store = self.store();
        let added: Vec<usize> = n.added.iter().filter_map(|id| store.track_ix.get(id).copied()).collect();
        let mut albums: Vec<usize> = added.iter().filter_map(|&t| store.tracks[t].album).collect();
        albums.sort_unstable();
        albums.dedup();
        let one_album = (albums.len() == 1).then(|| albums[0]);
        let mut parts: Vec<String> = Vec::new();
        if !added.is_empty() {
            let new = crate::widgets::plural(added.len(), "new track", "new tracks");
            parts.push(match one_album {
                Some(a) => format!("{new} from {} added to your library", store.albums[a].title),
                None => format!("{new} added to your library"),
            });
        }
        if n.removed > 0 {
            parts.push(if parts.is_empty() {
                format!("{} from your library", crate::widgets::plural(n.removed, "track removed", "tracks removed"))
            } else {
                format!("{} removed", crate::widgets::fmt_count(n.removed))
            });
        }
        if n.updated > 0 && parts.is_empty() {
            parts.push(format!("{} in your library", crate::widgets::plural(n.updated, "track updated", "tracks updated")));
        }
        if parts.is_empty() {
            return;
        }
        let text = parts.join(" · ");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let check = gtk::Image::from_icon_name("object-select-symbolic");
        check.add_css_class("sn-toast-ok");
        row.append(&check);
        let l = gtk::Label::new(Some(&text));
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        row.append(&l);
        let t = adw::Toast::builder().custom_title(&row).timeout(6).build();
        if !added.is_empty() {
            // One album: its page; more: Albums with the newest first.
            t.set_button_label(Some("Show"));
            let album = one_album.map(|a| store.albums[a].id);
            let a = Rc::downgrade(self);
            t.connect_button_clicked(move |_| {
                if let Some(app) = a.upgrade() {
                    match album {
                        Some(id) => app.go(Route::Album(id)),
                        None => app.show_recently_added(),
                    }
                }
            });
        }
        tracing::info!("library news: {text}");
        self.toasts.add_toast(t);
    }

    // ------------------------------------------------------------------ online

    /// The picture shown for an artist: a found or chosen photo (`None`: show initials).
    pub fn artist_photo(&self, artist_id: i64) -> Option<crate::art::Art> {
        self.online.photo(artist_id)
    }

    /// Called from the main loop's tick.
    /// Analysis progress and new snapshots.
    pub fn poll_analysis(self: &Rc<Self>) {
        use crate::analysis::Event;
        let mut new_sound = false;
        let mut first_sound = false;
        while let Ok(ev) = self.analysis.events.try_recv() {
            match ev {
                Event::State(st) => {
                    for w in self.analysis_watchers.borrow().iter() {
                        w(&st);
                    }
                    *self.analysis_state.borrow_mut() = *st;
                }
                Event::GpuFailed(why) => {
                    {
                        let mut s = self.settings.borrow_mut();
                        s.analysis_gpu = false;
                        s.analysis_gpu_error = Some(why);
                    }
                    self.save_settings();
                    self.toast("The graphics card stopped working for analysis. It goes on with the processor.");
                }
                Event::Snapshot(s) => {
                    // The Info panel shows moods and similar tracks: redrawn when the track
                    // it shows was just analysed, got its MAEST embedding, or similarity
                    // switched models (not at every snapshot while you read it).
                    let shown = self.player.get().and_then(|p| p.info_track_id());
                    let known = |ix: &vinile_radio::Index, t: i64| (ix.contains(t), ix.has_vector(t), ix.space());
                    let had = shown.and_then(|t| self.sound.borrow().as_ref().map(|o| known(&o.index, t)));
                    new_sound |= shown.is_some_and(|t| had != Some(known(&s.index, t)));
                    // The first results (at start, or analysis just turned on): pages with
                    // mixes get their moods and daily mixes. Not for a snapshot with none (analysis
                    // off, or nothing analysed yet): that would only build the page again.
                    first_sound |= !s.index.is_empty() && self.sound.borrow().as_ref().is_none_or(|o| o.index.is_empty());
                    *self.sound.borrow_mut() = Some(s);
                }
            }
        }
        if new_sound {
            self.player().refresh_panel(crate::player::Panel::Info);
        }
        if first_sound && matches!(self.route(), Route::Home | Route::Explore | Route::Mix(_)) {
            self.refresh();
        }
    }

    /// The "not this mood" marks were changed by something else (a phone): read them again.
    pub fn reload_moods(&self) {
        let now = read_moods(&self.lib);
        if self.mood_exclusions.replace(now.clone()) != now {
            self.mix_generation.set(self.mix_generation.get() + 1);
        }
    }

    /// "Not this mood" (or undo it).
    pub fn set_mood_exclusion(&self, track_id: i64, mood: vinile_analysis::Mood, excluded: bool) {
        if let Err(e) = self.lib.set_mood_exclusion(track_id, mood.id(), excluded) {
            self.toast(&format!("Could not save: {e}"));
            return;
        }
        if excluded {
            self.mood_exclusions.borrow_mut().insert((track_id, mood));
            // Out of today's mix of that mood too (later mixes leave it out anyway).
            self.remove_from_mix(&format!("mood:{}", mood.id()), track_id);
        } else {
            self.mood_exclusions.borrow_mut().remove(&(track_id, mood));
        }
    }

    pub fn poll_online(self: &Rc<Self>) {
        use crate::online::{Event, LyricsState};
        let mut pictures = false;
        let mut lyrics_for: Vec<i64> = Vec::new();
        while let Ok(ev) = self.online.events.try_recv() {
            match ev {
                Event::Lyrics { track_id, lyrics } => {
                    self.online.lyrics.borrow_mut().insert(track_id, LyricsState::Ready(lyrics));
                    lyrics_for.push(track_id);
                }
                Event::LyricsOffline { track_id } => {
                    self.online.lyrics.borrow_mut().insert(track_id, LyricsState::Offline);
                    lyrics_for.push(track_id);
                }
                Event::ArtistImage { artist_id, hash: Some(h), palette: Some(p) } => {
                    self.online.photos.borrow_mut().insert(artist_id, crate::art::Art::from_cache(p, self.lib.art(), &h));
                    pictures = true;
                    if self.route() == Route::Artist(artist_id) {
                        self.refresh();
                    }
                }
                Event::ArtistImage { .. } => {}
                Event::ArtistBanner { artist_id, file } => {
                    self.online.banners.borrow_mut().insert(artist_id, file);
                    if self.route() == Route::Artist(artist_id) {
                        self.refresh();
                    }
                }
                Event::Scrobbling(state) => {
                    *self.online.scrobbling.borrow_mut() = state;
                    if self.route() == Route::Settings {
                        crate::pages::settings_changed(self);
                    }
                }
                Event::Fanart(st) => {
                    *self.online.fanart.borrow_mut() = st;
                    if self.route() == Route::Settings {
                        crate::pages::settings_changed(self);
                    }
                }
                Event::OpenUrl(url) => self.open_url(&url),
                Event::Message(m) => self.toast(&m),
                Event::PlaysChanged => {
                    // An import or its removal: the mixes are made again from the new history.
                    self.forget_mixes();
                    self.reload();
                }
            }
        }
        if pictures
            && let Some(l) = self.page.borrow().as_ref().and_then(|p| p.list.clone()) {
                l.refresh_cards(self);
            }
        if !lyrics_for.is_empty()
            && let Some(p) = self.player.get() {
                p.lyrics_arrived(&lyrics_for);
            }
    }

    /// Lyrics for a track: from memory, else asked for (the panel updates when they arrive).
    pub fn lyrics(&self, t: usize, retry: bool) -> crate::online::LyricsState {
        let store = self.store();
        let tr = &store.tracks[t];
        if !retry
            && let Some(s) = self.online.lyrics.borrow().get(&tr.id) {
                return s.clone();
            }
        let s = self.settings.borrow();
        let name = |n: &str| self.online_name(n);
        self.online.request_lyrics(crate::online::LyricsJob {
            track_id: tr.id,
            path: tr.path.clone(),
            artist: name(&tr.credits.first().map(|c| c.1.clone()).unwrap_or_else(|| tr.artist.clone())),
            title: name(&tr.title),
            album: name(&tr.album_title),
            duration: tr.duration,
            online: s.online_lyrics,
            prefer_online_synced: s.prefer_online_synced,
            retry,
        });
        crate::online::LyricsState::Loading
    }

    /// Choose a picture for an artist by hand.
    pub fn choose_artist_picture(self: &Rc<Self>, artist_id: i64) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Images"));
        filter.add_mime_type("image/jpeg");
        filter.add_mime_type("image/png");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let d = gtk::FileDialog::builder().title("Choose a picture").modal(true).filters(&filters).build();
        let a = Rc::downgrade(self);
        d.open(Some(&self.window), gio::Cancellable::NONE, move |res| {
            let (Some(app), Ok(f)) = (a.upgrade(), res) else { return };
            let Some(path) = f.path() else { return };
            let (lib, a) = (app.lib.clone(), Rc::downgrade(&app));
            crate::background::run(
                move || crate::online::set_custom_picture(&lib, artist_id, &path),
                move |r| {
                    let Some(app) = a.upgrade() else { return };
                    match r {
                        Ok((hash, pal)) => {
                            app.online.photos.borrow_mut().insert(artist_id, crate::art::Art::from_cache(pal, app.lib.art(), &hash));
                            app.refresh();
                        }
                        Err(e) => app.toast(&format!("Could not use that image: {e}")),
                    }
                },
            );
        });
    }

    /// Drop a chosen picture: look one up again.
    pub fn reset_artist_picture(self: &Rc<Self>, artist_id: i64) {
        let _ = self.lib.forget_artist_image(artist_id);
        self.online.forget_artist(artist_id);
        self.online.want_artist(artist_id);
        self.refresh();
    }

    /// Playlists in the order the sidebar shows them (indices into the store's list): by name,
    /// or in the custom order (playlists not in it yet come last, by name).
    pub fn playlist_order(&self) -> Vec<usize> {
        let s = self.store();
        let mut ix: Vec<usize> = (0..s.playlists.len()).collect();
        ix.sort_by_cached_key(|&i| crate::store::sort_key(&s.playlists[i].title));
        let st = self.settings.borrow();
        if !st.playlists_by_name {
            let rank: std::collections::HashMap<&str, usize> = st.playlist_order.iter().enumerate().map(|(k, r)| (r.as_str(), k)).collect();
            ix.sort_by_key(|&i| rank.get(s.playlists[i].rel.as_str()).copied().unwrap_or(usize::MAX));
        }
        ix
    }

    pub fn set_playlists_by_name(self: &Rc<Self>, by_name: bool) {
        if by_name != self.settings.borrow().playlists_by_name {
            self.settings.borrow_mut().playlists_by_name = by_name;
            self.save_settings();
            self.refresh_sidebar();
        }
    }

    /// Put playlist `id` before or after playlist `target` (a drag in the sidebar). The list
    /// switches to the custom order, starting from what was shown.
    pub fn move_playlist(self: &Rc<Self>, id: i64, target: i64, after: bool) {
        let order: Vec<String> = {
            let s = self.store();
            let rel = |pid: i64| s.playlist_ix.get(&pid).map(|&i| s.playlists[i].rel.clone());
            let (Some(moved), Some(at)) = (rel(id), rel(target)) else { return };
            if moved == at {
                return;
            }
            let mut order: Vec<String> = self.playlist_order().into_iter().map(|i| s.playlists[i].rel.clone()).filter(|r| *r != moved).collect();
            let k = order.iter().position(|r| *r == at).map_or(order.len(), |k| k + usize::from(after));
            order.insert(k, moved);
            order
        };
        {
            let mut st = self.settings.borrow_mut();
            st.playlist_order = order;
            st.playlists_by_name = false;
        }
        self.save_settings();
        self.refresh_sidebar();
    }

    /// Rename a playlist (its file too). It stays linked to likes if it was, and keeps its
    /// place in the custom order.
    pub fn rename_playlist(self: &Rc<Self>, pid: i64, name: &str) -> anyhow::Result<()> {
        let old_rel = {
            let s = self.store();
            s.playlist_ix.get(&pid).map(|&i| s.playlists[i].rel.clone())
        };
        let linked = self.liked_playlist() == Some(pid);
        self.lib.rename_playlist(pid, name)?;
        self.liked_playlist_renamed(pid, linked);
        let new_rel = self.lib.playlist_path(pid).ok().and_then(|p| p.strip_prefix(self.lib.root()).ok().map(|r| r.to_string_lossy().into_owned()));
        if let (Some(old), Some(new)) = (old_rel, new_rel) {
            let mut st = self.settings.borrow_mut();
            if let Some(r) = st.playlist_order.iter_mut().find(|r| **r == old) {
                *r = new;
                drop(st);
                self.save_settings();
            }
        }
        self.reload();
        Ok(())
    }

    /// A name as sent to online services: without a romanization in brackets (when that
    /// setting is on), so they recognise it. The files are never changed.
    pub fn online_name(&self, name: &str) -> String {
        if self.settings.borrow().online_clean_names {
            vinile_online::scrobble::without_romanization(name)
        } else {
            name.to_string()
        }
    }

    /// Open a web page in the browser.
    pub fn open_url(&self, url: &str) {
        gtk::UriLauncher::new(url).launch(Some(&self.window), gio::Cancellable::NONE, |r| {
            if let Err(e) = r {
                tracing::warn!("could not open the browser: {e}");
            }
        });
    }

    /// Now playing and scrobbles go to every connected service (Last.fm, Libre.fm,
    /// ListenBrainz) when enabled.
    fn scrobble_track(&self, t: usize) -> vinile_online::scrobble::TrackInfo {
        let store = self.store();
        let tr = &store.tracks[t];
        vinile_online::scrobble::TrackInfo {
            artist: self.online_name(&tr.artist),
            title: self.online_name(&tr.title),
            album: self.online_name(&tr.album_title),
            album_artist: self.online_name(&tr.album_artist),
            duration_secs: Some(tr.duration.round() as u32),
            track_number: tr.track_no,
        }
    }

    /// A track started: "Now Playing" goes out once it has played a few seconds (pauses don't
    /// count), so skipping through tracks doesn't flicker on your profile.
    pub fn send_now_playing(self: &Rc<Self>, t: usize) {
        let id = self.store().tracks[t].id;
        let turn = self.now_playing_turn.get() + 1;
        self.now_playing_turn.set(turn);
        let played = Cell::new(Duration::ZERO);
        let w = Rc::downgrade(self);
        glib::timeout_add_local(NOW_PLAYING_STEP, move || {
            let Some(app) = w.upgrade() else { return glib::ControlFlow::Break };
            if app.now_playing_turn.get() != turn || app.now_playing() != Some(id) {
                return glib::ControlFlow::Break;
            }
            if app.is_playing() {
                played.set(played.get() + NOW_PLAYING_STEP);
            }
            if played.get() < NOW_PLAYING_AFTER {
                return glib::ControlFlow::Continue;
            }
            app.now_playing_sent.set(Some(id));
            let on = app.settings.borrow().now_playing && app.online.scrobbling.borrow().any_connected();
            let t = app.store().track_ix.get(&id).copied();
            if on && let Some(t) = t {
                app.online.scrobbler(crate::online::ScrobbleJob::NowPlaying(app.scrobble_track(t)));
            }
            glib::ControlFlow::Break
        });
    }

    pub fn send_scrobble(&self, t: usize, started_at: i64) {
        let on = self.settings.borrow().scrobble && self.online.scrobbling.borrow().any_connected();
        if on {
            let i = self.scrobble_track(t);
            self.online.scrobbler(crate::online::ScrobbleJob::Scrobble(vinile_library::online::QueuedScrobble {
                artist: i.artist,
                title: i.title,
                album: i.album,
                album_artist: i.album_artist,
                duration_secs: i.duration_secs,
                track_number: i.track_number,
                timestamp: started_at,
                ..Default::default()
            }));
        }
    }

    // ------------------------------------------------------------------ playing

    pub(crate) fn items(&self, tracks: &[usize]) -> Vec<QueueItem> {
        let s = self.store();
        tracks.iter().map(|&t| QueueItem { track_id: s.tracks[t].id, path: s.tracks[t].path.clone() }).collect()
    }

    pub fn play(&self, context: &str, tracks: &[usize], start: usize, shuffle: bool) {
        if tracks.is_empty() {
            return;
        }
        let start = if shuffle { (glib::random_int() as usize) % tracks.len() } else { start.min(tracks.len() - 1) };
        self.context_started(context);
        self.player().send(Command::PlayContext {
            context_id: Some(context.to_string()),
            items: self.items(tracks),
            start,
            shuffle,
        });
    }

    pub fn play_next(&self, tracks: &[usize]) {
        self.player().send(Command::PlayNext(self.items(tracks)));
        self.toast(&if tracks.len() == 1 { "Playing next".to_string() } else { format!("{} tracks play next", tracks.len()) });
    }

    pub fn add_to_queue(&self, tracks: &[usize]) {
        self.player().send(Command::AddToQueue(self.items(tracks)));
        self.toast(&crate::widgets::plural(tracks.len(), "track added to the queue", "tracks added to the queue"));
    }

    /// The queue context of what is loaded in the player (playing or paused).
    pub fn playing_context(&self) -> Option<String> {
        let p = self.player.get()?;
        let q = p.player.queue();
        q.current()?;
        q.context_id.clone()
    }

    pub fn is_playing(&self) -> bool {
        self.player.get().is_some_and(|p| p.play_state() == vinile_playback::engine::PlayState::Playing)
    }

    /// The Play button of an album, a playlist, a page…: Pause while that context plays.
    pub fn register_play_button(self: &Rc<Self>, button: &gtk::Button, action: &crate::hero::PlayAction, text: Option<&'static str>) {
        let (context, play) = (action.context.clone(), action.play.clone());
        self.watch_play_button(button, text, move |app| app.playing_context().is_some_and(|c| c == context()), move || play(false));
    }

    /// The Play button of one track: Pause while that track plays, from wherever it was started.
    pub fn register_play_track(self: &Rc<Self>, button: &gtk::Button, id: i64, text: Option<&'static str>, play: impl Fn() + 'static) {
        self.watch_play_button(button, text, move |app| app.now_playing() == Some(id), play);
    }

    /// Clicked, the button pauses or resumes what is `loaded`, or starts it with `play`.
    fn watch_play_button(self: &Rc<Self>, button: &gtk::Button, text: Option<&'static str>, loaded: impl Fn(&App) -> bool + 'static, play: impl Fn() + 'static) {
        let inner = button.child().and_downcast::<gtk::Box>();
        let icon = inner.as_ref().and_then(|b| b.first_child()).and_downcast::<gtk::Image>();
        let label = inner.as_ref().and_then(|b| b.last_child()).and_downcast::<gtk::Label>();
        let loaded: Rc<dyn Fn(&App) -> bool> = Rc::new(loaded);
        let (a, l) = (Rc::downgrade(self), loaded.clone());
        button.connect_clicked(move |_| {
            let Some(app) = a.upgrade() else { return };
            if l(&app) {
                app.player().send(Command::PlayPause);
            } else {
                play();
            }
        });
        let pb = PlayButton {
            button: button.downgrade(),
            icon: icon.map(|i| i.downgrade()),
            label: label.zip(text).map(|(l, t)| (l.downgrade(), t)),
            loaded,
        };
        self.update_play_button(&pb, self.is_playing());
        self.play_buttons.borrow_mut().push(pb);
    }

    fn update_play_button(&self, b: &PlayButton, playing: bool) {
        let Some(button) = b.button.upgrade() else { return };
        let active = playing && (b.loaded)(self);
        let icon = if active { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" };
        match b.icon.as_ref().and_then(|i| i.upgrade()) {
            Some(i) => i.set_icon_name(Some(icon)),
            None => button.set_icon_name(icon),
        }
        if let Some((l, text)) = &b.label
            && let Some(l) = l.upgrade() {
                l.set_text(if active { "Pause" } else { text });
            }
        button.set_tooltip_text(Some(if active { "Pause" } else { "Play" }));
    }

    /// The player's state or context changed: Play/Pause buttons and the sidebar mark follow.
    pub fn update_play_buttons(self: &Rc<Self>) {
        let (ctx, playing) = (self.playing_context(), self.is_playing());
        self.play_buttons.borrow_mut().retain(|b| b.button.upgrade().is_some());
        for b in self.play_buttons.borrow().iter() {
            self.update_play_button(b, playing);
        }
        // The ones on rows and cards come and go with them.
        if let Some(l) = self.page_list() {
            l.refresh_play(self);
        }
        let shown = self.sidebar_playing.borrow().clone();
        let is_pl = |c: &Option<String>| c.as_deref().is_some_and(|c| c.starts_with("playlist:"));
        if shown != (ctx.clone(), playing) && (is_pl(&shown.0) || is_pl(&ctx)) {
            self.refresh_sidebar();
        }
    }

    pub fn now_playing(&self) -> Option<i64> {
        self.player.get().and_then(|p| p.now_id())
    }

    pub fn show_info(&self, track: Option<usize>) {
        let id = track.map(|t| self.store().tracks[t].id);
        self.player().show_info(id);
    }

    pub fn set_like(self: &Rc<Self>, tracks: &[usize], on: bool) {
        let store = self.store();
        // Unliking: when each was liked, so Undo puts it back in its place in Liked.
        let was: Vec<(i64, i64)> = if on {
            Vec::new()
        } else {
            let ids: Vec<i64> = tracks.iter().map(|&t| store.tracks[t].id).collect();
            self.lib.reader().ok().and_then(|c| Library::liked_times(&c, &ids).ok()).unwrap_or_default()
        };
        for &t in tracks {
            let id = store.tracks[t].id;
            if let Err(e) = self.lib.set_like(id, on) {
                self.toast(&format!("Could not save the like: {e}"));
                return;
            }
            if on {
                store.likes.borrow_mut().insert(id);
            } else {
                store.likes.borrow_mut().remove(&id);
            }
        }
        self.rebind_rows();
        self.player().show_like();
        let ids: Vec<i64> = tracks.iter().map(|&t| store.tracks[t].id).collect();
        drop(store);
        if on {
            for id in &ids {
                self.radio_liked(*id);
            }
        }
        self.mirror_likes(ids, on);
        if !was.is_empty() {
            let text = match was.as_slice() {
                [(id, _)] => {
                    let s = self.store();
                    let title = s.track_ix.get(id).map(|&t| s.tracks[t].title.clone()).unwrap_or_default();
                    format!("Like removed from “{title}”")
                }
                _ => format!("Likes removed from {}", crate::widgets::plural(was.len(), "track", "tracks")),
            };
            self.toast_undo(&text, move |app| app.relike(was));
        }
    }

    /// Undo an unlike: the likes come back with their first time (so Liked keeps its order),
    /// and the Liked playlist gets its entries back where they were.
    fn relike(self: &Rc<Self>, was: Vec<(i64, i64)>) {
        if let Err(e) = self.lib.restore_likes(&was) {
            self.toast(&format!("Could not save the like: {e}"));
            return;
        }
        let ids: Vec<i64> = was.iter().map(|w| w.0).collect();
        {
            let store = self.store();
            store.likes.borrow_mut().extend(ids.iter().copied());
        }
        self.rebind_rows();
        self.player().show_like();
        let entries = self.unliked_entries.borrow_mut().take().filter(|(of, pid, _)| *of == ids && self.liked_playlist() == Some(*pid));
        match entries {
            Some((_, pid, entries)) => match self.lib.restore_to_playlist(pid, &entries) {
                Ok(()) => self.reload_keep_page(Some(pid)),
                Err(e) => self.toast(&format!("Could not update the {} playlist: {e}", crate::liked::TITLE)),
            },
            None => self.mirror_likes(ids, true),
        }
    }

    /// Like or unlike the playing track (Ctrl+L).
    pub fn toggle_like_playing(self: &Rc<Self>) {
        let Some(id) = self.now_playing() else { return };
        let store = self.store();
        let Some(&t) = store.track_ix.get(&id) else { return };
        let on = !store.liked(t);
        drop(store);
        self.set_like(&[t], on);
        if on {
            self.toast("Liked");
        }
    }

    pub fn open_uri(self: &Rc<Self>, uri: &str) {
        if let Some(r) = crate::table::route_for(uri) {
            self.go(r);
        }
    }

    pub fn open_folder(&self, path: &Path) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        launcher.open_containing_folder(Some(&self.window), gio::Cancellable::NONE, |r| {
            if let Err(e) = r {
                tracing::warn!("could not open the folder: {e}");
            }
        });
    }

    // ------------------------------------------------------------------ playlists

    fn playlist_title(&self, pid: i64) -> String {
        let s = self.store();
        s.playlist_ix.get(&pid).map(|&i| s.playlists[i].title.clone()).unwrap_or_default()
    }

    pub fn add_to_playlist(self: &Rc<Self>, pid: i64, tracks: &[usize], at: Option<usize>) {
        let ids: Vec<i64> = {
            let s = self.store();
            tracks.iter().map(|&t| s.tracks[t].id).collect()
        };
        self.add_ids_to_playlist(pid, &ids, at);
    }

    /// Add tracks to a playlist, at entry `at` or at its end. When it has some of them already,
    /// it asks first.
    pub fn add_ids_to_playlist(self: &Rc<Self>, pid: i64, ids: &[i64], at: Option<usize>) {
        if ids.is_empty() {
            return;
        }
        let known = self.lib.already_in(pid, ids).unwrap_or_else(|e| {
            tracing::warn!("could not look for tracks the playlist has already: {e:#}");
            Vec::new()
        });
        if known.is_empty() {
            self.add_to_playlist_now(pid, ids, at);
        } else {
            crate::dialogs::already_in_playlist(self, pid, ids, at, &known);
        }
    }

    /// Add tracks to a playlist without asking.
    pub fn add_to_playlist_now(self: &Rc<Self>, pid: i64, ids: &[i64], at: Option<usize>) {
        let title = self.playlist_title(pid);
        match self.lib.add_to_playlist(pid, ids, at) {
            Ok(added) => {
                self.playlist_edited(pid);
                let text = format!("Added {} to {title}", crate::widgets::plural(added.len(), "track", "tracks"));
                self.toast_undo(&text, move |app| match app.lib.remove_from_playlist(pid, &added) {
                    Ok(_) => app.playlist_edited(pid),
                    Err(e) => app.toast(&format!("Could not change {title}: {e}")),
                });
            }
            Err(e) => self.toast(&format!("Could not change {title}: {e}")),
        }
    }

    /// Only this playlist's entries changed: the page stays as it is unless it shows that
    /// playlist, and the likes follow the Liked one.
    fn playlist_edited(self: &Rc<Self>, pid: i64) {
        self.reload_keep_page(Some(pid));
        if self.liked_playlist() == Some(pid) {
            self.likes_from_playlist(false);
        }
    }

    fn entry_refs(entries: &[(usize, String)]) -> Vec<EntryRef> {
        entries.iter().map(|(p, l)| EntryRef { position: *p, location: l.clone() }).collect()
    }

    pub fn remove_from_playlist(self: &Rc<Self>, pid: i64, entries: &[(usize, String)]) {
        let title = self.playlist_title(pid);
        let liked_pl = self.liked_playlist() == Some(pid);
        // Taking tracks out of the Liked playlist unlikes them: Undo gives the likes back as they were.
        let likes: Vec<(i64, i64)> = if liked_pl {
            let ids: Vec<i64> = {
                let s = self.store();
                let p = s.playlist_ix.get(&pid).map(|&i| &s.playlists[i]);
                entries
                    .iter()
                    .filter_map(|(pos, loc)| p.and_then(|p| p.entries.get(*pos)).filter(|e| &e.location == loc).and_then(|e| e.track))
                    .map(|t| s.tracks[t].id)
                    .collect()
            };
            self.lib.reader().ok().and_then(|c| Library::liked_times(&c, &ids).ok()).unwrap_or_default()
        } else {
            Vec::new()
        };
        match self.lib.remove_from_playlist(pid, &Self::entry_refs(entries)) {
            Ok(removed) => {
                self.reload();
                if liked_pl {
                    self.likes_from_playlist(false);
                }
                if removed.is_empty() {
                    return;
                }
                let text = format!("Removed {} from {title}", crate::widgets::plural(removed.len(), "track", "tracks"));
                self.toast_undo(&text, move |app| app.put_back(pid, removed, likes));
            }
            Err(e) => self.toast(&format!("Could not change {title}: {e}")),
        }
    }

    /// Undo a removal from a playlist: each entry goes back to its place, every line as it was.
    fn put_back(self: &Rc<Self>, pid: i64, removed: Removed, likes: Vec<(i64, i64)>) {
        let title = self.playlist_title(pid);
        if !likes.is_empty()
            && let Err(e) = self.lib.restore_likes(&likes)
        {
            self.toast(&format!("Could not save the like: {e}"));
        }
        match self.lib.restore_to_playlist(pid, &removed) {
            Ok(()) => {
                self.reload();
                if self.liked_playlist() == Some(pid) {
                    self.likes_from_playlist(false);
                }
            }
            Err(e) => self.toast(&format!("Could not change {title}: {e}")),
        }
    }

    pub fn move_in_playlist(self: &Rc<Self>, pid: i64, entries: &[(usize, String)], at: usize) {
        match self.lib.move_in_playlist(pid, &Self::entry_refs(entries), at) {
            Ok(()) => self.reload(),
            Err(e) => self.toast(&format!("Could not reorder: {e}")),
        }
    }

    pub fn set_playlist_cover(self: &Rc<Self>, pid: i64, file: Option<String>) {
        let rel = {
            let s = self.store();
            match s.playlist_ix.get(&pid) {
                Some(&i) => s.playlists[i].rel.clone(),
                None => return,
            }
        };
        match self.lib.set_playlist_cover(&rel, file.as_deref()) {
            Ok(()) => self.reload(),
            Err(e) => self.toast(&format!("Could not save the cover: {e}")),
        }
    }

    // ------------------------------------------------------------------ settings actions

    pub fn set_replaygain(&self, mode: ReplayGain) {
        self.settings.borrow_mut().replaygain = mode;
        self.save_settings();
        *self.gain.mode.write().unwrap() = mode;
        self.player().send(Command::Reopen);
    }

    pub fn set_output_device(&self, name: Option<String>) {
        self.settings.borrow_mut().output_device = name.clone();
        self.save_settings();
        self.player().send(Command::SetOutputDevice(name));
    }

    pub fn set_library_options(self: &Rc<Self>, f: impl FnOnce(&mut Settings)) {
        f(&mut self.settings.borrow_mut());
        self.save_settings();
        let o = self.settings.borrow().library_options();
        self.lib.set_options(o);
        self.scan(false);
    }
}

/// The app's window, empty (the first-run setup opens it before the library).
pub fn new_window(gtk_app: &adw::Application) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(gtk_app)
        .title("Vinile")
        .default_width(1440)
        .default_height(900)
        .build();
    window.add_css_class("vinile");
    window
}

pub(crate) fn window_controls() -> gtk::Widget {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bar.set_valign(gtk::Align::Start);
    bar.set_halign(gtk::Align::End);
    let controls = gtk::WindowControls::new(gtk::PackType::End);
    controls.add_css_class("sn-wincontrols");
    controls.set_margin_end(8);
    controls.set_margin_top(8);
    controls.set_valign(gtk::Align::Start);
    bar.append(&controls);
    bar.upcast()
}
