//! Reading tags and technical properties with lofty. Files are only ever opened for reading.

use std::path::Path;

use lofty::error::FileParseError;
use lofty::file::{FileType, TaggedFile};
use lofty::picture::PictureType;
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::Tag;

use crate::id3;
use crate::model::{self, Credit};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyricsKind {
    None = 0,
    Plain = 1,
    Synced = 2,
}

#[derive(Debug, Clone)]
pub struct TrackMeta {
    pub title: String,
    pub artist_display: String,
    pub credits: Vec<Credit>,
    pub album: Option<String>,
    pub album_artist_display: Option<String>,
    pub album_artist_credits: Vec<Credit>,
    pub compilation: bool,
    pub genre: Option<String>,
    pub track_no: Option<u32>,
    pub track_total: Option<u32>,
    pub disc_no: Option<u32>,
    pub disc_total: Option<u32>,
    pub year: Option<i32>,
    pub original_year: Option<i32>,
    pub duration_ms: i64,
    pub codec: &'static str,
    pub lossless: bool,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    pub bitrate: Option<u32>,
    pub composer: Option<String>,
    pub isrc: Option<String>,
    pub mb_recording_id: Option<String>,
    pub mb_release_group_id: Option<String>,
    pub rg_track_gain: Option<f64>,
    pub rg_track_peak: Option<f64>,
    pub rg_album_gain: Option<f64>,
    pub rg_album_peak: Option<f64>,
    pub lyrics: LyricsKind,
    /// Embedded front cover (raw image bytes).
    pub cover: Option<Vec<u8>>,
}

/// Every read of a file's tags goes through here: `lofty::read_from_path`, except that the
/// tags take a limited amount of memory, whatever the file says (see [`id3`]).
pub fn open(path: &Path) -> Result<TaggedFile, FileParseError> {
    let refused = if id3::is_oversized(path)? {
        None
    } else {
        match lofty::read_from_path(path) {
            Ok(t) => return Ok(t),
            // For a compressed frame, maybe.
            Err(e) => Some(e),
        }
    };
    match (id3::Plain::open(path)?, FileType::from_path(path), refused) {
        (Some(plain), Some(ty), _) => Probe::with_file_type(plain, ty).read(),
        (_, _, Some(e)) => Err(e),
        _ => Err(std::io::Error::other("its tags are too large").into()),
    }
}

/// The front cover embedded in a file, at its full size (the cover view). The file is only
/// read.
pub fn cover(path: &Path) -> Option<Vec<u8>> {
    let tagged = open(path).ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let pics = tag.pictures();
    pics.iter().find(|p| p.pic_type() == PictureType::CoverFront).or_else(|| pics.first()).map(|p| p.data().to_vec())
}

