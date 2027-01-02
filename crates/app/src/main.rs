mod a11y;
mod analysis;
mod app;
mod art;
mod backdrop;
mod background;
mod backup;
mod bar;
mod cards;
mod chart;
mod coverview;
mod desktop;
mod dialogs;
mod genres;
mod hero;
mod liked;
mod list;
mod lyrics;
mod marquee;
mod menu;
mod mixes;
mod mpris;
mod nav;
mod online;
mod pages;
mod radio;
mod recap;
mod replacements;
mod resume;
mod source;
mod palette;
mod panels;
mod phone;
mod player;
use vinile_catalog::search;
mod secrets;
mod selftest;
mod settings;
mod shortcuts;
mod sidebar;
mod store;
mod table;
mod theme;
mod tray;
mod version;
mod welcome;
mod widgets;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib, graphene};

use crate::app::App;
use crate::nav::Route;
use crate::player::{Panel, PlayerUi};

pub(crate) const APP_ID: &str = "io.github.ahmuro.Vinile";

/// Command-line options. All but `--music` are developer options: they keep test runs away from
/// the speakers, the real history and the real settings.
struct Args {
    /// This music folder instead of the one in the settings (or XDG_MUSIC_DIR).
    music: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    output_target: Option<String>,
    /// home, search, tracks, albums, album:<id or title>, artist:…, genre:…, playlist:…
    page: Option<String>,
    search: Option<String>,
    panel: Panel,
    screenshot: Option<PathBuf>,
    screenshot_delay_ms: u64,
    size: Option<(i32, i32)>,
    scroll: Option<f64>,
    autoplay: bool,
    /// Press the button with this label (`--click "With albums"`), 800 ms after the page opens;
    /// twice with `--click-twice`, 800 ms apart (on, then off).
    click: Option<String>,
    /// Press Tab this many times (as the window does) and print what gets the focus.
    keywalk: usize,
    keywalk_back: bool,
    keywalk_key: Option<String>,
    click_twice: bool,
    /// Start a radio once analysis results are loaded (`track:Thief`, `album:…`, `mood:happy`).
    radio: Option<String>,
    /// Run the playlist-editing and navigation self-test (only with an explicit --music folder).
    selftest: bool,
    mixcheck: bool,
    playcheck: bool,
    cover: Option<String>,
    cover_back: bool,
    /// Open this dialog before the screenshot (new-playlist, delete-playlist).
    dialog: Option<String>,
    /// Reload the library snapshot this long after the page opened (what an edit does).
    reload_after_ms: Option<u64>,
    /// Also save the first N frames painted after opening the page (`<screenshot>-fK.png`).
    frames: usize,
    /// Run as a single instance under this application id (to check that a second start only
    /// brings the first one's window back, without touching the Vinile you listen with).
    unique_as: Option<String>,
    /// Close the window this long after the page opened (what the close button does).
    close_after_ms: Option<u64>,
    /// Show the tray icon in a check run too.
    tray: bool,
    /// Show the first-run setup, as on a fresh profile (only with `--data-dir`).
    welcome: bool,
    /// …starting at this step (2 or 3; it carries on from step 1 with the folder found).
    welcome_step: usize,
    /// …with this backup chosen in step 2.
    welcome_backup: Option<PathBuf>,
}

impl Args {
    /// `--selftest`, `--playcheck` or `--mixcheck`.
    fn check(&self) -> bool {
        self.selftest || self.playcheck || self.mixcheck
    }

    /// A check, screenshot or other developer run (it waits for the start-up scan).
    fn dev(&self) -> bool {
        self.page.is_some()
            || self.search.is_some()
            || self.autoplay
            || self.radio.is_some()
            || self.screenshot.is_some()
            || self.selftest
            || self.mixcheck
            || self.playcheck
            || self.cover.is_some()
            || self.close_after_ms.is_some()
            || self.welcome
    }

    /// The Vinile you listen with: your profile and your speakers. Only that one is single
    /// instance, offers itself to the desktop (media keys, shortcuts, notifications) and
    /// moves data from the old name; a check run beside it is its own separate program.
    fn yours(&self) -> bool {
        self.data_dir.is_none() && self.output_target.is_none() && !self.dev()
    }
}

