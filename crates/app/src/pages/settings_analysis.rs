//! Settings → Analysis: turn audio analysis on, follow its progress, and tune radio.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use vinile_analysis::models;

use super::settings::{body, button, glib_escape, group, switch_row};
use crate::analysis::{AnalysisState, GpuStatus, Job, Phase, auto_threads};
use crate::app::App;
use crate::widgets::fmt_count;

fn mb(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / 1_000_000.0)
}

/// What the graphics card is doing for analysis, or why not.
fn gpu_text(on: bool, error: Option<&str>, st: &AnalysisState) -> String {
    if !on {
        return match error {
            Some(e) => format!("Turned off after a problem: {e}. Turn it on to try again."),
            None => "Off: analysis uses the processor only".to_string(),
        };
    }
    match &st.gpu {
        GpuStatus::Active(name) => format!("In use: {name}"),
        GpuStatus::Starting => "Getting the graphics card ready…".to_string(),
        GpuStatus::Unavailable(why) => format!("Not used: {why}"),
        GpuStatus::Failed(why) => format!("Turned off after a problem: {why}"),
        GpuStatus::Idle => match &st.gpu_name {
            Some(n) => format!("For large batches of new music · {n}"),
            None => "For large batches of new music: much faster, same results".to_string(),
        },
    }
}

/// What the MAEST pass is doing, or why not.
fn maest_text(st: &AnalysisState) -> String {
    let m = &st.maest;
    if !m.on {
        return "Off: similarity uses Discogs-EffNet".to_string();
    }
    if let Some(e) = &m.error {
        return format!("Stopped: {e}. Turn it off and on to try again.");
    }
    if let Some((got, total)) = m.download {
        return format!("Downloading the model… {} of {}", mb(got), mb(total));
    }
    let c = m.counts;
    if c.total == 0 {
        return "A second pass with a larger model that is slightly better at what sounds alike, and takes several times as long. It can be turned off at any time".to_string();
    }
    if c.done + c.failed >= c.total && m.in_use {
        return "In use for radio and similar tracks".to_string();
    }
    let mut progress = format!("{} of {} tracks", fmt_count(c.done), fmt_count(c.total));
    // While something is running: how long this pass has to go, next to the switch that stops it.
    if st.phase == Phase::Running
        && let Some(min) = st.maest_minutes()
    {
        let time = time_left(min);
        progress = if m.running { format!("{progress} · {time} left") } else { format!("{progress} · roughly {} more after the first pass", time.trim_start_matches("about ")) };
    }
    let text = if m.in_use { format!("In use · {progress}; the rest join as they are done") } else { format!("{progress} · used once nearly all have it") };
    match &m.card_problem {
        Some(why) => format!("{text} · on the processor: the graphics card can't run it ({why})"),
        None => text,
    }
}

/// "about 25 min", "about 11 h".
fn time_left(minutes: f64) -> String {
    let mins = minutes.ceil() as u64;
    if mins >= 90 { format!("about {} h", (mins + 30) / 60) } else { format!("about {} min", mins.max(1)) }
}

fn eta(left: usize, per_minute: Option<f64>) -> Option<String> {
    per_minute.filter(|r| *r > 0.0).map(|r| format!("{} left", time_left(left as f64 / r)))
}

