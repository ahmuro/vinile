//! User settings (`~/.config/vinile/settings.json`). No secrets: keys and sessions go in the
//! keyring (M4).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReplayGain {
    #[default]
    Off,
    Track,
    Album,
}

/// Where the accent colour comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AccentFrom {
    /// The playing track's cover, and each page's own picture.
    #[default]
    Artwork,
    /// The desktop's accent colour.
    Desktop,
    /// `Settings::accent_color`.
    Chosen,
}

/// What colours the page headers and the player bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HeaderTint {
    #[default]
    Artwork,
    Accent,
    Neutral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Background {
    #[default]
    NearBlack,
    Black,
    Grey,
}

/// Optional track-table columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Columns {
    pub plays: bool,
    pub last_played: bool,
    pub added: bool,
    pub quality: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `None`: XDG_MUSIC_DIR.
    pub music_dir: Option<PathBuf>,
    pub ignore: Vec<String>,
    pub auto_repair_playlists: bool,
    /// Sink `node.name`; `None`: the system default.
    pub output_device: Option<String>,
    pub replaygain: ReplayGain,
    pub accent_from: AccentFrom,
    /// The accent picked by hand ("#rrggbb"), kept while it comes from elsewhere.
    pub accent_color: String,
    pub header_tint: HeaderTint,
    pub background: Background,
    /// 40 px rows instead of 48 px.
    pub compact_rows: bool,
    pub columns: Columns,
    /// Download artist pictures (MusicBrainz, Deezer, Wikidata; fanart.tv with a key).
    pub online_images: bool,
    /// Look up lyrics on LRCLIB when the file has none.
    pub online_lyrics: bool,
    /// Prefer synced lyrics from LRCLIB over plain lyrics in the file.
    pub prefer_online_synced: bool,
    /// Send counted plays to the connected services (Last.fm, Libre.fm, ListenBrainz).
    #[serde(alias = "lastfm_scrobble")]
    pub scrobble: bool,
    /// Show what is playing on the connected services.
    #[serde(alias = "lastfm_now_playing")]
    pub now_playing: bool,
    /// Names sent online (scrobbles, lyrics lookups) without a romanization in brackets.
    pub online_clean_names: bool,
    /// Likes are also kept as this playlist (path in the music folder); `None`: off.
    pub liked_playlist: Option<String>,
    /// Sidebar playlists: by name, or in `playlist_order` (dragged into place).
    pub playlists_by_name: bool,
    /// The custom order (playlist paths in the music folder), kept while sorting by name.
    pub playlist_order: Vec<String>,
    /// Audio analysis (radio, similar tracks, moods). Off until turned on.
    pub analysis: bool,
    /// Background threads for analysis; `0`: automatic.
    pub analysis_threads: usize,
    /// Run the analysis network on the graphics card for large batches (when there is one).
    pub analysis_gpu: bool,
    /// Why the graphics card was turned off after it failed (shown until it is turned on again).
    pub analysis_gpu_error: Option<String>,
    /// A second pass with MAEST for similarity (a 348 MB model).
    pub analysis_maest: bool,
    /// Radio tuning (Settings → Analysis, advanced).
    pub radio_smooth: f32,
    pub radio_mood: f32,
    pub radio_variety: f32,
    /// A new Discovery mix every day instead of every Monday.
    pub discovery_daily: bool,
    /// When the queue runs out, carry on with a radio of what was playing.
    pub autoplay: bool,
    /// A backup every week in the data folder (the last 8 kept).
    pub auto_backup: bool,
    /// Closing the window while music plays leaves it playing (open Vinile again to see it).
    pub keep_playing_on_close: bool,
    /// With that on: an icon in the desktop's tray, where it has one.
    pub tray_icon: bool,
    /// A notification when the track changes, while the window isn't in front.
    pub notify_track_change: bool,
    /// Shortcuts that work in any app (the desktop's GlobalShortcuts portal).
    pub global_shortcuts: bool,
    /// Sync with the paired phone whenever it asks (Settings → Phone).
    pub phone_auto_sync: bool,
    /// Pause when the device being played to goes away (unplugged, switched off).
    pub pause_on_device_loss: bool,
    /// The first-run setup (Welcome) was started and not yet finished or skipped: it shows
    /// again at the next start.
    pub welcome_pending: bool,
    /// While a check run holds the online switches off ([`Settings::hold_offline`]): the
    /// profile's own values (pictures, lyrics, scrobble, Now playing), which are what is saved.
    #[serde(skip)]
    pub held_online: Option<[bool; 4]>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            music_dir: None,
            ignore: Vec::new(),
            auto_repair_playlists: true,
            output_device: None,
            replaygain: ReplayGain::Off,
            accent_from: AccentFrom::Artwork,
            accent_color: "#9fb4ff".into(),
            header_tint: HeaderTint::Artwork,
            background: Background::NearBlack,
            compact_rows: false,
            columns: Columns::default(),
            online_images: true,
            online_lyrics: true,
            prefer_online_synced: false,
            scrobble: true,
            now_playing: true,
            online_clean_names: true,
            liked_playlist: None,
            playlists_by_name: true,
            playlist_order: Vec::new(),
            analysis: false,
            analysis_threads: 0,
            analysis_gpu: true,
            analysis_gpu_error: None,
            analysis_maest: true,
            radio_smooth: 0.15,
            radio_mood: 0.1,
            radio_variety: 0.04,
            discovery_daily: false,
            autoplay: true,
            auto_backup: true,
            keep_playing_on_close: false,
            tray_icon: true,
            notify_track_change: false,
            global_shortcuts: false,
            phone_auto_sync: true,
            pause_on_device_loss: true,
            welcome_pending: false,
            held_online: None,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Settings {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Check runs: no online pictures or lyrics, no scrobbles and no Now playing, whatever the
    /// profile says. A test profile shares the keyring, so it would send with your accounts.
    /// Only for this run: the file keeps its own values.
    pub fn hold_offline(&mut self) {
        if self.held_online.is_none() {
            self.held_online = Some([self.online_images, self.online_lyrics, self.scrobble, self.now_playing]);
        }
        self.online_images = false;
        self.online_lyrics = false;
        self.scrobble = false;
        self.now_playing = false;
    }

    /// These settings as the file has them: with the profile's own online switches while a
    /// check run holds them off.
    pub fn as_saved(&self) -> Settings {
        let mut s = self.clone();
        if let Some([images, lyrics, scrobble, now_playing]) = s.held_online.take() {
            s.online_images = images;
            s.online_lyrics = lyrics;
            s.scrobble = scrobble;
            s.now_playing = now_playing;
        }
        s
    }

    pub fn save(&self, path: &Path) {
        let Ok(json) = serde_json::to_vec_pretty(&self.as_saved()) else { return };
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        // Written in full and flushed before it replaces the old file: a crash or power cut
        // can't leave an empty settings file behind (which would reset every setting).
        if vinile_playlists::write_atomic(path, &json).is_err() {
            tracing::warn!("could not save settings to {}", path.display());
        }
    }

    pub fn library_options(&self) -> vinile_library::Options {
        vinile_library::Options { auto_repair_playlists: self.auto_repair_playlists, ignore: self.ignore.clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A check run holds the online switches off; the file, a backup and the profile keep theirs.
    #[test]
    fn a_check_run_is_offline_but_saves_the_profiles_own_switches() {
        let dir = std::env::temp_dir().join(format!("vinile-settings-test-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut s = Settings { online_images: true, online_lyrics: false, scrobble: true, now_playing: false, ..Settings::default() };
        s.hold_offline();
        s.hold_offline(); // a second hold doesn't lose the profile's values
        assert!(!s.online_images && !s.online_lyrics && !s.scrobble && !s.now_playing);
        s.compact_rows = true; // a change during the run is saved
        s.save(&path);
        let back = Settings::load(&path);
        assert_eq!([back.online_images, back.online_lyrics, back.scrobble, back.now_playing], [true, false, true, false]);
        assert!(back.compact_rows && back.held_online.is_none());
        assert!(!std::fs::read_to_string(&path).unwrap().contains("held_online"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
