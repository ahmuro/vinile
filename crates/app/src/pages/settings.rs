//! Settings: General (rows, columns, Discovery, shortcuts, which version this is), Playback (device, bit-perfect,
//! ReplayGain, Autoplay), Library (folder, scan, ignore patterns, playlists), Analysis
//! (`settings_analysis`), Online, Phone (`settings_phone`), and Backup (`settings_backup`).

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use vinile_playback::engine::{Fidelity, khz};

use crate::app::{App, Page};
use crate::nav::Route;
use crate::online::{ScrobbleJob, ScrobbleState, Service};
use crate::settings::ReplayGain;
use crate::widgets::{fmt_count, label};

thread_local! {
    static TAB: Cell<usize> = const { Cell::new(0) };
}

pub fn build(app: &Rc<App>) -> Page {
    crate::pages::tabbed::build(
        app,
        crate::pages::tabbed::Spec {
            route: Route::Settings,
            title: "Settings",
            meta: "Vinile never changes your music files; only playlists are written in the music folder.",
            tabs: &["General", "Playback", "Library", "Analysis", "Online", "Phone", "Backup"],
            current: TAB.with(Cell::get).min(6),
        },
        |i| TAB.with(|t| t.set(i)),
        |app, _, i| match i {
            1 => playback(app),
            2 => library(app),
            3 => crate::pages::settings_analysis::analysis(app),
            4 => online(app),
            PHONE => crate::pages::settings_phone::phone_tab(app),
            6 => crate::pages::settings_backup::backup_tab(app),
            _ => general(app),
        },
    )
}

pub(super) fn body() -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 24);
    b.add_css_class("sn-settings");
    b.set_size_request(-1, -1);
    b
}

pub(super) fn group(title: &str, desc: Option<&str>) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::new();
    g.set_title(title);
    if let Some(d) = desc {
        g.set_description(Some(d));
    }
    g
}

pub(super) fn switch_row(title: &str, subtitle: &str, on: bool, f: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let r = adw::SwitchRow::new();
    r.set_title(title);
    if !subtitle.is_empty() {
        r.set_subtitle(subtitle);
    }
    r.set_active(on);
    r.connect_active_notify(move |r| f(r.is_active()));
    r
}

/// A list of choices, each one a value of a setting.
fn choice_row<T: Copy + PartialEq + 'static>(title: &str, subtitle: &str, choices: &[(&str, T)], now: T, f: impl Fn(T) + 'static) -> adw::ComboRow {
    let row = adw::ComboRow::new();
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_model(Some(&gtk::StringList::new(&choices.iter().map(|c| c.0).collect::<Vec<_>>())));
    row.set_selected(choices.iter().position(|c| c.1 == now).unwrap_or(0) as u32);
    let values: Vec<T> = choices.iter().map(|c| c.1).collect();
    row.connect_selected_notify(move |r| {
        if let Some(v) = values.get(r.selected() as usize) {
            f(*v);
        }
    });
    row
}

/// The accent colour, the page headers and the background.
fn appearance(app: &Rc<App>, s: &crate::settings::Settings) -> adw::PreferencesGroup {
    use crate::settings::{AccentFrom, Background, HeaderTint};
    let g = group("Appearance", None);
    let change = {
        let a = Rc::downgrade(app);
        move |set: &dyn Fn(&mut crate::settings::Settings)| {
            if let Some(app) = a.upgrade() {
                set(&mut app.settings.borrow_mut());
                app.save_settings();
                app.apply_theme();
            }
        }
    };
    let colours = accent_colours(app, s, change.clone());
    colours.set_visible(s.accent_from == AccentFrom::Chosen);
    let desktop = if crate::theme::desktop_accent().is_some() { "" } else { ". This desktop doesn't share its accent colour: Vinile's blue stands in for it" };
    let (c, shown) = (change.clone(), colours.clone());
    g.add(&choice_row(
        "Accent colour",
        &format!("Play buttons, the playing track, likes and switches{desktop}"),
        &[("From the artwork", AccentFrom::Artwork), ("From the desktop", AccentFrom::Desktop), ("My own", AccentFrom::Chosen)],
        s.accent_from,
        move |v| {
            shown.set_visible(v == AccentFrom::Chosen);
            c(&|s| s.accent_from = v);
        },
    ));
    g.add(&colours);
    let c = change.clone();
    g.add(&choice_row(
        "Page headers",
        "The colour behind a page's title, and a hint of it in the player bar",
        &[("From the artwork", HeaderTint::Artwork), ("Accent colour", HeaderTint::Accent), ("Neutral", HeaderTint::Neutral)],
        s.header_tint,
        move |v| c(&|s| s.header_tint = v),
    ));
    g.add(&choice_row(
        "Background",
        "Pure black turns pixels off on an OLED screen",
        &[("Near-black", Background::NearBlack), ("Pure black", Background::Black), ("Dark grey", Background::Grey)],
        s.background,
        move |v| change(&|s| s.background = v),
    ));
    g
}