/// "1,234 of 2,821 tracks" and what is going on.
fn status_text(st: &AnalysisState) -> (String, String) {
    let c = st.counts;
    let title = if c.total == 0 { "No tracks to analyse".to_string() } else { format!("{} of {} tracks analysed", fmt_count(c.done), fmt_count(c.total)) };
    let left = c.total.saturating_sub(c.done + c.failed);
    let sub = match &st.phase {
        Phase::Off if c.done > 0 => "Off. Radio and similar tracks use what is already analysed.".to_string(),
        Phase::Off => "Off".to_string(),
        Phase::Downloading(got, total) => format!("Downloading the models… {} of {}", mb(*got), mb(*total)),
        Phase::Starting => "Starting…".to_string(),
        Phase::Running => {
            let m = st.maest.counts;
            let (what, eta) = if st.maest.running {
                let left = m.total.saturating_sub(m.done + m.failed);
                (format!("Similarity pass (MAEST) · {} of {}", fmt_count(m.done), fmt_count(m.total)), eta(left, st.maest.per_minute))
            } else {
                ("Analysing".to_string(), eta(left, st.per_minute))
            };
            let mut threads = format!("{} thread{}", st.threads, if st.threads == 1 { "" } else { "s" });
            match st.gpu {
                GpuStatus::Active(_) => threads = format!("graphics card and {threads}"),
                GpuStatus::Starting => threads.push_str(" · getting the graphics card ready"),
                _ => {}
            }
            match eta {
                Some(e) => format!("{what} · {e} · {threads}"),
                None => format!("{what} · {threads}"),
            }
        }
        Phase::Paused if left == 0 && st.maest.on && st.maest.counts.done < st.maest.counts.total => {
            format!("Paused · {} to go for similarity", fmt_count(st.maest.counts.total - st.maest.counts.done - st.maest.counts.failed))
        }
        Phase::Paused => format!("Paused · {} to go", fmt_count(left)),
        Phase::Done if st.maest.download.is_some() => "Analysed. Downloading MAEST for finer similarity…".to_string(),
        Phase::Done => "Everything is analysed. New music is analysed as it arrives.".to_string(),
        Phase::Failed(e) => format!("Could not start: {e}"),
    };
    (title, sub)
}