fn parse_args() -> Args {
    let mut a = Args {
        music: None,
        data_dir: None,
        output_target: None,
        page: None,
        search: None,
        panel: Panel::None,
        screenshot: None,
        screenshot_delay_ms: 1200,
        size: None,
        scroll: None,
        autoplay: false,
        radio: None,
        click: None,
        keywalk: 0,
        keywalk_back: false,
        keywalk_key: None,
        click_twice: false,
        selftest: false,
        mixcheck: false,
        playcheck: false,
        cover: None,
        cover_back: false,
        dialog: None,
        reload_after_ms: None,
        frames: 0,
        unique_as: None,
        close_after_ms: None,
        tray: false,
        welcome: false,
        welcome_step: 0,
        welcome_backup: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--music" => a.music = Some(it.next().expect("--music <dir>").into()),
            "--data-dir" => {
                let d = PathBuf::from(it.next().expect("--data-dir <dir>"));
                a.data_dir = Some(std::path::absolute(&d).unwrap_or(d));
            }
            "--output-target" => a.output_target = it.next(),
            "--page" => a.page = it.next(),
            "--search" => a.search = it.next(),
            "--panel" => {
                a.panel = match it.next().as_deref() {
                    Some("queue") => Panel::Queue,
                    Some("info") => Panel::Info,
                    Some("lyrics") => Panel::Lyrics,
                    Some("info+lyrics") => Panel::InfoLyrics,
                    _ => Panel::None,
                }
            }
            "--screenshot" => a.screenshot = Some(it.next().expect("--screenshot <png>").into()),
            "--screenshot-delay" => a.screenshot_delay_ms = it.next().and_then(|v| v.parse().ok()).expect("--screenshot-delay <ms>"),
            "--size" => {
                a.size = it.next().and_then(|v| {
                    let (w, h) = v.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                })
            }
            "--scroll" => a.scroll = it.next().and_then(|v| v.parse().ok()),
            "--autoplay" => a.autoplay = true,
            "--radio" => a.radio = it.next(),
            // Play an album and open the cover view on it (`--cover-back`: turned over).
            "--cover" => a.cover = it.next(),
            "--cover-back" => a.cover_back = true,
            "--click" => a.click = it.next(),
            "--keywalk" => a.keywalk = it.next().and_then(|v| v.parse().ok()).expect("--keywalk <presses>"),
            "--keywalk-back" => a.keywalk_back = true,
            "--keywalk-key" => a.keywalk_key = it.next(),
            "--click-twice" => a.click_twice = true,
            "--selftest" => a.selftest = true,
            // Checks every generated playlist (writes nothing to the music folder).
            "--mixcheck" => a.mixcheck = true,
            // Checks the queue, autoplay and the bar's title through the real player (plays
            // into the chosen output; writes nothing to the music folder).
            "--playcheck" => a.playcheck = true,
            "--dialog" => a.dialog = it.next(),
            "--reload-after" => a.reload_after_ms = it.next().and_then(|v| v.parse().ok()),
            "--frames" => a.frames = it.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "--unique-as" => a.unique_as = it.next(),
            "--tray" => a.tray = true,
            "--close-after" => a.close_after_ms = it.next().and_then(|v| v.parse().ok()),
            "--welcome" => a.welcome = true,
            "--welcome-step" => {
                a.welcome = true;
                a.welcome_step = it.next().and_then(|v| v.parse().ok()).expect("--welcome-step <2|3>");
            }
            "--welcome-backup" => {
                a.welcome = true;
                a.welcome_backup = Some(it.next().expect("--welcome-backup <zip>").into());
            }
            // Before anything else happens: no window, no folders touched.
            "--version" | "-V" => {
                println!("{}", version::THIS);
                std::process::exit(0);
            }
            other => eprintln!("ignoring unknown argument {other}"),
        }
    }
    a
}

/// `album:12`, `album:Blue` (first title containing it), `tracks`…
fn resolve_page(app: &App, spec: &str) -> Option<Route> {
    let s = app.store();
    let (kind, arg) = spec.split_once(':').unwrap_or((spec, ""));
    let q = search::fold(arg);
    let find = |names: &mut dyn Iterator<Item = (i64, &str)>| -> Option<i64> {
        let mut names: Vec<(i64, &str)> = names.collect();
        if let Ok(id) = arg.parse::<i64>() {
            return names.iter().find(|(i, _)| *i == id).map(|(i, _)| *i);
        }
        names.sort_by_key(|(_, n)| n.len());
        names.iter().find(|(_, n)| search::fold(n).contains(&q)).map(|(i, _)| *i)
    };
    Some(match kind {
        "home" => Route::Home,
        "search" => Route::Search,
        "recents" => Route::Recents,
        "settings" => {
            pages::set_tab(match arg {
                "playback" => 1,
                "library" => 2,
                "analysis" => 3,
                "online" => 4,
                "phone" => 5,
                "backup" => 6,
                _ => 0,
            });
            Route::Settings
        }
        "insights" => {
            pages::insights::set_tab(match arg {
                "listening" => pages::insights::LISTENING,
                "quality" => pages::insights::QUALITY,
                "tidy" => pages::insights::TIDY,
                "replaced" => pages::insights::REPLACED,
                _ => pages::insights::COLLECTION,
            });
            Route::Insights
        }
        "tracks" => Route::Tracks,
        "albums" => Route::Albums,
        "artists" => Route::Artists,
        "genres" => Route::Genres,
        "explore" => Route::Explore,
        "mix" => Route::Mix(arg.to_string()),
        "album" => Route::Album(find(&mut s.albums.iter().filter(|a| !a.tracks.is_empty()).map(|a| (a.id, a.title.as_str())))?),
        "artist" => Route::Artist(find(&mut s.artists.iter().filter(|a| !a.tracks.is_empty()).map(|a| (a.id, a.name.as_str())))?),
        "genre" => Route::Genre(find(&mut s.genres.iter().map(|g| (g.id, g.name.as_str())))?),
        "playlist" => Route::Playlist(find(&mut s.playlists.iter().map(|p| (p.id, p.title.as_str())))?),
        _ => return None,
    })
}

/// `--radio` specs: `track:<title>`, `mood:<id>`, or a page spec (album, artist, genre, playlist).
fn radio_seed(app: &App, spec: &str) -> Option<radio::Seed> {
    use radio::Seed;
    let (kind, arg) = spec.split_once(':')?;
    match kind {
        "track" => {
            let s = app.store();
            let q = search::fold(arg);
            s.tracks.iter().find(|t| search::fold(&t.title).contains(&q)).map(|t| Seed::Tracks(vec![t.id]))
        }
        "mood" => vinile_analysis::Mood::from_id(arg).map(Seed::Mood),
        _ => match resolve_page(app, spec)? {
            Route::Album(i) => Some(Seed::Album(i)),
            Route::Artist(i) => Some(Seed::Artist(i)),
            Route::Genre(i) => Some(Seed::Genre(i)),
            Route::Playlist(i) => Some(Seed::Playlist(i)),
            _ => None,
        },
    }
}