pub fn read(path: &Path) -> Result<TrackMeta, FileParseError> {
    let tagged = open(path)?;
    let props = tagged.properties();
    let (codec, lossless) = match tagged.file_type() {
        FileType::Flac => ("FLAC", true),
        FileType::Mpeg => ("MP3", false),
        FileType::Mp4 => {
            // MP4 can hold AAC or ALAC; lofty exposes the codec through the bit depth.
            if props.bit_depth().is_some() { ("ALAC", true) } else { ("AAC", false) }
        }
        FileType::Vorbis => ("Vorbis", false),
        FileType::Opus => ("Opus", false),
        FileType::Wav => ("WAV", true),
        FileType::Aiff => ("AIFF", true),
        _ => ("Audio", false),
    };

    let empty = Tag::new(tagged.primary_tag_type());
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag()).unwrap_or(&empty);
    let get = |k: ItemKey| tag.get_string(k).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let all = |k: ItemKey| tag.get_strings(k).map(str::to_string).collect::<Vec<_>>();

    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let artist_display = get(ItemKey::TrackArtist).unwrap_or_default();
    let credits = model::credits(&artist_display, &all(ItemKey::TrackArtists), &all(ItemKey::MusicBrainzArtistId));
    let album_artist_display = get(ItemKey::AlbumArtist);
    let album_artist_credits = album_artist_display
        .as_deref()
        .map(|d| model::credits(d, &[], &all(ItemKey::MusicBrainzReleaseArtistId)))
        .unwrap_or_default();
    let compilation = get(ItemKey::FlagCompilation).is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        || album_artist_display.as_deref().is_some_and(model::is_various);

    let (track_no, mut track_total) = get(ItemKey::TrackNumber).map(|s| model::parse_index(&s)).unwrap_or((None, None));
    if track_total.is_none() {
        track_total = get(ItemKey::TrackTotal).and_then(|s| s.parse().ok());
    }
    let (disc_no, mut disc_total) = get(ItemKey::DiscNumber).map(|s| model::parse_index(&s)).unwrap_or((None, None));
    if disc_total.is_none() {
        disc_total = get(ItemKey::DiscTotal).and_then(|s| s.parse().ok());
    }

    let year = get(ItemKey::RecordingDate)
        .or_else(|| get(ItemKey::Year))
        .or_else(|| get(ItemKey::ReleaseDate))
        .and_then(|d| model::parse_year(&d));
    let original_year = get(ItemKey::OriginalReleaseDate).and_then(|d| model::parse_year(&d)).or(year);

    let genre = all(ItemKey::Genre)
        .into_iter()
        .flat_map(|g| g.split(';').map(|s| s.trim().to_string()).collect::<Vec<_>>())
        .find(|g| !g.is_empty());

    let lyrics_text = get(ItemKey::Lyrics).or_else(|| get(ItemKey::UnsyncLyrics));
    let lyrics = match lyrics_text {
        None => LyricsKind::None,
        Some(t) if has_lrc_timestamps(&t) => LyricsKind::Synced,
        Some(_) => LyricsKind::Plain,
    };

    let pics = tag.pictures();
    let cover = pics
        .iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| pics.first())
        .map(|p| p.data().to_vec());

    let gain = |k: ItemKey| {
        get(k).and_then(|v| v.trim_end_matches("dB").trim_end_matches(" ").trim().parse::<f64>().ok())
    };

    let mut meta = TrackMeta {
        title: get(ItemKey::TrackTitle).unwrap_or(stem.clone()),
        artist_display,
        credits,
        album: get(ItemKey::AlbumTitle),
        album_artist_display,
        album_artist_credits,
        compilation,
        genre,
        track_no,
        track_total,
        disc_no,
        disc_total,
        year,
        original_year,
        duration_ms: props.duration().as_millis() as i64,
        codec,
        lossless,
        sample_rate: props.sample_rate(),
        bit_depth: if lossless { props.bit_depth() } else { None },
        channels: props.channels(),
        bitrate: props.audio_bitrate().or(props.overall_bitrate()),
        composer: get(ItemKey::Composer),
        isrc: get(ItemKey::Isrc),
        mb_recording_id: get(ItemKey::MusicBrainzRecordingId),
        mb_release_group_id: get(ItemKey::MusicBrainzReleaseGroupId),
        rg_track_gain: gain(ItemKey::ReplayGainTrackGain),
        rg_track_peak: gain(ItemKey::ReplayGainTrackPeak),
        rg_album_gain: gain(ItemKey::ReplayGainAlbumGain),
        rg_album_peak: gain(ItemKey::ReplayGainAlbumPeak),
        lyrics,
        cover,
    };
    if tagged.file_type() == FileType::Mp4
        && let Some(raw) = crate::mp4::read_ilst(path) {
            fill_from_raw_mp4(&mut meta, &raw, &stem);
        }
    Ok(meta)
}