pub fn analysis(app: &Rc<App>) -> gtk::Widget {
    let b = body();
    let s = app.settings.borrow().clone();
    let st = app.analysis_state.borrow().clone();
    app.analysis_watchers.borrow_mut().clear();

    let g = group(
        "Audio analysis",
        Some("Vinile listens to each track once to learn how it sounds. That gives radio, “similar in your library” and moods. It runs in the background at the lowest priority, so it never slows anything down. Your files are only read; results stay in Vinile’s database."),
    );
    let a = Rc::downgrade(app);
    g.add(&switch_row(
        "Analyse my music",
        &format!("The first time, this downloads the analysis models from essentia.upf.edu ({}, and {} more with finer similarity)", mb(models::total_size()), mb(models::MAEST.size)),
        s.analysis,
        move |on| {
            if let Some(app) = a.upgrade() {
                app.settings.borrow_mut().analysis = on;
                app.save_settings();
                app.analysis.send(Job::Enable(on));
            }
        },
    ));

    // Live status: progress, time left, Pause/Resume.
    let row = adw::ActionRow::new();
    let bar = gtk::ProgressBar::new();
    bar.set_valign(gtk::Align::Center);
    bar.set_size_request(140, -1);
    row.add_suffix(&bar);
    let pause = button("Pause", "");
    let a = Rc::downgrade(app);
    pause.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            let paused = app.analysis_state.borrow().phase == Phase::Paused;
            app.analysis.send(Job::Pause(!paused));
        }
    });
    row.add_suffix(&pause);
    let retry = button("Try again", "");
    let a = Rc::downgrade(app);
    retry.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.analysis.send(Job::Enable(true));
        }
    });
    row.add_suffix(&retry);
    let update = {
        let (row, bar, pause, retry) = (row.downgrade(), bar.downgrade(), pause.downgrade(), retry.downgrade());
        move |st: &AnalysisState| {
            let (Some(row), Some(bar), Some(pause), Some(retry)) = (row.upgrade(), bar.upgrade(), pause.upgrade(), retry.upgrade()) else { return };
            let (t, sub) = status_text(st);
            row.set_title(&t);
            row.set_subtitle(&glib_escape(&sub));
            let m = st.maest.counts;
            let frac = match st.phase {
                Phase::Downloading(got, total) => got as f64 / total.max(1) as f64,
                _ if st.maest.running => (m.done + m.failed) as f64 / m.total.max(1) as f64,
                _ => (st.counts.done + st.counts.failed) as f64 / st.counts.total.max(1) as f64,
            };
            bar.set_fraction(frac.clamp(0.0, 1.0));
            bar.set_visible(!matches!(st.phase, Phase::Off | Phase::Failed(_) | Phase::Done) || (st.phase == Phase::Off && st.counts.done > 0));
            pause.set_visible(matches!(st.phase, Phase::Running | Phase::Paused));
            pause.set_label(if st.phase == Phase::Paused { "Resume" } else { "Pause" });
            retry.set_visible(matches!(st.phase, Phase::Failed(_)));
        }
    };
    update(&st);
    app.analysis_watchers.borrow_mut().push(Box::new(update));
    g.add(&row);

    // The models: credit, licence, and whether they are here yet.
    let models_row = adw::ActionRow::new();
    let link = gtk::LinkButton::with_label(models::INFO_URL, "About the models");
    link.set_valign(gtk::Align::Center);
    // MAEST turned off: its model takes up space for nothing.
    let delete = button(&format!("Delete MAEST ({})", mb(models::MAEST.size)), "");
    delete.set_tooltip_text(Some("Delete the model of finer similarity. Its results are kept, and the model is downloaded again if you turn it back on"));
    let a = Rc::downgrade(app);
    delete.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            app.analysis.send(Job::DeleteMaest);
        }
    });
    models_row.add_suffix(&delete);
    models_row.add_suffix(&link);
    let dir = crate::analysis::models_dir(&app.lib);
    let show_models = {
        let (r, delete) = (models_row.downgrade(), delete.downgrade());
        move |st: &AnalysisState| {
            let (Some(r), Some(delete)) = (r.upgrade(), delete.upgrade()) else { return };
            let with_maest = st.maest.on;
            delete.set_visible(!with_maest && models::present(&dir, &models::MAEST));
            r.set_title(if with_maest { "Discogs-EffNet, eight mood models and MAEST" } else { "Discogs-EffNet and eight mood models" });
            let there = models::missing(&dir).is_empty() && (!with_maest || models::present(&dir, &models::MAEST));
            let size = models::total_size() + if with_maest { models::MAEST.size } else { 0 };
            r.set_subtitle(&format!(
                "By the Music Technology Group (Essentia), CC BY-NC-SA 4.0 · {} · {}",
                mb(size),
                if there { "downloaded" } else { "not downloaded yet" }
            ));
        }
    };
    show_models(&st);
    app.analysis_watchers.borrow_mut().push(Box::new(show_models));

    // Threads: automatic, or a number.
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let mut names = vec![format!("Automatic ({})", auto_threads())];
    names.extend((1..=cores).map(|n| n.to_string()));
    let names_ref: Vec<&str> = names.iter().map(String::as_str).collect();
    let threads = adw::ComboRow::new();
    threads.set_title("Background threads");
    threads.set_subtitle("More finishes sooner; each one runs only when the computer is otherwise idle");
    threads.set_model(Some(&gtk::StringList::new(&names_ref)));
    threads.set_selected(s.analysis_threads.min(cores) as u32);
    let a = Rc::downgrade(app);
    threads.connect_selected_notify(move |r| {
        if let Some(app) = a.upgrade() {
            let n = r.selected() as usize;
            app.settings.borrow_mut().analysis_threads = n;
            app.save_settings();
            app.analysis.send(Job::Threads(n));
        }
    });
    g.add(&threads);

    // The graphics card: on by default, used when a large batch comes in.
    let a = Rc::downgrade(app);
    let gpu = switch_row("Use the graphics card", "", s.analysis_gpu, move |on| {
        let Some(app) = a.upgrade() else { return };
        {
            let mut s = app.settings.borrow_mut();
            if s.analysis_gpu == on {
                return;
            }
            s.analysis_gpu = on;
            if on {
                s.analysis_gpu_error = None;
            }
        }
        app.save_settings();
        app.analysis.send(Job::Gpu(on));
    });
    let show_gpu = {
        let (r, a) = (gpu.downgrade(), Rc::downgrade(app));
        move |st: &AnalysisState| {
            let (Some(r), Some(app)) = (r.upgrade(), a.upgrade()) else { return };
            let (on, error) = {
                let s = app.settings.borrow();
                (s.analysis_gpu, s.analysis_gpu_error.clone())
            };
            if r.is_active() != on {
                r.set_active(on);
            }
            r.set_subtitle(&glib_escape(&gpu_text(on, error.as_deref(), st)));
        }
    };
    show_gpu(&st);
    app.analysis_watchers.borrow_mut().push(Box::new(show_gpu));
    g.add(&gpu);

    // MAEST: on by default; a second pass for similarity.
    let a = Rc::downgrade(app);
    let maest = switch_row("Finer similarity (MAEST)", "", s.analysis_maest, move |on| {
        let Some(app) = a.upgrade() else { return };
        if app.settings.borrow().analysis_maest == on {
            return;
        }
        app.settings.borrow_mut().analysis_maest = on;
        app.save_settings();
        app.analysis.send(Job::Maest(on));
    });
    let show_maest = {
        let r = maest.downgrade();
        move |st: &AnalysisState| {
            let Some(r) = r.upgrade() else { return };
            r.set_subtitle(&glib_escape(&maest_text(st)));
        }
    };
    show_maest(&st);
    app.analysis_watchers.borrow_mut().push(Box::new(show_maest));
    g.add(&maest);

    // Files that could not be analysed.
    let failures = app.lib.reader().ok().and_then(|c| vinile_library::Library::analysis_failures(&c, vinile_analysis::VERSION).ok()).unwrap_or_default();
    if !failures.is_empty() {
        let ex = adw::ExpanderRow::new();
        ex.set_title(&format!("{} could not be analysed", if failures.len() == 1 { "1 file".to_string() } else { format!("{} files", failures.len()) }));
        ex.set_subtitle("They are tried again after an update of the analysis");
        for (path, err) in failures.iter().take(100) {
            let r = adw::ActionRow::new();
            r.set_title(&glib_escape(path));
            r.set_subtitle(&glib_escape(err));
            ex.add_row(&r);
        }
        g.add(&ex);
    }

    let again = adw::ActionRow::new();
    again.set_title("Analyse everything again");
    again.set_subtitle("Forgets all results and starts over");
    let go = button("Analyse again", "");
    let a = Rc::downgrade(app);
    go.connect_clicked(move |_| {
        let Some(app) = a.upgrade() else { return };
        let d = adw::AlertDialog::new(Some("Analyse everything again?"), Some("All results are forgotten. Radio and similar tracks come back as tracks are analysed again."));
        d.add_responses(&[("cancel", "Cancel"), ("again", "Analyse again")]);
        d.set_response_appearance("again", adw::ResponseAppearance::Destructive);
        let a = Rc::downgrade(&app);
        d.connect_response(None, move |_, r| {
            if r == "again"
                && let Some(app) = a.upgrade()
            {
                app.analysis.send(Job::Reanalyse);
            }
        });
        d.present(Some(&app.window));
    });
    again.add_suffix(&go);
    g.add(&again);
    g.add(&models_row);
    b.append(&g);


    b.append(&radio_group(app));
    b.upcast()
}