/// When this process started (for timing the start-up in the debug log).
static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn main() -> glib::ExitCode {
    STARTED.get_or_init(std::time::Instant::now);
    gtk::gio::resources_register_include!("vinile.gresource").expect("built-in icons");
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info,symphonia=error,lofty=error".into()))
        .init();
    let args = Rc::new(parse_args());

    // One Vinile at a time: opening it again brings its window back (see `connect_activate`).
    let unique = args.yours() || args.unique_as.is_some();
    let gtk_app = adw::Application::builder()
        .application_id(args.unique_as.as_deref().unwrap_or(APP_ID))
        .flags(if unique { gtk::gio::ApplicationFlags::empty() } else { gtk::gio::ApplicationFlags::NON_UNIQUE })
        .build();

    gtk_app.connect_startup(|_| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        let display = gdk::Display::default().expect("display");
        let css = gtk::CssProvider::new();
        css.connect_parsing_error(|_, section, err| {
            eprintln!("CSS {}: {}", section.to_str(), err);
        });
        css.load_from_string(include_str!("style.css"));
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        // The icons are built into the program (build.rs); GTK also looks under the app's own
        // resource path, but say it, so check and screenshot runs find them the same way.
        gtk::IconTheme::for_display(&display).add_resource_path("/io/github/ahmuro/Vinile/icons");
        gtk::Window::set_default_icon_name(APP_ID);
    });

    let keep: Rc<RefCell<Option<Rc<App>>>> = Rc::new(RefCell::new(None));
    let (a, k) = (args.clone(), keep.clone());
    gtk_app.connect_activate(move |gtk_app| {
        if let Some(app) = k.borrow().as_ref() {
            tracing::info!("started again: showing the window");
            desktop::show(app);
            return;
        }
        // The first-run setup's first step (no app yet).
        if let Some(w) = gtk_app.active_window() {
            w.present();
            return;
        }
        if let Err(e) = start(gtk_app, &a, &k) {
            eprintln!("Vinile could not start: {e:#}");
            gtk_app.quit();
        }
    });
    let k = keep.clone();
    gtk_app.connect_shutdown(move |_| {
        if let Some(app) = k.borrow_mut().take()
            && let Some(p) = app.player.get() {
                p.shutdown();
            }
    });
    // Only after every handler is connected: registering is what emits `startup` (the style
    // sheet, the dark scheme, the icons) in the first Vinile.
    if unique && gtk_app.register(None::<&gtk::gio::Cancellable>).is_ok() && gtk_app.is_remote() {
        eprintln!("Vinile is already running: showing its window.");
        if args.music.is_some() {
            eprintln!("(--music applies when Vinile starts; quit it first to use another folder.)");
        }
    }
    gtk_app.run_with_args::<&str>(&[])
}

/// Open the profile: straight into the app, or through the first-run setup's first step (the
/// app follows in the same window). The app goes into `keep`.
fn start(gtk_app: &adw::Application, a: &Rc<Args>, keep: &Rc<RefCell<Option<Rc<App>>>>) -> anyhow::Result<()> {
    tracing::info!("{}", version::THIS);
    let paths = match &a.data_dir {
        Some(d) => vinile_library::AppPaths::under(d),
        None => {
            let p = vinile_library::AppPaths::standard();
            // Renamed from Sonance (2026-12-12): its folders and keyring entries move over, once.
            // Never for `--data-dir` runs, which share the keyring with this profile.
            for (old, new) in p.move_from_old_name() {
                tracing::info!("moved {} to {}", old.display(), new.display());
            }
            let _ = std::thread::Builder::new().name("vinile-keyring-move".into()).spawn(secrets::move_old_entries);
            p
        }
    };
    let settings_path = paths.config.join("settings.json");
    let mut settings = settings::Settings::load(&settings_path);
    // Checks never go online: whatever the profile says, and whatever a check turns on.
    if a.check() {
        vinile_online::http::go_offline();
        settings.hold_offline();
        tracing::info!("check run: offline (no pictures, lyrics, scrobbles or Now playing sent)");
    }
    let found = a.music.clone().or_else(|| settings.music_dir.clone()).or_else(vinile_library::default_music_dir);
    // The first-run setup: on a fresh profile (no library yet), or one where it was left
    // unfinished. Only for the Vinile you listen with, or a check that asks for it on a
    // scratch profile.
    if a.welcome && a.data_dir.is_none() {
        eprintln!("--welcome needs --data-dir (a scratch profile): ignored");
    }
    let asked = a.welcome && a.data_dir.is_some();
    let fresh = !paths.db().exists();
    let welcome = (a.yours() || asked) && (fresh || settings.welcome_pending);
    if welcome && fresh {
        settings.welcome_pending = true;
        let (g, a2, k) = (gtk_app.clone(), a.clone(), keep.clone());
        let window = welcome::folder_step(gtk_app, a.size, found.clone(), move |window, root, chosen, skipped| {
            let mut settings = settings;
            if chosen {
                settings.music_dir = Some(root.clone());
            }
            settings.welcome_pending = !skipped;
            match open(&g, &a2, paths, settings, settings_path, &root, Some(window), !skipped) {
                Ok(app) => *k.borrow_mut() = Some(app),
                Err(e) => {
                    eprintln!("Vinile could not start: {e:#}");
                    g.quit();
                }
            }
        });
        window.present();
        // Checks: a picture of this step, or straight on to the next.
        if a.welcome_step >= 2 {
            if let Some(b) = welcome_button(&window, "Continue") {
                b.emit_clicked();
            }
        } else if let Some(path) = a.screenshot.clone() {
            let (w, g) = (window.clone(), gtk_app.clone());
            glib::timeout_add_local_once(Duration::from_millis(a.screenshot_delay_ms), move || {
                if let Err(e) = screenshot(&w, &path, false) {
                    eprintln!("screenshot failed: {e}");
                }
                g.quit();
            });
        }
        return Ok(());
    }
    let root = found.ok_or_else(|| anyhow::anyhow!("no music folder (XDG_MUSIC_DIR is not set)"))?;
    *keep.borrow_mut() = Some(open(gtk_app, a, paths, settings, settings_path, &root, None, welcome)?);
    Ok(())
}

