//! Artist pictures, in the order of the plan:
//! 1. MusicBrainz ID → its URL relations → the exact Deezer artist → 1000 px picture.
//! 2. Deezer name search, accepted only on an exact (normalised) name match.
//! 3. Wikidata image (P18) on Wikimedia Commons, through the MusicBrainz relations.
//!
//! fanart.tv (optional personal key) supplies wide backgrounds for the artist hero.

use serde_json::Value;

use crate::{Http, name_key};

#[derive(Debug, Clone)]
pub struct Image {
    pub bytes: Vec<u8>,
    /// "deezer", "wikidata", "fanart.tv"
    pub source: &'static str,
    pub url: String,
}

/// Links found in an artist's MusicBrainz URL relations.
#[derive(Debug, Default, Clone)]
pub struct MbLinks {
    pub deezer: Option<String>,
    pub wikidata: Option<String>,
}

pub fn musicbrainz_links(http: &Http, mbid: &str) -> anyhow::Result<MbLinks> {
    let url = format!("https://musicbrainz.org/ws/2/artist/{mbid}");
    let Some(v) = http.get_json(&url, &[("inc", "url-rels"), ("fmt", "json")])? else {
        return Ok(MbLinks::default());
    };
    let mut links = MbLinks::default();
    for rel in v["relations"].as_array().into_iter().flatten() {
        let Some(res) = rel["url"]["resource"].as_str() else { continue };
        if let Some(id) = res.split("deezer.com/").nth(1).and_then(|r| r.split("artist/").nth(1)) {
            let id: String = id.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !id.is_empty() {
                links.deezer.get_or_insert(id);
            }
        }
        if let Some(q) = res.strip_prefix("https://www.wikidata.org/wiki/") {
            links.wikidata.get_or_insert(q.to_string());
        }
    }
    Ok(links)
}

/// Deezer's picture URL, unless it is the generic placeholder (an empty image hash).
fn deezer_picture(v: &Value) -> Option<String> {
    let url = v["picture_xl"].as_str().or_else(|| v["picture_big"].as_str())?;
    if url.contains("/artist//") || url.is_empty() {
        return None;
    }
    Some(url.to_string())
}

pub fn deezer_by_id(http: &Http, id: &str) -> anyhow::Result<Option<String>> {
    Ok(http.get_json(&format!("https://api.deezer.com/artist/{id}"), &[])?.as_ref().and_then(deezer_picture))
}

/// Deezer search, kept only when the name matches exactly (after normalising).
pub fn deezer_search(http: &Http, name: &str) -> anyhow::Result<Option<String>> {
    let Some(v) = http.get_json("https://api.deezer.com/search/artist", &[("q", name), ("limit", "10")])? else {
        return Ok(None);
    };
    let key = name_key(name);
    if key.is_empty() {
        return Ok(None);
    }
    let best = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["name"].as_str().is_some_and(|n| name_key(n) == key))
        .max_by_key(|a| a["nb_fan"].as_i64().unwrap_or(0));
    Ok(best.and_then(deezer_picture))
}

/// The Commons image (P18) of a Wikidata item, at 1000 px.
pub fn wikidata_image(http: &Http, qid: &str) -> anyhow::Result<Option<String>> {
    let url = format!("https://www.wikidata.org/wiki/Special:EntityData/{qid}.json");
    let Some(v) = http.get_json(&url, &[])? else { return Ok(None) };
    let file = v["entities"][qid]["claims"]["P18"][0]["mainsnak"]["datavalue"]["value"].as_str();
    Ok(file.map(|f| {
        let f = f.replace(' ', "_");
        format!("https://commons.wikimedia.org/wiki/Special:FilePath/{}?width=1000", percent(&f))
    }))
}

/// A wide background from fanart.tv (personal key), for the artist hero.
pub fn fanart_background(http: &Http, key: &FanartKey, mbid: &str) -> anyhow::Result<Option<String>> {
    let url = format!("https://webservice.fanart.tv/v3/music/{mbid}");
    let Some(v) = http.get_json(&url, &[(key.param, key.key.as_str())])? else { return Ok(None) };
    let best = v["artistbackground"]
        .as_array()
        .into_iter()
        .flatten()
        .max_by_key(|b| b["likes"].as_str().and_then(|l| l.parse::<i64>().ok()).unwrap_or(0));
    Ok(best.and_then(|b| b["url"].as_str()).map(str::to_string))
}

/// A fanart.tv key and how it is sent: a personal key as `client_key`, a project key as
/// `api_key` (the service takes either on its own).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanartKey {
    pub key: String,
    pub param: &'static str,
}

/// Whether fanart.tv takes this key, and as which kind: `None` if it refuses it both ways
/// (HTTP 401, "invalid API key"). Asks for one well-known artist (Radiohead), nothing of yours.
pub fn fanart_check(http: &Http, key: &str) -> anyhow::Result<Option<FanartKey>> {
    const URL: &str = "https://webservice.fanart.tv/v3/music/a74b1b7f-71a5-4011-9441-d0b5e4122711";
    for param in ["client_key", "api_key"] {
        match http.get_reply(URL, &[(param, key)])?.status {
            // 404: the key is fine, the artist has no images.
            200..=299 | 404 => return Ok(Some(FanartKey { key: key.to_string(), param })),
            401 | 403 => {}
            s => anyhow::bail!("fanart.tv answered HTTP {s}"),
        }
    }
    Ok(None)
}

/// The picture for an artist, trying every source in order.
pub fn artist_picture(http: &Http, name: &str, mbid: Option<&str>) -> anyhow::Result<Option<Image>> {
    let links = match mbid {
        Some(id) => musicbrainz_links(http, id).unwrap_or_else(|e| {
            tracing::debug!("musicbrainz {id}: {e:#}");
            MbLinks::default()
        }),
        None => MbLinks::default(),
    };
    let mut found: Option<(String, &'static str)> = None;
    if let Some(id) = &links.deezer {
        found = deezer_by_id(http, id)?.map(|u| (u, "deezer"));
    }
    if found.is_none() {
        found = deezer_search(http, name)?.map(|u| (u, "deezer"));
    }
    if found.is_none()
        && let Some(q) = &links.wikidata {
            found = wikidata_image(http, q)?.map(|u| (u, "wikidata"));
        }
    let Some((url, source)) = found else { return Ok(None) };
    let bytes = http.get_bytes(&url)?;
    Ok(Some(Image { bytes, source, url }))
}

fn percent(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Online: `cargo test -p vinile-online -- --ignored fanart`.
    #[test]
    #[ignore]
    fn fanart_refuses_a_made_up_key() {
        let http = Http::new();
        assert_eq!(fanart_check(&http, "00000000000000000000000000000000").unwrap(), None);
    }
}