/// The colours to pick an accent from, and a button for any other.
fn accent_colours(app: &Rc<App>, s: &crate::settings::Settings, change: impl Fn(&dyn Fn(&mut crate::settings::Settings)) + Clone + 'static) -> adw::PreferencesRow {
    use crate::palette::{Palette, accent_of};
    use crate::theme::{PRESETS, from_rgba, parse_hex, to_rgba};
    let row = adw::PreferencesRow::new();
    row.set_title("Your accent colour");
    row.set_activatable(false);
    let wrap = adw::WrapBox::new();
    wrap.add_css_class("sn-swatches");
    wrap.set_child_spacing(12);
    wrap.set_line_spacing(12);
    let now = parse_hex(&s.accent_color).unwrap_or(PRESETS[0].1);
    let other = gtk::ColorDialogButton::new(Some(gtk::ColorDialog::builder().title("Accent colour").modal(true).with_alpha(false).build()));
    other.set_rgba(&to_rgba(now));
    other.set_valign(gtk::Align::Center);
    other.set_tooltip_text(Some("Another colour (its lightness is adjusted, so text on it stays readable)"));
    crate::a11y::name(&other, "Another colour");
    let swatches: Rc<Vec<gtk::ToggleButton>> = Rc::new(
        PRESETS
            .iter()
            .map(|&(name, c)| {
                let b = gtk::ToggleButton::new();
                b.add_css_class("sn-swatch");
                b.add_css_class(&app.palettes.class_for(&Palette { tint: accent_of(c), accent: accent_of(c) }));
                b.set_valign(gtk::Align::Center);
                b.set_tooltip_text(Some(name));
                crate::a11y::name(&b, name);
                b.set_active(c == now);
                b
            })
            .collect(),
    );
    for (i, b) in swatches.iter().enumerate() {
        let (all, other) = (swatches.iter().map(|b| b.downgrade()).collect::<Vec<_>>(), other.downgrade());
        // (The button's own change saves it, below.)
        b.connect_clicked(move |_| {
            for (k, b) in all.iter().enumerate() {
                if let Some(b) = b.upgrade() {
                    b.set_active(k == i);
                }
            }
            if let Some(o) = other.upgrade() {
                o.set_rgba(&to_rgba(PRESETS[i].1));
            }
        });
        wrap.append(b);
    }
    other.connect_rgba_notify(move |o| {
        let c = from_rgba(&o.rgba());
        for (b, p) in swatches.iter().zip(PRESETS) {
            b.set_active(p.1 == c);
        }
        change(&|s| s.accent_color = Palette::hex(c));
    });
    wrap.append(&other);
    row.set_child(Some(&wrap));
    row
}

fn general(app: &Rc<App>) -> gtk::Widget {
    let b = body();
    let s = app.settings.borrow().clone();
    b.append(&appearance(app, &s));
    let g = group("Track lists", None);
    let a = Rc::downgrade(app);
    g.add(&switch_row("Compact rows", "Fit more tracks on screen (40 px rows instead of 48 px)", s.compact_rows, move |on| {
        if let Some(app) = a.upgrade() {
            app.settings.borrow_mut().compact_rows = on;
            app.save_settings();
            app.apply_compact();
        }
    }));
    b.append(&g);

    let g = group("Extra columns", Some("Shown in every track list. Right-click a list header to change them there too."));
    type Get = fn(&mut crate::settings::Columns) -> &mut bool;
    let cols: [(&str, &str, Get); 4] = [
        ("Plays", "How many times you played the track", |c| &mut c.plays),
        ("Last played", "When you last played it", |c| &mut c.last_played),
        ("Date added", "When the file appeared in your music folder", |c| &mut c.added),
        ("Quality", "Codec, bit depth and sample rate", |c| &mut c.quality),
    ];
    for (title, sub, get) in cols {
        let a = Rc::downgrade(app);
        let mut c = s.columns;
        let on = *get(&mut c);
        g.add(&switch_row(title, sub, on, move |on| {
            if let Some(app) = a.upgrade() {
                *get(&mut app.settings.borrow_mut().columns) = on;
                app.save_settings();
            }
        }));
    }
    b.append(&g);

    let g = group("Explore", Some("Mixes made from your library: daily mixes, moods, genres and decades are new every day."));
    let row = adw::ComboRow::new();
    row.set_title("New Discovery mix");
    row.set_subtitle("Tracks you haven't played yet");
    row.set_model(Some(&gtk::StringList::new(&["Every Monday", "Every day"])));
    row.set_selected(if s.discovery_daily { 1 } else { 0 });
    let a = Rc::downgrade(app);
    row.connect_selected_notify(move |r| {
        if let Some(app) = a.upgrade() {
            app.settings.borrow_mut().discovery_daily = r.selected() == 1;
            app.save_settings();
        }
    });
    g.add(&row);
    b.append(&g);

    let g = group("Desktop", None);
    let a = Rc::downgrade(app);
    g.add(&switch_row(
        "Keep playing when the window is closed",
        "Open Vinile again, or use the desktop's media controls, to bring the window back. Vinile quits when the queue ends",
        s.keep_playing_on_close,
        move |on| {
            if let Some(app) = a.upgrade() {
                app.settings.borrow_mut().keep_playing_on_close = on;
                app.save_settings();
                crate::tray::follow_settings(&app);
                general_changed(&app);
            }
        },
    ));
    let a = Rc::downgrade(app);
    let what = "While it shows, closing the window never quits Vinile, also when paused: quit from the icon's menu";
    // (Its state is known only while it is on.)
    let missing = s.keep_playing_on_close && s.tray_icon && !crate::tray::shown(app);
    let tray = switch_row(
        "Show an icon in the tray",
        if missing { "Your desktop shows no tray icons now (GNOME needs the AppIndicator extension)" } else { what },
        s.tray_icon,
        move |on| {
            if let Some(app) = a.upgrade() {
                app.settings.borrow_mut().tray_icon = on;
                app.save_settings();
                crate::tray::follow_settings(&app);
                general_changed(&app);
            }
        },
    );
    tray.set_sensitive(s.keep_playing_on_close);
    g.add(&tray);
    let a = Rc::downgrade(app);
    g.add(&switch_row("Notify when the track changes", "While Vinile's window isn't in front", s.notify_track_change, move |on| {
        if let Some(app) = a.upgrade() {
            app.settings.borrow_mut().notify_track_change = on;
            app.save_settings();
        }
    }));
    b.append(&g);

    let g = group("Keyboard", None);
    let r = adw::ButtonRow::new();
    r.set_title("Keyboard shortcuts");
    r.set_end_icon_name(Some("go-next-symbolic"));
    let a = Rc::downgrade(app);
    r.connect_activated(move |_| {
        if let Some(app) = a.upgrade() {
            app.player().shortcuts_dialog();
        }
    });
    g.add(&r);
    b.append(&g);
    b.append(&global_shortcuts(app, s.global_shortcuts));
    b.append(&about(app));
    b.upcast()
}