/// A button by its label, mapped or not (the window may not be on screen yet).
fn welcome_button(w: &impl IsA<gtk::Widget>, text: &str) -> Option<gtk::Button> {
    let w = w.as_ref();
    if let Some(b) = w.downcast_ref::<gtk::Button>()
        && b.label().as_deref() == Some(text)
    {
        return Some(b.clone());
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        if let Some(found) = welcome_button(&ch, text) {
            return Some(found);
        }
        c = ch.next_sibling();
    }
    None
}

/// Open the library and the app. `window`: the first-run setup's, to carry on in; `welcome`:
/// show its next steps in front of the app.
#[allow(clippy::too_many_arguments)]
fn open(
    gtk_app: &adw::Application,
    a: &Rc<Args>,
    paths: vinile_library::AppPaths,
    settings: settings::Settings,
    settings_path: PathBuf,
    root: &std::path::Path,
    window: Option<adw::ApplicationWindow>,
    welcome: bool,
) -> anyhow::Result<Rc<App>> {
    let (lib, events) = vinile_library::Library::open(root, paths, settings.library_options())?;
    let from_setup = window.is_some();
    let app = App::new(gtk_app, lib, events, settings, settings_path, window);
    // Saved now: the setup's state, and a folder chosen in its first step.
    if from_setup {
        app.save_settings();
    }
    app.desktop.quiet.set(!a.yours());
    app.desktop.tray_in_checks.set(a.tray);
    if let Some((w, h)) = a.size {
        app.window.set_default_size(w, h);
    }
    let output = vinile_playback::output::OutputConfig { target: a.output_target.clone(), node_name: None };
    let player = PlayerUi::start(&app, output)?;
    let _ = app.player.set(player.clone());
    // Developer options that need the library wait for the start-up scan.
    let dev = a.dev();
    // Media keys and the desktop's media controls belong to the Vinile you listen with: a
    // check or a screenshot run doesn't offer itself to them (it would take your keys, and a
    // key meant for your music would land in the middle of a check).
    if !dev && a.output_target.is_none() {
        mpris::start(&player);
    }
    tray::follow_settings(&app);
    app.show_current();
    app.start_library();
    // A check never looks around on the network.
    let config = app.settings_path.parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
    phone::start(&app, &config, a.data_dir.is_none(), !a.check());
    if welcome {
        welcome::attach(&app, a.welcome_step, a.welcome_backup.clone(), !dev);
    }

    let w = Rc::downgrade(&app);
    app.window.connect_close_request(move |_| match w.upgrade() {
        Some(app) => desktop::close_requested(&app),
        None => glib::Propagation::Proceed,
    });
    app.window.present();
    if tracing::enabled!(tracing::Level::DEBUG)
        && let Some(clock) = app.window.frame_clock()
    {
        let id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Default::default();
        let id2 = id.clone();
        let h = clock.connect_after_paint(move |c| {
            let ms = STARTED.get().map(|t| t.elapsed().as_millis()).unwrap_or(0);
            tracing::debug!("first frame {ms} ms after the start");
            if let Some(h) = id2.borrow_mut().take() {
                c.disconnect(h);
            }
        });
        *id.borrow_mut() = Some(h);
    }
    if a.yours() && app.settings.borrow().global_shortcuts {
        desktop::start_shortcuts(&app);
    }
    if a.panel != Panel::None {
        player.set_panel(a.panel);
    }

    // Weekly backups start once the first-run setup is out of the way.
    if !dev && !welcome {
        backup::schedule_auto(&app);
    }
    if dev {
        let (w, a) = (Rc::downgrade(&app), a.clone());
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(app) = w.upgrade() else { return glib::ControlFlow::Break };
            if app.scanning.get() {
                return glib::ControlFlow::Continue;
            }
            after_scan(&app, &a);
            glib::ControlFlow::Break
        });
    }
    Ok(app)
}

