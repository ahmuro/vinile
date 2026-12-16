//! ListenBrainz: a user token (copied from listenbrainz.org/settings) is all it needs.
//! "Playing now", and listens sent one at a time or in batches (`import`).

use serde_json::{Value, json};

use crate::Http;
use crate::scrobble::{Scrobble, ServiceError, TrackInfo};

const API: &str = "https://api.listenbrainz.org/1/";
/// Where users find their token.
pub const TOKEN_PAGE: &str = "https://listenbrainz.org/settings/";

type Result<T> = std::result::Result<T, ServiceError>;

fn check(status: u16, v: &Value) -> Result<()> {
    let msg = || v["error"].as_str().or(v["message"].as_str()).unwrap_or("").to_string();
    match status {
        200..=299 => Ok(()),
        401 => Err(ServiceError::BadSession),
        429 | 500..=599 => Err(ServiceError::Temporary(format!("HTTP {status} {}", msg()).trim().to_string())),
        _ => Err(ServiceError::Permanent(format!("HTTP {status} {}", msg()).trim().to_string())),
    }
}

/// `track_metadata` for one track (empty fields left out, as ListenBrainz asks).
pub fn track_metadata(t: &TrackInfo) -> Value {
    let mut info = serde_json::Map::new();
    info.insert("media_player".into(), "Vinile".into());
    info.insert("submission_client".into(), "Vinile".into());
    info.insert("submission_client_version".into(), env!("CARGO_PKG_VERSION").into());
    if let Some(d) = t.duration_secs {
        info.insert("duration_ms".into(), (d as u64 * 1000).into());
    }
    if let Some(n) = t.track_number {
        info.insert("tracknumber".into(), n.to_string().into());
    }
    let mut m = serde_json::Map::new();
    m.insert("artist_name".into(), t.artist.clone().into());
    m.insert("track_name".into(), t.title.clone().into());
    if !t.album.is_empty() {
        m.insert("release_name".into(), t.album.clone().into());
    }
    m.insert("additional_info".into(), info.into());
    m.into()
}

/// The body of a submission: one listen is `single`, several are `import`.
pub fn listens_body(items: &[Scrobble]) -> Value {
    let payload: Vec<Value> = items.iter().map(|s| json!({ "listened_at": s.timestamp, "track_metadata": track_metadata(&s.track) })).collect();
    json!({ "listen_type": if items.len() == 1 { "single" } else { "import" }, "payload": payload })
}

pub struct ListenBrainz<'a> {
    http: &'a Http,
    token: &'a str,
}

impl<'a> ListenBrainz<'a> {
    pub fn new(http: &'a Http, token: &'a str) -> Self {
        ListenBrainz { http, token }
    }

    fn auth(&self) -> String {
        format!("Token {}", self.token)
    }

    /// The user name the token belongs to.
    pub fn validate(&self) -> Result<String> {
        let r = self
            .http
            .get_reply_with(&format!("{API}validate-token"), &[], &[("Authorization", &self.auth())])
            .map_err(|e| ServiceError::Temporary(format!("{e:#}")))?;
        check(r.status, &r.json)?;
        match (r.json["valid"].as_bool(), r.json["user_name"].as_str()) {
            (Some(true), Some(user)) => Ok(user.to_string()),
            _ => Err(ServiceError::BadSession),
        }
    }

    fn submit(&self, body: &Value) -> Result<()> {
        let r = self
            .http
            .post_json(&format!("{API}submit-listens"), body, &[("Authorization", &self.auth())])
            .map_err(|e| ServiceError::Temporary(format!("{e:#}")))?;
        check(r.status, &r.json)
    }

    pub fn playing_now(&self, t: &TrackInfo) -> Result<()> {
        self.submit(&json!({ "listen_type": "playing_now", "payload": [{ "track_metadata": track_metadata(t) }] }))
    }

    /// Up to 1000 listens in one request.
    pub fn listens(&self, items: &[Scrobble]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        self.submit(&listens_body(&items[..items.len().min(1000)]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies_follow_the_listenbrainz_format() {
        let t = TrackInfo { artist: "A".into(), title: "T".into(), album: String::new(), duration_secs: Some(200), track_number: Some(3), ..Default::default() };
        let one = listens_body(&[Scrobble { track: t.clone(), timestamp: 1_700_000_000 }]);
        assert_eq!(one["listen_type"], "single");
        assert_eq!(one["payload"][0]["listened_at"], 1_700_000_000);
        let m = &one["payload"][0]["track_metadata"];
        assert_eq!(m["artist_name"], "A");
        assert!(m.get("release_name").is_none(), "empty album left out");
        assert_eq!(m["additional_info"]["duration_ms"], 200_000);
        assert_eq!(m["additional_info"]["tracknumber"], "3");
        let two = listens_body(&[Scrobble { track: t.clone(), timestamp: 1 }, Scrobble { track: t, timestamp: 2 }]);
        assert_eq!(two["listen_type"], "import");
        assert_eq!(two["payload"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn statuses() {
        assert!(matches!(check(401, &Value::Null), Err(ServiceError::BadSession)));
        assert!(matches!(check(429, &Value::Null), Err(ServiceError::Temporary(_))));
        assert!(matches!(check(400, &json!({"error": "bad"})), Err(ServiceError::Permanent(m)) if m.contains("bad")));
        assert!(check(200, &Value::Null).is_ok());
    }
}
