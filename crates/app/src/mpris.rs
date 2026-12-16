//! MPRIS2: GNOME/KDE media controls, media keys, and "now playing" for other apps.

use std::rc::{Rc, Weak};

use gtk::glib;
use mpris_server::{LoopStatus, Metadata, PlaybackStatus, Player as Mpris, Time, TrackId};

use vinile_playback::engine::{Command, PlayState};
use vinile_playback::queue::Repeat;

use crate::player::PlayerUi;

fn send(w: &Weak<PlayerUi>, cmd: Command) {
    if let Some(c) = w.upgrade() {
        c.send(cmd);
    }
}

fn track_id(c: &PlayerUi, idx: usize) -> TrackId {
    let id = c.track(idx).id;
    TrackId::try_from(format!("/io/github/ahmuro/Vinile/Track/{id}")).unwrap_or(TrackId::NO_TRACK)
}

fn secs(t: Time) -> f64 {
    t.as_micros() as f64 / 1e6
}

pub fn start(c: &Rc<PlayerUi>) {
    let weak = Rc::downgrade(c);
    glib::spawn_future_local(async move {
        let built = Mpris::builder("Vinile")
            .identity("Vinile")
            .desktop_entry("io.github.ahmuro.Vinile")
            .supported_uri_schemes(["file"])
            .supported_mime_types(["audio/flac", "audio/mpeg", "audio/mp4"])
            .can_play(true)
            .can_pause(true)
            .can_go_next(true)
            .can_go_previous(true)
            .can_seek(true)
            .can_control(true)
            .can_raise(true)
            .can_quit(true)
            .build()
            .await;
        let player = match built {
            Ok(p) => Rc::new(p),
            Err(e) => {
                tracing::warn!("MPRIS is not available: {e}");
                return;
            }
        };
        let w = weak.clone();
        player.connect_play_pause(move |_| send(&w, Command::PlayPause));
        let w = weak.clone();
        player.connect_play(move |_| send(&w, Command::Play));
        let w = weak.clone();
        player.connect_pause(move |_| send(&w, Command::Pause));
        let w = weak.clone();
        player.connect_stop(move |_| send(&w, Command::Stop));
        let w = weak.clone();
        player.connect_next(move |_| send(&w, Command::Next));
        let w = weak.clone();
        player.connect_previous(move |_| send(&w, Command::Previous));
        let w = weak.clone();
        player.connect_seek(move |_, offset| send(&w, Command::SeekBy(secs(offset))));
        let w = weak.clone();
        player.connect_set_position(move |p, id, pos| {
            // Only for the current track (the spec says to ignore stale requests).
            if p.metadata().trackid().as_ref() == Some(id) {
                send(&w, Command::Seek(secs(pos).max(0.0)));
            }
        });
        let w = weak.clone();
        player.connect_set_volume(move |_, v| send(&w, Command::SetVolume(v.clamp(0.0, 1.0) as f32)));
        let w = weak.clone();
        player.connect_set_shuffle(move |_, on| send(&w, Command::SetShuffle(on)));
        let w = weak.clone();
        player.connect_set_loop_status(move |_, l| {
            send(
                &w,
                Command::SetRepeat(match l {
                    LoopStatus::None => Repeat::Off,
                    LoopStatus::Track => Repeat::One,
                    LoopStatus::Playlist => Repeat::All,
                }),
            )
        });
        let w = weak.clone();
        player.connect_raise(move |_| {
            if let Some(c) = w.upgrade() {
                crate::desktop::show(&c.app());
            }
        });
        let w = weak.clone();
        player.connect_quit(move |_| {
            if let Some(c) = w.upgrade() {
                crate::desktop::quit(&c.app());
            }
        });
        let Some(c) = weak.upgrade() else { return };
        c.set_mpris(player.clone());
        update_metadata(&c, c.now_index());
        update_state(&c, c.play_state());
        update_modes(&c);
        drop(c);
        player.run().await;
    });
}

fn spawn<F: std::future::Future<Output = mpris_server::zbus::Result<()>> + 'static>(f: F) {
    glib::spawn_future_local(async move {
        if let Err(e) = f.await {
            tracing::debug!("MPRIS update failed: {e}");
        }
    });
}

pub fn update_metadata(c: &PlayerUi, idx: Option<usize>) {
    let Some(p) = c.mpris() else { return };
    let m = match idx {
        Some(i) => {
            let t = &c.track(i);
            let mut b = Metadata::builder()
                .trackid(track_id(c, i))
                .title(t.title.clone())
                .artist([t.artist.clone()])
                .album(t.album_title.clone())
                .album_artist([t.album_artist.clone()])
                .length(Time::from_micros((t.duration * 1e6) as i64));
            if !t.genre_name.is_empty() {
                b = b.genre([t.genre_name.clone()]);
            }
            if let Some(n) = t.track_no {
                b = b.track_number(n as i32);
            }
            if let Ok(uri) = glib::filename_to_uri(&t.path, None) {
                b = b.url(uri.to_string());
            }
            if let Some(uri) = t.art.as_ref().and_then(|a| a.large_path()).and_then(|p| glib::filename_to_uri(p, None).ok()) {
                b = b.art_url(uri.to_string());
            }
            b.build()
        }
        None => Metadata::new(),
    };
    spawn(async move { p.set_metadata(m).await });
}

pub fn update_state(c: &PlayerUi, s: PlayState) {
    let Some(p) = c.mpris() else { return };
    let status = match s {
        PlayState::Playing => PlaybackStatus::Playing,
        PlayState::Paused => PlaybackStatus::Paused,
        PlayState::Stopped => PlaybackStatus::Stopped,
    };
    spawn(async move { p.set_playback_status(status).await });
}

pub fn update_modes(c: &PlayerUi) {
    let Some(p) = c.mpris() else { return };
    let (shuffle, repeat) = {
        let q = c.player.queue();
        (q.shuffle(), q.repeat())
    };
    let l = match repeat {
        Repeat::Off => LoopStatus::None,
        Repeat::All => LoopStatus::Playlist,
        Repeat::One => LoopStatus::Track,
    };
    if p.shuffle() != shuffle {
        let p = p.clone();
        spawn(async move { p.set_shuffle(shuffle).await });
    }
    if p.loop_status() != l {
        spawn(async move { p.set_loop_status(l).await });
    }
}

pub fn update_volume(c: &PlayerUi, v: f64) {
    let Some(p) = c.mpris() else { return };
    if (p.volume() - v).abs() > 0.005 {
        spawn(async move { p.set_volume(v).await });
    }
}

pub fn seeked(c: &PlayerUi, pos: f64) {
    let Some(p) = c.mpris() else { return };
    spawn(async move { p.seeked(Time::from_micros((pos * 1e6) as i64)).await });
}