/// Which version is installed, and a button to copy it (for a bug report).
fn about(app: &Rc<App>) -> adw::PreferencesGroup {
    use crate::version::THIS;
    let g = group("About", None);
    let r = adw::ActionRow::new();
    r.set_title(&format!("Vinile {}", THIS.version));
    r.set_subtitle(&THIS.commit().map_or("Built from source without its commit's details".into(), |c| format!("Commit {c}")));
    let copy = button("Copy", "");
    copy.set_tooltip_text(Some("Copy the version"));
    let a = Rc::downgrade(app);
    copy.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.window.clipboard().set_text(&THIS.to_string());
            app.toast("Version copied");
        }
    });
    r.add_suffix(&copy);
    g.add(&r);
    g
}

/// Shortcuts in any app: the switch, then what the desktop said.
fn global_shortcuts(app: &Rc<App>, on: bool) -> adw::PreferencesGroup {
    use crate::desktop::ShortcutState;
    let g = group(
        "Shortcuts in any app",
        Some("Play or pause, skip, like and bring Vinile back while another app is in front. Your desktop asks you to confirm the keys, and keeps them."),
    );
    let a = Rc::downgrade(app);
    g.add(&switch_row("Use shortcuts in any app", "", on, move |on| {
        let Some(app) = a.upgrade() else { return };
        app.settings.borrow_mut().global_shortcuts = on;
        app.save_settings();
        if on {
            crate::desktop::start_shortcuts(&app);
        } else {
            crate::desktop::stop_shortcuts(&app);
        }
        general_changed(&app);
    }));
    if !on {
        return g;
    }
    let state = app.desktop.shortcuts.borrow().clone();
    match state {
        ShortcutState::Off => {}
        ShortcutState::Starting => {
            let r = adw::ActionRow::new();
            r.set_title("Waiting for your desktop");
            r.set_subtitle("It may be asking you to confirm the keys");
            g.add(&r);
        }
        ShortcutState::Failed(why) => {
            let r = adw::ActionRow::new();
            r.set_title("Not available");
            r.set_subtitle(&glib_escape(&why));
            let again = button("Try again", "");
            let a = Rc::downgrade(app);
            again.connect_clicked(move |_| {
                if let Some(app) = a.upgrade() {
                    crate::desktop::start_shortcuts(&app);
                    general_changed(&app);
                }
            });
            r.add_suffix(&again);
            g.add(&r);
        }
        ShortcutState::On { keys, can_configure } => {
            for (id, what, _) in crate::shortcuts::SHORTCUTS {
                let r = adw::ActionRow::new();
                r.set_title(what);
                let k = keys.iter().find(|(i, _)| i == id).map(|(_, k)| k.as_str()).unwrap_or("");
                r.set_subtitle(&glib_escape(if k.is_empty() { "No keys" } else { k }));
                g.add(&r);
            }
            if can_configure {
                let r = adw::ButtonRow::new();
                r.set_title("Change the keys");
                r.set_end_icon_name(Some("go-next-symbolic"));
                let a = Rc::downgrade(app);
                r.connect_activated(move |_| {
                    if let Some(app) = a.upgrade() {
                        crate::desktop::configure_shortcuts(&app);
                    }
                });
                g.add(&r);
            }
        }
    }
    g
}