fn after_scan(app: &Rc<App>, a: &Args) {
    if a.playcheck {
        let ok = selftest::play_checks(app);
        println!("PLAYCHECK {}", if ok { "PASSED" } else { "FAILED" });
        app.gtk_app.quit();
        return;
    }
    if a.mixcheck {
        let ok = selftest::mix_quality(app);
        println!("MIXCHECK {}", if ok { "PASSED" } else { "FAILED" });
        app.gtk_app.quit();
        return;
    }
    if a.selftest {
        // Never on the real library: it writes playlists.
        let real = vinile_library::default_music_dir().and_then(|d| d.canonicalize().ok());
        if a.music.is_none() || real.as_deref() == Some(app.lib.root()) {
            eprintln!("--selftest needs an explicit --music folder that is not your music library");
        } else {
            let ok = selftest::run(app);
            println!("SELFTEST {}", if ok { "PASSED" } else { "FAILED" });
        }
        app.gtk_app.quit();
        return;
    }
    if let Some(q) = &a.search {
        pages::set_search(q);
        app.go(Route::Search);
    } else if let Some(spec) = &a.page {
        if a.frames > 0
            && a.reload_after_ms.is_none()
            && let Some(path) = &a.screenshot
        {
            capture_frames(app, path.clone(), a.frames);
        }
        match resolve_page(app, spec) {
            Some(r) => app.go(r),
            None => eprintln!("no page matches {spec:?}"),
        }
    }
    if let Some(v) = a.scroll {
        let w = Rc::downgrade(app);
        glib::timeout_add_local_once(Duration::from_millis(300), move || {
            if let Some(app) = w.upgrade() {
                app.scroll_to(v);
            }
        });
    }
    if a.autoplay {
        let s = app.store();
        if let Some(p) = s.playlists.first() {
            app.play(&format!("playlist:{}", p.id), &p.tracks(), 0, false);
        } else if !s.tracks.is_empty() {
            app.play("library:tracks", &(0..s.tracks.len()).collect::<Vec<_>>(), 0, false);
        }
    }
    if let Some(label) = a.click.clone() {
        let (w, times) = (Rc::downgrade(app), if a.click_twice { 2 } else { 1 });
        let left = std::cell::Cell::new(times);
        glib::timeout_add_local(Duration::from_millis(800), move || {
            let Some(app) = w.upgrade() else { return glib::ControlFlow::Break };
            let root = app.window.upcast_ref();
            match (find_button(root, &label), find_switch(root, &label)) {
                (Some(b), _) => b.emit_clicked(),
                (None, Some(s)) => s.set_active(!s.is_active()),
                (None, None) => eprintln!("no button or switch labelled {label:?}"),
            }
            left.set(left.get() - 1);
            if left.get() == 0 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
        });
    }
    if a.keywalk > 0 || a.keywalk_key.is_some() {
        // `--keywalk-key Up`, or a sequence: `Tab*24,Down*30,Up*35`.
        let keys: Vec<gtk::gdk::Key> = match &a.keywalk_key {
            Some(spec) => spec
                .split(',')
                .flat_map(|part| {
                    let (name, times) = part.split_once('*').unwrap_or((part, ""));
                    let key = gtk::gdk::Key::from_name(name.trim()).unwrap_or_else(|| panic!("--keywalk-key: no key called {name:?}"));
                    let times = if times.is_empty() { a.keywalk } else { times.trim().parse().expect("--keywalk-key: Key*count") };
                    std::iter::repeat_n(key, times)
                })
                .collect(),
            None => vec![if a.keywalk_back { gtk::gdk::Key::ISO_Left_Tab } else { gtk::gdk::Key::Tab }; a.keywalk],
        };
        let w = Rc::downgrade(app);
        glib::timeout_add_local_once(Duration::from_millis(1000), move || {
            if let Some(app) = w.upgrade() {
                keywalk(&app, keys);
            }
        });
    }
    if let Some(spec) = a.cover.clone() {
        match resolve_page(app, &format!("album:{spec}")) {
            Some(Route::Album(id)) => {
                let tracks = { let s = app.store(); s.album_ix.get(&id).map(|&x| s.albums[x].tracks.clone()).unwrap_or_default() };
                app.play(&format!("album:{id}"), &tracks, 0, false);
                let (w, back) = (Rc::downgrade(app), a.cover_back);
                glib::timeout_add_local_once(Duration::from_millis(500), move || {
                    if let Some(app) = w.upgrade() {
                        coverview::open(&app);
                        if back {
                            coverview::flip();
                        }
                    }
                });
            }
            _ => eprintln!("no album matches {spec:?}"),
        }
    }
    if let Some(spec) = a.radio.clone() {
        // The analysis snapshot is read on its own thread: wait for it (up to 5 s).
        let w = Rc::downgrade(app);
        let mut tries = 0;
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(app) = w.upgrade() else { return glib::ControlFlow::Break };
            tries += 1;
            if !app.radio_available() && tries < 50 {
                return glib::ControlFlow::Continue;
            }
            match radio_seed(&app, &spec) {
                Some(seed) => app.start_radio(seed),
                None => eprintln!("no radio matches {spec:?}"),
            }
            glib::ControlFlow::Break
        });
    }
    if let Some(ms) = a.close_after_ms {
        let w = Rc::downgrade(app);
        glib::timeout_add_local_once(Duration::from_millis(ms), move || {
            if let Some(app) = w.upgrade() {
                app.window.close();
            }
        });
    }
    if let Some(ms) = a.reload_after_ms {
        let w = Rc::downgrade(app);
        // With --frames, the frames after the reload are the ones saved.
        let frames = a.screenshot.clone().filter(|_| a.frames > 0).map(|p| (p, a.frames));
        glib::timeout_add_local_once(Duration::from_millis(ms), move || {
            if let Some(app) = w.upgrade() {
                if let Some((p, n)) = frames {
                    capture_frames(&app, p, n);
                }
                app.reload();
            }
        });
    }
    match a.dialog.as_deref() {
        Some("new-playlist") => dialogs::new_playlist(app, Vec::new()),
        Some("delete-playlist") => {
            if let Some(p) = app.store().playlists.first() {
                dialogs::delete_playlist(app, p.id);
            }
        }
        // Two tracks the first playlist has and one it hasn't (nothing is added before the answer).
        Some("already-there") => {
            let s = app.store();
            let Some(p) = s.playlists.first() else { return };
            let has: Vec<i64> = p.entries.iter().filter_map(|e| e.track).map(|t| s.tracks[t].id).collect();
            let other = s.tracks.iter().map(|t| t.id).find(|id| !has.contains(id));
            let (pid, ids) = (p.id, has.iter().take(2).copied().chain(other).collect::<Vec<_>>());
            drop(s);
            app.add_ids_to_playlist(pid, &ids, None);
        }
        // The card dialog of the last 30 days.
        Some("card") => {
            let now = pages::listening::now_ms();
            let stats = app.lib.reader().and_then(|c| vinile_library::listening::compute(&c, now, &[vinile_library::listening::Range::Days30]));
            if let Ok(s) = stats {
                recap::open(app, &s.0[0]);
            }
        }
        _ => {}
    }
    // A track menu (developer option `--dialog menu`): screenshotted on its own.
    // (`--dialog menu-sub` opens its "Add to playlist" page.)
    let menu: Option<gtk::PopoverMenu> = matches!(a.dialog.as_deref(), Some("menu" | "menu-sub")).then(|| {
        // A row of the first playlist, so the menu has every item (Remove from playlist too).
        let store = app.store();
        let sec = match store.playlists.iter().find(|p| p.entries.iter().any(|e| e.track.is_some())) {
            Some(p) => {
                let (e, en) = p.entries.iter().enumerate().find(|(_, e)| e.track.is_some()).unwrap();
                let row = crate::table::Row { track: en.track, entry: Some(e), location: en.location.clone() };
                let (ctx, id) = (format!("playlist:{}", p.id), p.id);
                drop(store);
                crate::table::Section::new(app, ctx, vec![row], true, Some(id))
            }
            None => {
                drop(store);
                crate::table::Section::from_tracks(app, "dev", &[0], true)
            }
        };
        let anchor = app.window.content().unwrap();
        let m = menu::track_menu(app, &[(sec, 0)], &anchor, Some((480.0, 160.0)));
        if a.dialog.as_deref() == Some("menu-sub") {
            let m2 = m.clone();
            glib::timeout_add_local_once(Duration::from_millis(400), move || {
                if let Some(b) = find_model_button(m2.upcast_ref(), "Add to playlist") {
                    b.activate();
                }
            });
        }
        m
    });
    // `--click <label> --dialog popover-sub`: open "Add to playlist" in the menu that click
    // opened, and print where the menus are before and after (a menu must not move).
    if a.dialog.as_deref() == Some("popover-sub") && a.screenshot_delay_ms > 600 {
        let w = Rc::downgrade(app);
        glib::timeout_add_local_once(Duration::from_millis(a.screenshot_delay_ms - 600), move || {
            let Some(app) = w.upgrade() else { return };
            let Some(p) = app.window.content().and_then(|c| open_popover(&c)) else { return eprintln!("no open menu") };
            let at = |w: &gtk::Widget| {
                use gtk::gdk::prelude::PopupExt;
                w.native().and_then(|n| n.surface()).and_downcast::<gdk::Popup>().map(|s| (s.position_x(), s.position_y(), w.width(), w.height()))
            };
            println!("menu before: {:?}", at(&p));
            if let Some(b) = find_model_button(&p, "Add to playlist") {
                b.activate();
            }
            glib::timeout_add_local_once(Duration::from_millis(400), move || {
                println!("menu after: {:?}", at(&p));
                let sub = p.first_child().and_then(|c| open_popover(&c));
                println!("submenu: {:?}", sub.as_ref().and_then(at));
            });
        });
    }
    let whole = a.dialog.is_some();
    let a_dialog = a.dialog.clone();
    if let Some(path) = a.screenshot.clone() {
        let w = Rc::downgrade(app);
        glib::timeout_add_local_once(Duration::from_millis(a.screenshot_delay_ms), move || {
            let Some(app) = w.upgrade() else { return };
            if std::env::var("VINILE_DUMP").is_ok()
                && let Some(c) = app.window.content() {
                    dump_wide(&c, 0, 800);
                }
            // `--dialog popover`: whatever menu is open (one opened with `--click`).
            let open = matches!(a_dialog.as_deref(), Some("popover" | "popover-sub")).then(|| app.window.content().and_then(|c| open_popover(&c))).flatten();
            if a_dialog.as_deref() == Some("popover-sub")
                && let Some(sub) = open.as_ref().and_then(|p| p.first_child()).and_then(|c| open_popover(&c))
            {
                let sp = path.with_file_name(format!("{}-sub.png", path.file_stem().unwrap_or_default().to_string_lossy()));
                if let Err(e) = snapshot_widget(&sub, &app.window, &sp) {
                    eprintln!("submenu screenshot failed: {e}");
                }
            }
            // `--dialog menu-sub`: the submenu opens beside the menu, in its own popover.
            if a_dialog.as_deref() == Some("menu-sub")
                && let Some(sub) = menu.as_ref().and_then(|m| m.first_child()).and_then(|c| open_popover(&c))
            {
                let sp = path.with_file_name(format!("{}-sub.png", path.file_stem().unwrap_or_default().to_string_lossy()));
                if let Err(e) = snapshot_widget(&sub, &app.window, &sp) {
                    eprintln!("submenu screenshot failed: {e}");
                }
            }
            let r = match (&menu, open) {
                (Some(m), _) => snapshot_widget(m.upcast_ref(), &app.window, &path),
                (None, Some(p)) => snapshot_widget(&p, &app.window, &path),
                (None, None) => screenshot(&app.window, &path, whole),
            };
            if let Err(e) = r {
                eprintln!("screenshot failed: {e}");
            }
            app.gtk_app.quit();
        });
    }
}

