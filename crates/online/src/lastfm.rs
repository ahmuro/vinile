//! The Last.fm API, spoken by Last.fm and by Libre.fm: desktop authentication, "now playing",
//! scrobbling (batches of up to 50) and reading the user's history (to import play counts).
//! Last.fm needs the user's own API key and secret; Libre.fm takes any.

use md5::{Digest, Md5};
use serde_json::Value;

use crate::Http;
pub use crate::scrobble::{Played, Scrobble, ServiceError as LastFmError, TrackInfo};

/// Where a Last.fm-compatible service lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    pub api: &'static str,
    /// The page that asks the user to allow access (`?api_key=…&token=…` is appended).
    pub auth: &'static str,
    /// Names in replies are HTML-escaped (`&amp;`): Libre.fm does this.
    pub escaped_names: bool,
}

pub const LASTFM: Endpoint = Endpoint { api: "https://ws.audioscrobbler.com/2.0/", auth: "https://www.last.fm/api/auth/", escaped_names: false };
pub const LIBREFM: Endpoint = Endpoint { api: "https://libre.fm/2.0/", auth: "https://libre.fm/api/auth/", escaped_names: true };

#[derive(Debug, Clone)]
pub struct Credentials {
    pub key: String,
    pub secret: String,
}

/// Undo the HTML escaping Libre.fm puts on names.
pub fn unescape_html(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let entity = rest.find(';').filter(|&j| j <= 10).map(|j| &rest[1..j]);
        let ch = entity.and_then(|e| match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => {
                let n = e.strip_prefix('#')?;
                let code = match n.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok()?,
                    None => n.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (ch, entity) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &rest[e.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

type Result<T> = std::result::Result<T, LastFmError>;

/// `api_sig`: every parameter except `format`/`callback`, sorted by name, as name+value, then
/// the secret; MD5 in hex.
pub fn signature(params: &[(String, String)], secret: &str) -> String {
    let mut p: Vec<&(String, String)> = params.iter().filter(|(k, _)| k != "format" && k != "callback").collect();
    p.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h = Md5::new();
    for (k, v) in p {
        h.update(k.as_bytes());
        h.update(v.as_bytes());
    }
    h.update(secret.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn check(status: u16, v: &Value) -> Result<()> {
    if let Some(code) = v["error"].as_i64() {
        let msg = v["message"].as_str().unwrap_or("").to_string();
        return Err(match code {
            9 => LastFmError::BadSession,
            14 => LastFmError::NotAuthorized,
            8 | 11 | 16 | 29 => LastFmError::Temporary(msg),
            // Since 1 December 2026, Last.fm answers 33 for any method but scrobbling and
            // sign-in unless the key's owner has an active Pro subscription.
            33 => LastFmError::Key(format!("this needs the API key's owner to have an active Last.fm Pro subscription (error {code})")),
            // Invalid key, wrong secret (bad signature), suspended key.
            10 | 13 | 26 => LastFmError::Key(format!("{msg} (error {code})")),
            _ => LastFmError::Permanent(format!("{msg} (error {code})")),
        });
    }
    match status {
        200..=299 => Ok(()),
        500..=599 => Err(LastFmError::Temporary(format!("HTTP {status}"))),
        _ => Err(LastFmError::Permanent(format!("HTTP {status}"))),
    }
}

pub struct LastFm<'a> {
    http: &'a Http,
    creds: &'a Credentials,
    at: Endpoint,
}

impl<'a> LastFm<'a> {
    pub fn new(http: &'a Http, creds: &'a Credentials, at: Endpoint) -> Self {
        LastFm { http, creds, at }
    }

    fn signed(&self, method: &str, mut params: Vec<(String, String)>) -> Vec<(String, String)> {
        params.push(("method".into(), method.into()));
        params.push(("api_key".into(), self.creds.key.clone()));
        let sig = signature(&params, &self.creds.secret);
        params.push(("api_sig".into(), sig));
        params.push(("format".into(), "json".into()));
        params
    }

    fn post(&self, method: &str, params: Vec<(String, String)>) -> Result<Value> {
        let form = self.signed(method, params);
        let r = self.http.post_form(self.at.api, &form).map_err(|e| LastFmError::Temporary(format!("{e:#}")))?;
        check(r.status, &r.json)?;
        Ok(r.json)
    }

    fn get(&self, params: &[(&str, &str)]) -> Result<Value> {
        let mut q: Vec<(&str, &str)> = params.to_vec();
        q.push(("api_key", &self.creds.key));
        q.push(("format", "json"));
        let r = self.http.get_reply(self.at.api, &q).map_err(|e| LastFmError::Temporary(format!("{e:#}")))?;
        check(r.status, &r.json)?;
        Ok(r.json)
    }

    /// Step 1 of the desktop flow: a token to approve in the browser.
    pub fn get_token(&self) -> Result<String> {
        let v = self.post("auth.getToken", Vec::new())?;
        v["token"].as_str().map(str::to_string).ok_or_else(|| LastFmError::Permanent("no token".into()))
    }

    pub fn auth_url(&self, token: &str) -> String {
        format!("{}?api_key={}&token={token}", self.at.auth, self.creds.key)
    }

    /// Step 2: once approved, the session key and the user name.
    pub fn get_session(&self, token: &str) -> Result<(String, String)> {
        let v = self.post("auth.getSession", vec![("token".into(), token.into())])?;
        let s = &v["session"];
        match (s["name"].as_str(), s["key"].as_str()) {
            (Some(n), Some(k)) => Ok((n.to_string(), k.to_string())),
            _ => Err(LastFmError::Permanent("no session in the reply".into())),
        }
    }

    fn track_params(t: &TrackInfo, suffix: &str) -> Vec<(String, String)> {
        let mut p = vec![(format!("artist{suffix}"), t.artist.clone()), (format!("track{suffix}"), t.title.clone())];
        if !t.album.is_empty() {
            p.push((format!("album{suffix}"), t.album.clone()));
        }
        if !t.album_artist.is_empty() && t.album_artist != t.artist {
            p.push((format!("albumArtist{suffix}"), t.album_artist.clone()));
        }
        if let Some(d) = t.duration_secs {
            p.push((format!("duration{suffix}"), d.to_string()));
        }
        if let Some(n) = t.track_number {
            p.push((format!("trackNumber{suffix}"), n.to_string()));
        }
        p
    }

    pub fn update_now_playing(&self, sk: &str, t: &TrackInfo) -> Result<()> {
        let mut p = Self::track_params(t, "");
        p.push(("sk".into(), sk.into()));
        self.post("track.updateNowPlaying", p).map(|_| ())
    }

    /// Up to 50 scrobbles; returns how many Last.fm accepted (the rest it ignored for good,
    /// e.g. too old or filtered).
    pub fn scrobble(&self, sk: &str, items: &[Scrobble]) -> Result<usize> {
        let mut p = Vec::new();
        for (i, s) in items.iter().take(50).enumerate() {
            let suffix = format!("[{i}]");
            p.extend(Self::track_params(&s.track, &suffix));
            p.push((format!("timestamp{suffix}"), s.timestamp.to_string()));
        }
        p.push(("sk".into(), sk.into()));
        let v = self.post("track.scrobble", p)?;
        let accepted = &v["scrobbles"]["@attr"]["accepted"];
        Ok(accepted.as_u64().or_else(|| accepted.as_str().and_then(|s| s.parse().ok())).unwrap_or(0) as usize)
    }

    /// One page (200 entries) of the user's history, newest first, played before `to`
    /// (unix seconds). Returns the entries and the number of pages.
    pub fn recent_tracks(&self, user: &str, page: u32, to: Option<i64>) -> Result<(Vec<Played>, u32)> {
        let page_s = page.to_string();
        let to_s = to.map(|t| t.to_string()).unwrap_or_default();
        let mut q = vec![("method", "user.getRecentTracks"), ("user", user), ("limit", "200"), ("page", page_s.as_str())];
        if to.is_some() {
            q.push(("to", to_s.as_str()));
        }
        let v = self.get(&q)?;
        let rt = &v["recenttracks"];
        let pages = rt["@attr"]["totalPages"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0);
        let list = match &rt["track"] {
            Value::Array(a) => a.clone(),
            o @ Value::Object(_) => vec![o.clone()],
            _ => Vec::new(),
        };
        let name = |s: &str| if self.at.escaped_names { unescape_html(s) } else { s.to_string() };
        let played = list
            .iter()
            .filter(|t| t["@attr"]["nowplaying"].as_str() != Some("true"))
            .filter_map(|t| {
                Some(Played {
                    artist: name(t["artist"]["#text"].as_str()?),
                    title: name(t["name"].as_str()?),
                    album: name(t["album"]["#text"].as_str().unwrap_or("")),
                    timestamp: t["date"]["uts"].as_str()?.parse().ok()?,
                })
            })
            .collect();
        Ok((played, pages))
    }
}

#[cfg(test)]
mod tests {
    use super::{LastFmError, check, signature, unescape_html};
    use serde_json::json;

    #[test]
    fn key_refusals_are_not_the_plays_fault() {
        let pro = json!({"message": "Pro Required - The owner of this API key must have an active Pro subscription to call this method", "error": 33});
        assert!(matches!(check(200, &pro), Err(LastFmError::Key(m)) if m.contains("Pro")));
        for code in [10, 13, 26] {
            assert!(matches!(check(403, &json!({"message": "x", "error": code})), Err(LastFmError::Key(_))));
        }
        assert!(matches!(check(400, &json!({"message": "Invalid parameters", "error": 6})), Err(LastFmError::Permanent(_))));
        assert!(matches!(check(200, &json!({"message": "busy", "error": 29})), Err(LastFmError::Temporary(_))));
    }

    #[test]
    fn unescapes_libre_fm_names() {
        assert_eq!(unescape_html("Lucky Ball &amp; Chain"), "Lucky Ball & Chain");
        assert_eq!(unescape_html("&quot;Q&quot; &#39;s&#x27; &lt;3"), "\"Q\" 's' <3");
        assert_eq!(unescape_html("AT&T & co; &bogus; &"), "AT&T & co; &bogus; &");
        assert_eq!(unescape_html("Björk"), "Björk");
    }

    #[test]
    fn signs_like_last_fm() {
        // md5("api_keyxxxxmethodauth.getTokenSECRET"), `format` excluded.
        let p = vec![
            ("method".to_string(), "auth.getToken".to_string()),
            ("api_key".to_string(), "xxxx".to_string()),
            ("format".to_string(), "json".to_string()),
        ];
        let expected = {
            use md5::{Digest, Md5};
            let d = Md5::digest(b"api_keyxxxxmethodauth.getTokenSECRET");
            d.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        assert_eq!(signature(&p, "SECRET"), expected);
    }
}