fn playback(app: &Rc<App>) -> gtk::Widget {
    let b = body();
    let s = app.settings.borrow().clone();

    let g = group("Output", Some("Vinile plays to one device at a time and controls that device's own volume."));
    let devices = app.devices.borrow().clone();
    let mut names = vec!["System default".to_string()];
    names.extend(devices.iter().map(|d| d.description.clone()));
    let model = gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let row = adw::ComboRow::new();
    row.set_title("Device");
    row.set_model(Some(&model));
    let selected = s.output_device.as_ref().and_then(|n| devices.iter().position(|d| &d.name == n)).map(|i| i + 1).unwrap_or(0);
    row.set_selected(selected as u32);
    if s.output_device.is_some() && selected == 0 {
        row.set_subtitle("The chosen device is not connected: playing to the system default");
    }
    let a = Rc::downgrade(app);
    row.connect_selected_notify(move |r| {
        let Some(app) = a.upgrade() else { return };
        let i = r.selected() as usize;
        let name = if i == 0 { None } else { devices.get(i - 1).map(|d| d.name.clone()) };
        if name != app.settings.borrow().output_device {
            app.set_output_device(name);
        }
    });
    g.add(&row);
    let a = Rc::downgrade(app);
    g.add(&switch_row(
        "Pause when the device goes away",
        "Headphones unplugged, or a USB or Bluetooth device switched off: the music waits instead of carrying on from another device",
        s.pause_on_device_loss,
        move |on| {
            if let Some(app) = a.upgrade() {
                app.settings.borrow_mut().pause_on_device_loss = on;
                app.save_settings();
                app.player().send(vinile_playback::engine::Command::SetPauseOnLoss(on));
            }
        },
    ));
    b.append(&g);

    let g = group("Bit-perfect playback", Some("The device receives exactly the samples in the file: same rate, no resampling, no mixing, no software volume."));
    let (status, fidelity) = app.player().output_status();
    let mut rows: Vec<(String, String)> = Vec::new();
    match &status.as_ref().and_then(|o| o.sink.clone()) {
        Some(sink) => {
            rows.push(("Playing to".into(), sink.description.clone()));
            if let Some(f) = &sink.format {
                rows.push((
                    "Device format".into(),
                    format!("{} kHz · {} · {} ch", khz(f.rate), f.bits.map(|b| format!("{b}-bit")).unwrap_or("float".into()), f.channels),
                ));
            }
            rows.push((
                "Volume".into(),
                if sink.software_volume { "Applied in software (changes the samples)".into() } else { "On the device (samples untouched)".into() },
            ));
        }
        None => rows.push(("Playing to".into(), "—".into())),
    }
    let verdict = match fidelity {
        Some(Fidelity::BitPerfect) => "Bit-perfect".to_string(),
        Some(Fidelity::Altered(why)) => format!("Not bit-perfect: {}", why.join("; ")),
        _ => "Play something to check".to_string(),
    };
    rows.push(("Right now".into(), verdict));
    for (k, v) in rows {
        let r = adw::ActionRow::new();
        r.set_title(&k);
        r.set_subtitle(&glib_escape(&v));
        r.set_subtitle_selectable(true);
        g.add(&r);
    }
    b.append(&g);

    let g = group(
        "ReplayGain",
        Some("Evens out loudness using the gain stored in your files' tags. It scales the samples, so playback is no longer bit-perfect while it is on."),
    );
    let row = adw::ComboRow::new();
    row.set_title("Mode");
    row.set_model(Some(&gtk::StringList::new(&["Off", "Track gain", "Album gain"])));
    row.set_selected(match s.replaygain {
        ReplayGain::Off => 0,
        ReplayGain::Track => 1,
        ReplayGain::Album => 2,
    });
    let a = Rc::downgrade(app);
    row.connect_selected_notify(move |r| {
        if let Some(app) = a.upgrade() {
            app.set_replaygain(match r.selected() {
                1 => ReplayGain::Track,
                2 => ReplayGain::Album,
                _ => ReplayGain::Off,
            });
        }
    });
    g.add(&row);
    let store = app.store();
    let with = store.tracks.iter().filter(|t| t.rg.track_gain.is_some() || t.rg.album_gain.is_some()).count();
    let r = adw::ActionRow::new();
    r.set_title("Tracks with ReplayGain tags");
    r.set_subtitle(&format!("{} of {}", fmt_count(with), fmt_count(store.tracks.len())));
    g.add(&r);
    b.append(&g);

    let g = group("Queue", None);
    let sub = if s.analysis {
        "When the queue ends, carry on with a radio of what was playing"
    } else {
        "When the queue ends, carry on with a radio of what was playing. Needs audio analysis (Settings → Analysis)"
    };
    let a = Rc::downgrade(app);
    g.add(&switch_row("Autoplay", sub, s.autoplay, move |on| {
        if let Some(app) = a.upgrade() {
            app.settings.borrow_mut().autoplay = on;
            app.save_settings();
            app.autoplay_check();
        }
    }));
    b.append(&g);
    b.upcast()
}

pub(super) fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