/// The popover menu that is open somewhere under `w` (a popover is a child of its anchor).
fn open_popover(w: &gtk::Widget) -> Option<gtk::Widget> {
    if w.is::<gtk::PopoverMenu>() && w.is_visible() {
        return Some(w.clone());
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        if let Some(p) = open_popover(&ch) {
            return Some(p);
        }
        c = ch.next_sibling();
    }
    None
}

/// Render the window's content (without the compositor shadow) to a PNG.
pub(crate) fn screenshot(window: &adw::ApplicationWindow, path: &std::path::Path, with_dialogs: bool) -> anyhow::Result<()> {
    // The window's own child also holds dialogs (they are drawn inside the window).
    let content = if with_dialogs { gtk::prelude::GtkWindowExt::child(window) } else { window.content() }
        .ok_or_else(|| anyhow::anyhow!("no content"))?;
    let (w, h) = (content.width() as f32, content.height() as f32);
    let scale = window.scale_factor() as f32;
    let paintable = gtk::WidgetPaintable::new(Some(&content));
    let snapshot = gtk::Snapshot::new();
    snapshot.scale(scale, scale);
    paintable.snapshot(&snapshot, w as f64, h as f64);
    let node = snapshot
        .to_node()
        .ok_or_else(|| anyhow::anyhow!("empty snapshot ({w}×{h}, mapped {}, visible {})", content.is_mapped(), content.is_visible()))?;
    let renderer = window.renderer().ok_or_else(|| anyhow::anyhow!("no renderer"))?;
    let texture = renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, w * scale, h * scale)));
    texture.save_to_png(path)?;
    println!("saved {} ({}×{} @{}x)", path.display(), w, h, scale);
    Ok(())
}

