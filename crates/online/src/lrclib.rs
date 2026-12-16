//! LRCLIB (https://lrclib.net): free lyrics, synced when available. Exact lookup by artist,
//! title, album and duration first, then a search.

use serde::Deserialize;

use crate::{Http, name_key};

const API: &str = "https://lrclib.net/api";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub id: i64,
    #[serde(default)]
    pub track_name: String,
    #[serde(default)]
    pub artist_name: String,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub instrumental: bool,
    pub plain_lyrics: Option<String>,
    pub synced_lyrics: Option<String>,
}

impl Found {
    fn has_text(&self) -> bool {
        self.instrumental || self.synced_lyrics.as_ref().is_some_and(|s| !s.trim().is_empty())
            || self.plain_lyrics.as_ref().is_some_and(|s| !s.trim().is_empty())
    }
}

pub fn find(http: &Http, artist: &str, title: &str, album: &str, duration_secs: f64) -> anyhow::Result<Option<Found>> {
    let dur = format!("{}", duration_secs.round() as i64);
    let mut q = vec![("artist_name", artist), ("track_name", title), ("duration", dur.as_str())];
    if !album.is_empty() {
        q.push(("album_name", album));
    }
    if let Some(v) = http.get_json(&format!("{API}/get"), &q)?
        && let Ok(f) = serde_json::from_value::<Found>(v)
            && f.has_text() {
                return Ok(Some(f));
            }
    // Search: same artist and title, duration within 3 s; synced lyrics preferred.
    let Some(v) = http.get_json(&format!("{API}/search"), &[("artist_name", artist), ("track_name", title)])? else {
        return Ok(None);
    };
    let list: Vec<Found> = serde_json::from_value(v).unwrap_or_default();
    let (ak, tk) = (name_key(artist), name_key(title));
    let best = list
        .into_iter()
        .filter(|f| f.has_text())
        .filter(|f| name_key(&f.artist_name) == ak && name_key(&f.track_name) == tk)
        .filter(|f| f.duration.is_none_or(|d| (d - duration_secs).abs() <= 3.0))
        .max_by_key(|f| (f.synced_lyrics.is_some(), f.duration.is_some()));
    Ok(best)
}