fn library(app: &Rc<App>) -> gtk::Widget {
    let b = body();
    let s = app.settings.borrow().clone();
    let store = app.store();

    let g = group("Music folder", Some("Vinile reads this folder and everything in it. Audio files are only ever read."));
    let r = adw::ActionRow::new();
    r.set_title(&glib_escape(&app.lib.root().display().to_string()));
    r.set_subtitle(&format!(
        "{} tracks · {} albums · {} artists · {} playlists",
        fmt_count(store.tracks.len()),
        fmt_count(store.albums.iter().filter(|a| !a.tracks.is_empty()).count()),
        fmt_count(store.artists.iter().filter(|a| !a.tracks.is_empty()).count()),
        fmt_count(store.playlists.len())
    ));
    let open = gtk::Button::from_icon_name("folder-open-symbolic");
    open.set_valign(gtk::Align::Center);
    open.add_css_class("flat");
    open.set_tooltip_text(Some("Open the folder"));
    let (a, root) = (Rc::downgrade(app), app.lib.root().to_path_buf());
    open.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            let l = gtk::FileLauncher::new(Some(&gio::File::for_path(&root)));
            l.launch(Some(&app.window), gio::Cancellable::NONE, |_| {});
        }
    });
    r.add_suffix(&open);
    let change = gtk::Button::with_label("Change…");
    change.set_valign(gtk::Align::Center);
    let a = Rc::downgrade(app);
    change.connect_clicked(move |_| {
        let Some(app) = a.upgrade() else { return };
        let d = gtk::FileDialog::builder().title("Choose your music folder").modal(true).build();
        let a = Rc::downgrade(&app);
        d.select_folder(Some(&app.window), gio::Cancellable::NONE, move |res| {
            let (Some(app), Ok(f)) = (a.upgrade(), res) else { return };
            let Some(p) = f.path() else { return };
            app.settings.borrow_mut().music_dir = Some(p);
            app.save_settings();
            app.toast("Restart Vinile to read the new folder");
            app.refresh();
        });
    });
    r.add_suffix(&change);
    g.add(&r);
    if let Some(d) = &s.music_dir
        && d.canonicalize().ok().as_deref() != Some(app.lib.root()) {
            let r = adw::ActionRow::new();
            r.set_title("After a restart");
            r.set_subtitle(&glib_escape(&d.display().to_string()));
            g.add(&r);
        }
    b.append(&g);

    let g = group("Scanning", Some("Changes in the folder are picked up live; a scan also runs at every start."));
    let r = adw::ActionRow::new();
    r.set_title("Last scan");
    let summary = match (app.scanning.get(), app.scan_error.borrow().as_ref(), app.last_scan.borrow().as_ref()) {
        (true, ..) => "Scanning now…".to_string(),
        (false, Some(why), _) => format!("Could not be done: {}", glib_escape(why)),
        (false, None, Some(rep)) => format!(
            "{} new · {} updated · {} missing · {} renamed · {:.1} s",
            rep.added.len(),
            rep.updated.len(),
            rep.missing.len(),
            rep.renamed.len(),
            rep.elapsed_ms as f64 / 1000.0
        ),
        (false, None, None) => "—".to_string(),
    };
    r.set_subtitle(&summary);
    let scan = gtk::Button::with_label("Scan now");
    scan.set_valign(gtk::Align::Center);
    scan.set_sensitive(!app.scanning.get());
    let a = Rc::downgrade(app);
    scan.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.scan(false);
            app.refresh();
        }
    });
    r.add_suffix(&scan);
    let full = gtk::Button::with_label("Re-read all tags");
    full.set_valign(gtk::Align::Center);
    full.set_tooltip_text(Some("Read every file again, even the unchanged ones (slow)"));
    full.set_sensitive(!app.scanning.get());
    let a = Rc::downgrade(app);
    full.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.scan(true);
            app.refresh();
        }
    });
    r.add_suffix(&full);
    g.add(&r);
    if let Some(rep) = app.last_scan.borrow().as_ref()
        && !rep.errors.is_empty() {
            let exp = adw::ExpanderRow::new();
            exp.set_title(&format!("{} files could not be read", rep.errors.len()));
            for (path, err) in rep.errors.iter().take(50) {
                let r = adw::ActionRow::new();
                r.set_title(&glib_escape(path));
                r.set_subtitle(&glib_escape(err));
                exp.add_row(&r);
            }
            g.add(&exp);
        }
    b.append(&g);

    let g = group(
        "Ignored files",
        Some("Files matching a pattern are left out of the library (their play history is kept). * matches anything, ? one character. A pattern with / matches the path inside the music folder, otherwise the file name."),
    );
    for (i, pat) in s.ignore.iter().enumerate() {
        let r = adw::ActionRow::new();
        r.set_title(&glib_escape(pat));
        let rm = gtk::Button::from_icon_name("list-remove-symbolic");
        rm.add_css_class("flat");
        rm.set_valign(gtk::Align::Center);
        rm.set_tooltip_text(Some("Stop ignoring"));
        let a = Rc::downgrade(app);
        rm.connect_clicked(move |_| {
            if let Some(app) = a.upgrade() {
                app.set_library_options(|s| {
                    if i < s.ignore.len() {
                        s.ignore.remove(i);
                    }
                });
                app.refresh();
            }
        });
        r.add_suffix(&rm);
        g.add(&r);
    }
    let add = adw::EntryRow::new();
    add.set_title("Add a pattern, e.g. *.live.flac or Podcasts/*");
    add.set_show_apply_button(true);
    let a = Rc::downgrade(app);
    add.connect_apply(move |e| {
        let pat = e.text().trim().to_string();
        let Some(app) = a.upgrade() else { return };
        if pat.is_empty() || app.settings.borrow().ignore.contains(&pat) {
            return;
        }
        app.set_library_options(|s| s.ignore.push(pat));
        app.refresh();
    });
    g.add(&add);
    b.append(&g);

    let g = group("Playlists", None);
    let a = Rc::downgrade(app);
    g.add(&switch_row(
        "Keep playlists working when files are renamed",
        "Rewrites the path inside an .m3u8 when a file it lists is renamed or moved. Without this, the entry shows as missing.",
        s.auto_repair_playlists,
        move |on| {
            if let Some(app) = a.upgrade() {
                app.set_library_options(|s| s.auto_repair_playlists = on);
            }
        },
    ));
    let a = Rc::downgrade(app);
    g.add(&switch_row(
        "Keep likes as a playlist",
        "Liked.m3u8 in your music folder follows your likes. Adding tracks to it or taking them out, in Vinile or in another app, changes your likes.",
        s.liked_playlist.is_some(),
        move |on| {
            if let Some(app) = a.upgrade() {
                let a2 = Rc::downgrade(&app);
                // After the switch has finished animating (the page is rebuilt).
                glib::idle_add_local_once(move || {
                    if let Some(app) = a2.upgrade() {
                        app.set_liked_playlist(on);
                    }
                });
            }
        },
    ));
    b.append(&g);
    let _ = label;
    b.upcast()
}