/// The menu item (a `modelbutton`) with this label.
/// A mapped button (or toggle button) whose label is `text`.
pub(crate) fn find_button(w: &gtk::Widget, text: &str) -> Option<gtk::Button> {
    if let Some(b) = w.downcast_ref::<gtk::Button>()
        && b.is_mapped()
        && (b.label().as_deref() == Some(text) || b.tooltip_text().as_deref() == Some(text))
    {
        return Some(b.clone());
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        if let Some(found) = find_button(&ch, text) {
            return Some(found);
        }
        c = ch.next_sibling();
    }
    None
}

/// The switch of a settings row with this title.
fn find_switch(w: &gtk::Widget, title: &str) -> Option<adw::SwitchRow> {
    if let Some(s) = w.downcast_ref::<adw::SwitchRow>()
        && s.is_mapped()
        && s.title() == title
    {
        return Some(s.clone());
    }
    std::iter::successors(w.first_child(), |c| c.next_sibling()).find_map(|c| find_switch(&c, title))
}

fn find_model_button(w: &gtk::Widget, text: &str) -> Option<gtk::Widget> {
    if w.css_name() == "modelbutton" && !w.has_css_class("title") && w.property::<Option<String>>("text").as_deref() == Some(text) {
        return Some(w.clone());
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        if let Some(found) = find_model_button(&ch, text) {
            return Some(found);
        }
        c = ch.next_sibling();
    }
    None
}