/// Radio tuning, folded away.
fn radio_group(app: &Rc<App>) -> adw::PreferencesGroup {
    let g = group("Radio", Some("Radio picks tracks that sound like where it started and like what you just heard. A skip steers it away from that sound; a like steers it toward it."));
    let ex = adw::ExpanderRow::new();
    ex.set_title("Advanced");
    ex.set_subtitle("How radio weighs its choices");
    type Field = fn(&mut crate::settings::Settings) -> &mut f32;
    let rows: [(&str, &str, f64, Field); 3] = [
        ("Smooth transitions", "Prefer a similar tempo and loudness to the track before", 0.5, |s| &mut s.radio_smooth),
        ("Keep the mood", "Prefer the mood of the track before", 0.5, |s| &mut s.radio_mood),
        ("Variety", "Pick more freely among good matches (0: always the closest)", 0.15, |s| &mut s.radio_variety),
    ];
    for (title, sub, max, field) in rows {
        let r = adw::ActionRow::new();
        r.set_title(title);
        r.set_subtitle(sub);
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, max, max / 50.0);
        scale.set_size_request(180, -1);
        scale.set_valign(gtk::Align::Center);
        scale.set_draw_value(false);
        scale.set_value(*field(&mut app.settings.borrow_mut()) as f64);
        let a = Rc::downgrade(app);
        scale.connect_value_changed(move |sc| {
            if let Some(app) = a.upgrade() {
                *field(&mut app.settings.borrow_mut()) = sc.value() as f32;
                app.save_settings();
            }
        });
        r.add_suffix(&scale);
        ex.add_row(&r);
    }
    let reset = adw::ActionRow::new();
    reset.set_title("Back to the defaults");
    let rb = button("Reset", "");
    let a = Rc::downgrade(app);
    rb.connect_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            let d = crate::settings::Settings::default();
            {
                let mut s = app.settings.borrow_mut();
                s.radio_smooth = d.radio_smooth;
                s.radio_mood = d.radio_mood;
                s.radio_variety = d.radio_variety;
            }
            app.save_settings();
            glib::idle_add_local_once(move || app.refresh());
        }
    });
    reset.add_suffix(&rb);
    ex.add_row(&reset);
    g.add(&ex);
    g
}