fn waiting_text(n: i64) -> String {
    match n {
        0 => "Nothing waiting to be sent".into(),
        1 => "1 play waiting to be sent".into(),
        n => format!("{} plays waiting to be sent", fmt_count(n as usize)),
    }
}

/// One scrobbling service: its account, how to connect, and problems.
fn service_group(app: &Rc<App>, st: &ScrobbleState, service: Service) -> adw::PreferencesGroup {
    let acc = st.account(service);
    let about = match service {
        Service::LastFm => "Needs your own API key and shared secret. Last.fm now gives API access only to Pro subscribers; a key you made earlier may still work.",
        Service::LibreFm => "Free and open, no API key needed.",
        Service::ListenBrainz => "Free and open, run by the MetaBrainz Foundation. Connect with your user token.",
    };
    let g = group(service.name(), Some(about));
    if let Some(e) = &acc.error {
        let r = adw::ActionRow::new();
        r.set_title("Problem");
        r.set_subtitle(&glib_escape(e));
        r.add_css_class("sn-error-row");
        g.add(&r);
    }
    if let Some(user) = &acc.user {
        let r = adw::ActionRow::new();
        r.set_title(&format!("Connected as {}", glib_escape(user)));
        r.set_subtitle(&waiting_text(acc.queued));
        let d = button("Disconnect", "");
        let a = Rc::downgrade(app);
        d.connect_clicked(move |_| {
            if let Some(app) = a.upgrade() {
                app.online.scrobbler(ScrobbleJob::Disconnect(service));
            }
        });
        r.add_suffix(&d);
        g.add(&r);
        return g;
    }
    let pending = if acc.queued > 0 { format!(" {} will be sent once you connect again.", waiting_text(acc.queued).replace(" waiting to be sent", "")) } else { String::new() };
    match service {
        Service::ListenBrainz => {
            let r = adw::ActionRow::new();
            r.set_title("Not connected");
            r.set_subtitle(&format!("Copy your user token from your ListenBrainz settings and paste it below.{pending}"));
            let open = button("Open settings page", "");
            let a = Rc::downgrade(app);
            open.connect_clicked(move |_| {
                if let Some(app) = a.upgrade() {
                    app.open_url(vinile_online::listenbrainz::TOKEN_PAGE);
                }
            });
            r.add_suffix(&open);
            g.add(&r);
            let token = adw::PasswordEntryRow::new();
            token.set_title("User token");
            token.set_show_apply_button(true);
            let a = Rc::downgrade(app);
            token.connect_apply(move |e| {
                let t = e.text().trim().to_string();
                if let Some(app) = a.upgrade()
                    && !t.is_empty()
                {
                    app.online.scrobbler(ScrobbleJob::SetToken(t));
                    e.set_text("");
                }
            });
            g.add(&token);
        }
        Service::LastFm | Service::LibreFm => {
            let can_connect = service == Service::LibreFm || st.lastfm_keys;
            if can_connect {
                let r = adw::ActionRow::new();
                if acc.waiting_for_browser {
                    r.set_title("Approve Vinile in your browser");
                    r.set_subtitle(&format!("{} opened in your browser. Vinile connects as soon as you allow access.", service.name()));
                    r.add_suffix(&adw::Spinner::new());
                } else {
                    r.set_title("Not connected");
                    r.set_subtitle(&format!("Connecting opens {} in your browser to allow access.{pending}", service.name()));
                    let c = button("Connect", "suggested-action");
                    let a = Rc::downgrade(app);
                    c.connect_clicked(move |_| {
                        if let Some(app) = a.upgrade() {
                            app.online.scrobbler(ScrobbleJob::Connect(service));
                        }
                    });
                    r.add_suffix(&c);
                }
                g.add(&r);
            }
            if service == Service::LastFm {
                let exp = adw::ExpanderRow::new();
                exp.set_title(if st.lastfm_keys { "Change the API key" } else { "Your Last.fm API key" });
                exp.set_subtitle("From last.fm/api/account/create. Kept in the system keyring.");
                exp.set_expanded(!st.lastfm_keys);
                let key = adw::EntryRow::new();
                key.set_title("API key");
                let secret = adw::PasswordEntryRow::new();
                secret.set_title("Shared secret");
                exp.add_row(&key);
                exp.add_row(&secret);
                let save = adw::ButtonRow::new();
                save.set_title("Save");
                let (a, k, sc) = (Rc::downgrade(app), key.clone(), secret.clone());
                save.connect_activated(move |_| {
                    let Some(app) = a.upgrade() else { return };
                    let (key, secret) = (k.text().trim().to_string(), sc.text().trim().to_string());
                    if key.len() < 20 || secret.len() < 20 {
                        app.toast("Both the API key and the shared secret are needed (32 characters each)");
                        return;
                    }
                    app.online.scrobbler(ScrobbleJob::SetLastFmKeys { key, secret });
                });
                exp.add_row(&save);
                g.add(&exp);
            }
        }
    }
    g
}

