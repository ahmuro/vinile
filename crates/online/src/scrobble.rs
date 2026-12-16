//! What every scrobbling service shares: the track sent, a queued play, a history entry and
//! the kinds of failure the queue reacts to.

#[derive(Debug, Clone, Default)]
pub struct TrackInfo {
    pub artist: String,
    pub title: String,
    pub album: String,
    pub album_artist: String,
    pub duration_secs: Option<u32>,
    pub track_number: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Scrobble {
    pub track: TrackInfo,
    /// When playback started, unix seconds.
    pub timestamp: i64,
}

/// One entry of the user's history.
#[derive(Debug, Clone)]
pub struct Played {
    pub artist: String,
    pub title: String,
    pub album: String,
    pub timestamp: i64,
}

#[derive(Debug)]
pub enum ServiceError {
    /// The session or token is no longer valid: connect again.
    BadSession,
    /// The user has not approved the sign-in in the browser yet.
    NotAuthorized,
    /// Try again later (service offline, rate limit, network).
    Temporary(String),
    /// The service doesn't accept the app's API key, or its owner's account (Last.fm: an invalid
    /// or suspended key, a wrong secret, or Pro required). Nothing is wrong with the request
    /// itself: plays stay queued until the key works again.
    Key(String),
    /// A request the service will never accept (bad parameters).
    Permanent(String),
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServiceError::BadSession => write!(f, "the sign-in is no longer valid; connect again"),
            ServiceError::NotAuthorized => write!(f, "not approved in the browser yet"),
            ServiceError::Temporary(m) => write!(f, "the service is unavailable: {m}"),
            ServiceError::Key(m) => write!(f, "the service refused the API key: {m}"),
            ServiceError::Permanent(m) => write!(f, "the service refused the request: {m}"),
        }
    }
}

impl std::error::Error for ServiceError {}

fn is_latin(c: char) -> bool {
    c.is_ascii_alphabetic() || ('\u{00C0}'..='\u{024F}').contains(&c) || ('\u{1E00}'..='\u{1EFF}').contains(&c)
}

/// Words that mark a bracket as part of the name (a version or a credit), never a
/// romanization.
const KEEP_WORDS: &[&str] = &[
    "feat", "ft", "featuring", "with", "prod", "remix", "mix", "rmx", "live", "version", "ver", "edit", "acoustic", "instrumental",
    "inst", "remaster", "remastered", "demo", "cover", "tv", "size", "op", "ed", "off", "vocal", "karaoke", "bonus", "mono", "stereo",
    "radio", "extended", "original", "single", "album", "short", "long", "english", "japanese", "korean", "chinese", "from", "theme",
    "opening", "ending", "ost", "soundtrack", "session", "sessions", "unplugged", "reprise", "interlude", "intro", "outro", "part", "pt",
    "vol", "cd", "disc", "deluxe", "edition", "anniversary", "bootleg", "take",
];

/// A name as the scrobbling services (and LRCLIB) know it: a romanization or translation in
/// brackets after a name in another script is left out. "夜に駆ける (Yoru ni Kakeru)" →
/// "夜に駆ける". Versions and credits stay: "(Live)", "[Acoustic]", "(feat. …)", "(TV Size)".
pub fn without_romanization(s: &str) -> String {
    const PAIRS: [(char, char); 4] = [('(', ')'), ('[', ']'), ('（', '）'), ('【', '】')];
    let mut out = s.to_string();
    let mut from = 0;
    while let Some((open_at, open, close)) =
        out[from..].char_indices().find_map(|(i, c)| PAIRS.iter().find(|(o, _)| *o == c).map(|&(o, cl)| (from + i, o, cl)))
    {
        let inner_start = open_at + open.len_utf8();
        let Some(close_rel) = out[inner_start..].find(close) else { break };
        let close_at = inner_start + close_rel;
        let inner = &out[inner_start..close_at];
        let rest = format!("{}{}", &out[..open_at], &out[close_at + close.len_utf8()..]);
        let latin_only = inner.chars().any(|c| c.is_ascii_alphabetic()) && inner.chars().all(|c| !c.is_alphabetic() || is_latin(c));
        let other_script_outside = rest.chars().any(|c| c.is_alphabetic() && !is_latin(c));
        let tag = inner
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .any(|w| KEEP_WORDS.contains(&w.to_lowercase().as_str()));
        if latin_only && other_script_outside && !tag {
            out = rest;
            from = open_at;
        } else {
            from = close_at + close.len_utf8();
        }
    }
    let cleaned = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() { s.trim().to_string() } else { cleaned }
}

#[cfg(test)]
mod tests {
    use super::without_romanization as w;

    #[test]
    fn romanizations_go() {
        assert_eq!(w("夜に駆ける (Yoru ni Kakeru)"), "夜に駆ける");
        assert_eq!(w("ヨルシカ [Yorushika]"), "ヨルシカ");
        assert_eq!(w("東京 (Tōkyō) (Live)"), "東京 (Live)");
        assert_eq!(w("아이유 (IU)"), "아이유");
        assert_eq!(w("Кино (Kino)"), "Кино");
        assert_eq!(w("夜に駆ける（Yoru ni Kakeru）"), "夜に駆ける");
    }

    #[test]
    fn versions_and_credits_stay() {
        assert_eq!(w("Song (Acoustic)"), "Song (Acoustic)");
        assert_eq!(w("Song - Live"), "Song - Live");
        assert_eq!(w("残響散歌 (TV Size)"), "残響散歌 (TV Size)");
        assert_eq!(w("夜に駆ける (feat. Ikura)"), "夜に駆ける (feat. Ikura)");
        assert_eq!(w("夜に駆ける (Off Vocal)"), "夜に駆ける (Off Vocal)");
        assert_eq!(w("紅蓮華 (Inst.)"), "紅蓮華 (Inst.)");
    }

    #[test]
    fn latin_names_are_untouched() {
        assert_eq!(w("Yoru ni Kakeru (Romaji)"), "Yoru ni Kakeru (Romaji)");
        assert_eq!(w("Plastic Love (プラスティック・ラブ)"), "Plastic Love (プラスティック・ラブ)");
        assert_eq!(w("(((O)))"), "(((O)))");
        assert_eq!(w("Björk"), "Björk");
        assert_eq!(w("(Yoru)"), "(Yoru)");
    }
}
