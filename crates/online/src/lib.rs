//! Network services: LRCLIB lyrics, artist images (MusicBrainz → Deezer, Deezer search,
//! Wikidata/Commons, fanart.tv) and scrobbling (Last.fm, Libre.fm, ListenBrainz). Only network
//! code lives here: no database, no UI.
//!
//! Requests carry the app's name, version and project URL as User-Agent, nothing personal.
//! Everything is blocking; callers run it on worker threads.

pub mod http;
pub mod images;
pub mod lastfm;
pub mod listenbrainz;
pub mod lrclib;
pub mod scrobble;

pub use http::Http;

/// Lower-case ASCII letters and digits only ("The Beatles" → "beatles", "Björk" → "bjork"):
/// names compare equal only when they really are the same.
pub fn name_key(s: &str) -> String {
    let d = deunicode::deunicode(s).to_lowercase();
    let d = d.trim();
    let d = d.strip_prefix("the ").unwrap_or(d);
    d.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

#[cfg(test)]
mod tests {
    use super::name_key;

    #[test]
    fn keys() {
        assert_eq!(name_key("The Beatles"), "beatles");
        assert_eq!(name_key("Björk"), "bjork");
        assert_eq!(name_key("A.A. Williams"), "aawilliams");
        assert_ne!(name_key("Can"), name_key("Cann"));
    }
}