/// Open Settings on this tab next time (0 General … 4 Online, 5 Phone, 6 Backup).
pub fn set_tab(i: usize) {
    TAB.with(|t| t.set(i));
}

/// The online state changed (a sign-in, import progress) or a backup was made: redraw the
/// Online or Backup tab when it is showing.
pub fn settings_changed(app: &Rc<App>) {
    if matches!(TAB.with(Cell::get), 4 | 6) && app.route() == Route::Settings {
        app.refresh();
    }
}

const PHONE: usize = 5;

/// The Phone tab is showing.
pub fn phone_shown(app: &App) -> bool {
    TAB.with(Cell::get) == PHONE && app.route() == Route::Settings
}

pub fn show_phone(app: &Rc<App>) {
    set_tab(PHONE);
    if app.route() == Route::Settings { app.refresh() } else { app.go(Route::Settings) }
}

/// Something about the paired phone changed: redraw its tab if showing.
pub fn phone_changed(app: &Rc<App>) {
    if phone_shown(app) {
        app.refresh();
    }
}

/// A scan ended without changing the library (which redraws the page by itself): redraw the
/// Library tab if showing. It says how the scan went, and offers another.
pub fn scan_ended(app: &Rc<App>) {
    if TAB.with(Cell::get) == 2 && app.route() == Route::Settings {
        app.refresh();
    }
}

/// The shortcuts in any app changed (the desktop answered): redraw the General tab if showing.
pub fn general_changed(app: &Rc<App>) {
    if TAB.with(Cell::get) == 0 && app.route() == Route::Settings {
        app.refresh();
    }
}

pub(crate) fn button(text: &str, class: &str) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.set_valign(gtk::Align::Center);
    if !class.is_empty() {
        b.add_css_class(class);
    }
    b
}