/// Tab `n` times from where the focus is, as the Tab key does, printing each stop: the order,
/// and what a stop is (a widget with nothing to show for itself is a problem). One press every
/// few frames, so the list lays out and scrolls between presses as it does for a person.
fn keywalk(app: &Rc<App>, keys: Vec<gtk::gdk::Key>) {
    let n = keys.len();
    fn describe(win: &gtk::Widget, w: &gtk::Widget) -> String {
        let mut text = String::new();
        // The first label inside (a button's or a row's text).
        let mut stack = vec![w.clone()];
        while let Some(x) = stack.pop() {
            if let Some(l) = x.downcast_ref::<gtk::Label>()
                && !l.text().is_empty()
            {
                text = l.text().chars().take(40).collect();
                break;
            }
            let mut ch = x.last_child();
            while let Some(k) = ch {
                ch = k.prev_sibling();
                stack.push(k);
            }
        }
        let mut path = Vec::new();
        let mut c = Some(w.clone());
        while let Some(x) = c {
            if x.css_classes().iter().any(|k| k.starts_with("sn-")) {
                path.push(x.css_classes().iter().filter(|k| k.starts_with("sn-")).map(|k| k.to_string()).collect::<Vec<_>>().join("."));
                if path.len() == 2 {
                    break;
                }
            }
            c = x.parent();
        }
        let b = w.compute_bounds(win).map(|r| format!("{:.0}x{:.0} at {:.0},{:.0}", r.width(), r.height(), r.x(), r.y())).unwrap_or_default();
        format!("{} [{}] tip={:?} text={:?} {b}", w.type_().name(), path.join(" < "), w.tooltip_text().map(|t| t.to_string()).unwrap_or_default(), text)
    }
    app.window.set_focus_visible(true);
    let win: gtk::Widget = app.window.clone().upcast();
    match gtk::prelude::GtkWindowExt::focus(&app.window) {
        Some(f) => println!("keywalk start: {}", describe(&win, &f)),
        None => println!("keywalk start: nothing focused"),
    }
    // A check window opened in the background isn't the active one, and GTK draws the focus
    // only in that: mark the focus (and what holds it) as an active window would, for
    // screenshots of the focus rings.
    let marked: RefCell<Vec<(gtk::Widget, gtk::StateFlags)>> = RefCell::new(Vec::new());
    let mark = move |f: Option<gtk::Widget>| {
        for (w, s) in marked.borrow_mut().drain(..) {
            w.unset_state_flags(s);
        }
        let Some(f) = f else { return };
        let own = gtk::StateFlags::FOCUSED | gtk::StateFlags::FOCUS_VISIBLE | gtk::StateFlags::FOCUS_WITHIN;
        f.set_state_flags(own, false);
        marked.borrow_mut().push((f.clone(), own));
        let mut p = f.parent();
        while let Some(w) = p {
            let s = gtk::StateFlags::FOCUS_WITHIN | gtk::StateFlags::FOCUS_VISIBLE;
            w.set_state_flags(s, false);
            p = w.parent();
            marked.borrow_mut().push((w, s));
        }
    };
    let mark = Rc::new(mark);
    let w = Rc::downgrade(app);
    let i = std::cell::Cell::new(0);
    glib::timeout_add_local(Duration::from_millis(40), move || {
        let Some(app) = w.upgrade() else { return glib::ControlFlow::Break };
        i.set(i.get() + 1);
        let i = i.get();
        mark(None);
        crate::a11y::press_key(&app, keys[i - 1]);
        // Where the focus ends up, once the list has scrolled to it (a frame or two later).
        let (w, win, mark) = (Rc::downgrade(&app), win.clone(), mark.clone());
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            let Some(app) = w.upgrade() else { return };
            let focus = gtk::prelude::GtkWindowExt::focus(&app.window);
            let scroll = app.page_list().map(|pl| format!(" scroll={:.0}", pl.scroller.vadjustment().value())).unwrap_or_default();
            match &focus {
                Some(f) => println!("keywalk {i:3}: {}{scroll}", describe(&win, f)),
                None => println!("keywalk {i:3}: nothing{scroll}"),
            }
            if !app.window.is_active() {
                mark(focus);
            }
        });
        if i >= n { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
    });
}

/// Save the next `n` painted frames (to see blank or half-built frames while a page opens).
fn capture_frames(app: &Rc<App>, path: PathBuf, n: usize) {
    let Some(clock) = app.window.frame_clock() else { return };
    let (w, count, t0) = (app.window.downgrade(), Rc::new(std::cell::Cell::new(0usize)), std::time::Instant::now());
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    clock.connect_after_paint(move |_| {
        let k = count.get();
        let Some(win) = w.upgrade().filter(|_| k < n) else { return };
        count.set(k + 1);
        let p = path.with_file_name(format!("{stem}-f{k}.png"));
        println!("frame {k} at {} ms", t0.elapsed().as_millis());
        if let Err(e) = screenshot(&win, &p, false) {
            eprintln!("frame {k}: {e}");
        }
    });
}

/// Render one widget (a popover) to a PNG.
fn snapshot_widget(w: &gtk::Widget, window: &adw::ApplicationWindow, path: &std::path::Path) -> anyhow::Result<()> {
    let (wd, ht) = (w.width() as f32, w.height() as f32);
    let scale = window.scale_factor() as f32;
    let paintable = gtk::WidgetPaintable::new(Some(w));
    let snapshot = gtk::Snapshot::new();
    snapshot.scale(scale, scale);
    paintable.snapshot(&snapshot, wd as f64, ht as f64);
    let node = snapshot.to_node().ok_or_else(|| anyhow::anyhow!("empty snapshot"))?;
    let native = w.native().ok_or_else(|| anyhow::anyhow!("not shown"))?;
    let renderer = native.renderer().ok_or_else(|| anyhow::anyhow!("no renderer"))?;
    let texture = renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, wd * scale, ht * scale)));
    let png = texture.save_to_png_bytes();
    if png.is_empty() {
        anyhow::bail!("the menu rendered to an empty image ({}×{} texture)", texture.width(), texture.height());
    }
    std::fs::write(path, &png)?;
    println!("saved {} ({}×{})", path.display(), wd, ht);
    Ok(())
}

/// Developer aid: print the widgets whose minimum width is at least `min` (what stops the window
/// from shrinking).
fn dump_wide(w: &gtk::Widget, depth: usize, min: i32) {
    let (m, n, _, _) = w.measure(gtk::Orientation::Horizontal, -1);
    if m < min {
        return;
    }
    let classes = w.css_classes().iter().map(|c| c.to_string()).collect::<Vec<_>>().join(".");
    println!("{:indent$}{} .{} min={} nat={} alloc={}", "", w.type_().name(), classes, m, n, w.width(), indent = depth * 2);
    let mut c = w.first_child();
    while let Some(child) = c {
        dump_wide(&child, depth + 1, min);
        c = child.next_sibling();
    }
}