/// Fill fields lofty could not read (it stops at the first malformed `ilst` atom).
fn fill_from_raw_mp4(m: &mut TrackMeta, raw: &crate::mp4::Ilst, stem: &str) {
    let text = |k: &str| raw.get(k).map(|s| s.trim().to_string());
    if m.title == stem
        && let Some(t) = text("\u{a9}nam") {
            m.title = t;
        }
    if m.artist_display.is_empty()
        && let Some(a) = text("\u{a9}ART") {
            m.artist_display = a;
        }
    if m.credits.is_empty() && !m.artist_display.is_empty() {
        let multi: Vec<String> = raw.freeform("ARTISTS").map(|s| vec![s.to_string()]).unwrap_or_default();
        let ids: Vec<String> = raw.freeform("MusicBrainz Artist Id").map(|s| vec![s.to_string()]).unwrap_or_default();
        m.credits = model::credits(&m.artist_display, &multi, &ids);
    }
    if m.album.is_none() {
        m.album = text("\u{a9}alb");
    }
    if m.album_artist_display.is_none() {
        m.album_artist_display = text("aART");
        if let Some(d) = &m.album_artist_display {
            let ids: Vec<String> = raw.freeform("MusicBrainz Album Artist Id").map(|s| vec![s.to_string()]).unwrap_or_default();
            m.album_artist_credits = model::credits(d, &[], &ids);
            m.compilation |= model::is_various(d);
        }
    }
    if let Some(c) = raw.compilation {
        m.compilation |= c;
    }
    if m.genre.is_none() {
        m.genre = text("\u{a9}gen").and_then(|g| g.split(';').next().map(|s| s.trim().to_string()));
    }
    if m.track_no.is_none()
        && let Some((n, t)) = raw.track {
            m.track_no = (n > 0).then_some(n);
            m.track_total = m.track_total.or((t > 0).then_some(t));
        }
    if m.disc_no.is_none()
        && let Some((n, t)) = raw.disc {
            m.disc_no = (n > 0).then_some(n);
            m.disc_total = m.disc_total.or((t > 0).then_some(t));
        }
    if m.year.is_none() {
        m.year = text("\u{a9}day").and_then(|d| model::parse_year(&d));
    }
    if let Some(y) = raw.freeform("ORIGINALDATE").and_then(model::parse_year)
        && (m.original_year.is_none() || m.original_year == m.year) {
            m.original_year = Some(y);
        }
    if m.original_year.is_none() {
        m.original_year = m.year;
    }
    if m.composer.is_none() {
        m.composer = text("\u{a9}wrt");
    }
    if m.isrc.is_none() {
        m.isrc = raw.freeform("ISRC").map(str::to_string);
    }
    if m.mb_recording_id.is_none() {
        m.mb_recording_id = raw.freeform("MusicBrainz Track Id").map(str::to_string);
    }
    if m.mb_release_group_id.is_none() {
        m.mb_release_group_id = raw.freeform("MusicBrainz Release Group Id").map(str::to_string);
    }
    if m.lyrics == LyricsKind::None
        && let Some(l) = text("\u{a9}lyr") {
            m.lyrics = if has_lrc_timestamps(&l) { LyricsKind::Synced } else { LyricsKind::Plain };
        }
    if m.cover.is_none() {
        m.cover = raw.cover.clone();
    }
}

/// The lyrics embedded in a file (any lyrics field; MP4 atoms lofty cannot read included).
/// Read when needed, never stored: the file stays the source.
pub fn read_lyrics(path: &Path) -> Option<String> {
    use lofty::prelude::*;
    let text = open(path).ok().and_then(|f| {
        let tag = f.primary_tag().or_else(|| f.first_tag())?;
        tag.get_string(ItemKey::Lyrics).or_else(|| tag.get_string(ItemKey::UnsyncLyrics)).map(str::to_string)
    });
    let text = text.or_else(|| {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        if !matches!(ext.as_str(), "m4a" | "mp4" | "m4b" | "aac") {
            return None;
        }
        crate::mp4::read_ilst(path)?.get("\u{a9}lyr").map(str::to_string)
    });
    text.filter(|t| !t.trim().is_empty())
}

/// LRC lines look like `[mm:ss.xx]text`; require a few to avoid false positives.
pub fn has_lrc_timestamps(text: &str) -> bool {
    text.lines()
        .filter(|l| {
            let b = l.trim_start().as_bytes();
            b.len() >= 7 && b[0] == b'[' && b[1].is_ascii_digit() && b[2].is_ascii_digit() && b[3] == b':'
        })
        .take(3)
        .count()
        >= 3
}

#[cfg(test)]
mod tests {
    #[test]
    fn lrc_detection() {
        assert!(super::has_lrc_timestamps("[00:00.00] ...\n[00:35.39] We wanted\n[00:38.51] \n"));
        assert!(!super::has_lrc_timestamps("Flies are buzzing around my head\n[Chorus]\nVultures"));
    }
}