fn online(app: &Rc<App>) -> gtk::Widget {
    let b = body();
    let s = app.settings.borrow().clone();

    // ---- artist pictures
    let g = group(
        "Artist pictures",
        Some("Looked up when artists appear on screen, and slowly in the background: through MusicBrainz to Deezer, then a Deezer search by exact name, then Wikidata. Only the artist's name and MusicBrainz ID are sent."),
    );
    let a = Rc::downgrade(app);
    g.add(&switch_row("Download artist pictures", "", s.online_images, move |on| {
        if let Some(app) = a.upgrade() {
            app.settings.borrow_mut().online_images = on;
            app.save_settings();
            app.online.set_images_enabled(on);
        }
    }));
    let r = adw::ActionRow::new();
    r.set_title("Artists with a picture");
    r.set_subtitle(&fmt_count(app.online.photos.borrow().len()));
    let again = button("Look again", "");
    again.set_tooltip_text(Some("Search again for artists that had no picture"));
    let a = Rc::downgrade(app);
    again.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.online.retry_missing_pictures();
            app.toast("Looking again for missing artist pictures");
        }
    });
    r.add_suffix(&again);
    g.add(&r);
    // fanart.tv: whether a key is saved and works, then the field to paste one.
    use crate::online::FanartStatus;
    let fanart = *app.online.fanart.borrow();
    let backgrounds = app.online.banners.borrow().len();
    let r = adw::ActionRow::new();
    r.set_title("Wide artist backgrounds (fanart.tv)");
    let with_count = |s: &str| if backgrounds > 0 { format!("{s} · {} artists have one", fmt_count(backgrounds)) } else { s.to_string() };
    r.set_subtitle(&glib_escape(&match fanart {
        FanartStatus::None => "Optional: paste your fanart.tv personal API key below".to_string(),
        FanartStatus::Saved => with_count("Key saved · used when artist pictures are on"),
        FanartStatus::Checking => "Checking the key with fanart.tv…".to_string(),
        FanartStatus::InUse => with_count("Key in use"),
        FanartStatus::Refused => "fanart.tv no longer accepts the saved key. Paste a new one below.".to_string(),
        FanartStatus::NewRefused { kept: true } => with_count("fanart.tv did not accept the key you pasted; the saved key stays"),
        FanartStatus::NewRefused { kept: false } => "fanart.tv did not accept the key you pasted. Check it and paste it again.".to_string(),
        FanartStatus::Unchecked => "Key saved, but fanart.tv could not be reached to check it. Trying again later.".to_string(),
    }));
    let stored = !matches!(fanart, FanartStatus::None | FanartStatus::NewRefused { kept: false });
    if stored {
        let remove = button("Remove key", "");
        let a = Rc::downgrade(app);
        remove.connect_clicked(move |_| {
            if let Some(app) = a.upgrade() {
                app.online.set_fanart_key(None);
                app.toast("fanart.tv key removed");
            }
        });
        r.add_suffix(&remove);
    } else {
        let link = gtk::LinkButton::with_label("https://fanart.tv/get-an-api-key/", "Get a key");
        link.set_valign(gtk::Align::Center);
        r.add_suffix(&link);
    }
    g.add(&r);
    let key = adw::PasswordEntryRow::new();
    key.set_title(if stored { "Replace the key" } else { "fanart.tv personal API key" });
    key.set_show_apply_button(true);
    let a = Rc::downgrade(app);
    key.connect_apply(move |e| {
        if let Some(app) = a.upgrade() {
            let k = e.text().trim().to_string();
            e.set_text("");
            if !k.is_empty() {
                // Checked with fanart.tv first; the row above says how it went.
                app.online.set_fanart_key(Some(k));
            }
        }
    });
    g.add(&key);
    b.append(&g);

    // ---- lyrics
    let g = group(
        "Lyrics",
        Some("Lyrics in your files are always used first. Lyrics found online are kept in Vinile's database, never written to the files."),
    );
    let a = Rc::downgrade(app);
    g.add(&switch_row("Look up lyrics online", "From LRCLIB, by artist, title, album and duration", s.online_lyrics, move |on| {
        if let Some(app) = a.upgrade() {
            app.settings.borrow_mut().online_lyrics = on;
            app.save_settings();
            app.online.lyrics.borrow_mut().clear();
        }
    }));
    let a = Rc::downgrade(app);
    g.add(&switch_row(
        "Prefer synced lyrics from LRCLIB",
        "When a file has only plain lyrics, use timed ones from LRCLIB if there are any",
        s.prefer_online_synced,
        move |on| {
            if let Some(app) = a.upgrade() {
                app.settings.borrow_mut().prefer_online_synced = on;
                app.save_settings();
                app.online.lyrics.borrow_mut().clear();
            }
        },
    ));
    b.append(&g);

    // ---- scrobbling
    let st = app.online.scrobbling.borrow().clone();
    let g = group(
        "Scrobbling",
        Some("Sends what you play to the services you connect below. A play counts after half the track or 4 minutes (tracks over 30 s). Plays wait in a queue while you are offline."),
    );
    let a = Rc::downgrade(app);
    g.add(&switch_row("Send plays", "", s.scrobble, move |on| {
        if let Some(app) = a.upgrade() {
            app.settings.borrow_mut().scrobble = on;
            app.save_settings();
        }
    }));
    let a = Rc::downgrade(app);
    g.add(&switch_row("Show what is playing on your profile", "“Now playing”", s.now_playing, move |on| {
        if let Some(app) = a.upgrade() {
            app.settings.borrow_mut().now_playing = on;
            app.save_settings();
        }
    }));
    let a = Rc::downgrade(app);
    g.add(&switch_row(
        "Leave out romanizations in brackets",
        "“夜に駆ける (Yoru ni Kakeru)” is sent as “夜に駆ける”, the name the services know. Only when the rest of the name is in another script; versions such as (Live) or (Acoustic) are kept. Also used to look up lyrics. Your files are not changed.",
        s.online_clean_names,
        move |on| {
            if let Some(app) = a.upgrade() {
                app.settings.borrow_mut().online_clean_names = on;
                app.save_settings();
                app.online.lyrics.borrow_mut().clear();
            }
        },
    ));
    if !st.keyring {
        let r = adw::ActionRow::new();
        r.set_title("No system keyring");
        r.set_subtitle("Keys, sessions and tokens are kept in a private file (secrets.json, readable only by you) in Vinile's settings folder.");
        g.add(&r);
    }
    b.append(&g);

    for service in Service::ALL {
        b.append(&service_group(app, &st, service));
    }

    // ---- history import (Last.fm and Libre.fm)
    let sources: Vec<Service> = [Service::LastFm, Service::LibreFm].into_iter().filter(|&x| st.account(x).user.is_some()).collect();
    if !sources.is_empty() || st.imported > 0 {
        let g = group(
            "Play counts from your history",
            Some("Adds plays from before you started using Vinile to your play counts, so Most played and Recents have real data. Only tracks in your library are matched, and a play imported from both services counts once."),
        );
        match st.importing {
            Some((from, done, pages, added)) => {
                let r = adw::ActionRow::new();
                r.set_title(&format!("Importing from {}…", from.name()));
                r.set_subtitle(&format!("Page {done} of {pages} · {} plays added", fmt_count(added)));
                r.add_suffix(&adw::Spinner::new());
                g.add(&r);
            }
            None => {
                for from in sources {
                    let r = adw::ActionRow::new();
                    r.set_title(&format!("Import from {}", from.name()));
                    let imp = button("Import", "");
                    let a = Rc::downgrade(app);
                    imp.connect_clicked(move |_| {
                        if let Some(app) = a.upgrade() {
                            app.online.scrobbler(ScrobbleJob::Import(from));
                        }
                    });
                    r.add_suffix(&imp);
                    g.add(&r);
                }
                let r = adw::ActionRow::new();
                r.set_title("Imported plays");
                r.set_subtitle(&if st.imported > 0 { fmt_count(st.imported as usize) } else { "Nothing imported yet".into() });
                if st.imported > 0 {
                    let rm = button("Remove", "");
                    rm.set_tooltip_text(Some("Remove every imported play"));
                    let a = Rc::downgrade(app);
                    rm.connect_clicked(move |_| {
                        if let Some(app) = a.upgrade() {
                            app.online.scrobbler(ScrobbleJob::RemoveImported);
                        }
                    });
                    r.add_suffix(&rm);
                }
                g.add(&r);
            }
        }
        b.append(&g);
    }
    b.upcast()
}
