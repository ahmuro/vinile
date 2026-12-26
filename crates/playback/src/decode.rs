//! File decoding on top of Symphonia.
//!
//! The decoder produces interleaved little-endian PCM in the *native* resolution of the source,
//! so the output stage can hand it to the audio server without any conversion:
//!
//! * FLAC/ALAC/PCM up to 16 bit → `S16`
//! * FLAC/ALAC/PCM above 16 bit → `S32` (Symphonia already left-aligns integer samples, so a
//!   24-bit sample `x` arrives as `x << 8`: shifting back down or passing through is lossless)
//! * lossy codecs (MP3, AAC, Vorbis) → `F32`, exactly what the codec produced
//!
//! Encoder delay/padding is trimmed (gapless): MP3 via the LAME/Xing header inside Symphonia,
//! AAC via the iTunes `iTunSMPB` tag, which this module reads and applies itself.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::audio::{Audio, GenericAudioBufferRef};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, RawValue};
use symphonia::core::units::{Time, Timestamp};

/// Sample encoding handed to the output stage (always interleaved, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcmFormat {
    S16,
    S32,
    F32,
}

impl PcmFormat {
    pub const fn bytes(self) -> usize {
        match self {
            PcmFormat::S16 => 2,
            PcmFormat::S32 | PcmFormat::F32 => 4,
        }
    }
}

/// What the output stage needs to open a stream for this source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamSpec {
    pub rate: u32,
    pub channels: u16,
    pub format: PcmFormat,
}

impl StreamSpec {
    pub const fn frame_bytes(&self) -> usize {
        self.format.bytes() * self.channels as usize
    }
}

/// Technical description of the opened file (shown in the player bar and the info panel).
#[derive(Debug, Clone)]
pub struct SourceInfo {
    pub codec: &'static str,
    pub lossless: bool,
    /// Bit depth of the source for lossless codecs (`None` for lossy codecs).
    pub bits_per_sample: Option<u32>,
    pub spec: StreamSpec,
    /// Playable frames after gapless trimming, if known.
    pub total_frames: Option<u64>,
    /// Frames trimmed from the start / end (encoder delay / padding).
    pub trim_start: u64,
    pub trim_end: u64,
    /// ReplayGain applied to the samples, in dB (`None`: the samples are untouched).
    pub gain_db: Option<f32>,
}

impl SourceInfo {
    pub fn duration_secs(&self) -> Option<f64> {
        self.total_frames.map(|f| f as f64 / self.spec.rate as f64)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DecoderOptions {
    /// Verify the decoded audio against the container's checksum (FLAC STREAMINFO MD5).
    /// Requires decoding from the very start without seeking.
    pub verify: bool,
    /// Linear gain to apply (ReplayGain). Output becomes 32-bit float; `None` keeps the
    /// decoder's samples untouched.
    pub gain: Option<f32>,
}

/// Sample rates music comes in, with room to spare (the highest, 768 kHz, is DSD turned into
/// PCM). Everything after the decoder is sized by the rate and the channels, and those are only
/// numbers in the file: at "1 Hz" the resampler for analysis would make 16,000 samples of each
/// one, and at "4 GHz" the playback buffer would not fit in memory.
const RATES: std::ops::RangeInclusive<u32> = 1_000..=768_000;
/// More than any real layout has (22.2 surround is 24).
const MAX_CHANNELS: usize = 32;

pub struct Decoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<symphonia::core::units::TimeBase>,
    info: SourceInfo,
    /// Manual trimming for codecs Symphonia does not trim itself (AAC/iTunSMPB).
    manual_trim: Option<ManualTrim>,
    /// Frames already handed out, counted after trimming (= playback position).
    position: u64,
    gain: Option<f32>,
}

#[derive(Debug, Clone, Copy)]
struct ManualTrim {
    /// Decoded frames to drop at the very start.
    skip: u64,
    /// Valid frames in the whole file (stop after this many).
    valid: u64,
    /// Decoded frames seen so far, *including* the skipped ones.
    seen: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported or corrupt file: {0}")]
    Symphonia(#[from] SymError),
    #[error("no decodable audio track")]
    NoTrack,
    #[error("unsupported or corrupt file: {0}")]
    Corrupt(&'static str),
}

/// Run a step of the decoding library, turning a panic (a damaged file can trip one) into an
/// error for this file: the file is skipped, the thread decoding it carries on.
fn guarded<T>(f: impl FnOnce() -> Result<T, DecodeError>) -> Result<T, DecodeError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(Err(DecodeError::Corrupt("the decoder failed on it")))
}

impl Decoder {
    pub fn open(path: &Path, opts: DecoderOptions) -> Result<Self, DecodeError> {
        guarded(|| Self::open_unguarded(path, opts))
    }

    fn open_unguarded(path: &Path, opts: DecoderOptions) -> Result<Self, DecodeError> {
        // Read-only open; the music library is never written to.
        let mut file = File::open(path)?;
        let start = after_id3(&mut file)?;
        file.rewind()?;
        let mut mss = MediaSourceStream::new(Box::new(file), Default::default());
        mss.seek(SeekFrom::Start(start))?;

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }

        let mut format = symphonia::default::get_probe().probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )?;

        let track = format.default_track(TrackType::Audio).ok_or(DecodeError::NoTrack)?;
        let track_id = track.id;
        let time_base = track.time_base;
        let codec_params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or(DecodeError::NoTrack)?
            .clone();
        let num_frames = track.num_frames;
        let (delay, padding) = (track.delay.unwrap_or(0) as u64, track.padding.unwrap_or(0) as u64);

        let decoder = symphonia::default::get_codecs().make_audio_decoder(
            &codec_params,
            &{
                let mut o = AudioDecoderOptions::default();
                o.gapless = true;
                o.verify = opts.verify;
                o
            },
        )?;

        let codec = codec_name(&*decoder);
        let lossless = matches!(codec, "FLAC" | "ALAC" | "PCM" | "WavPack");
        let bits = codec_params.bits_per_sample;
        // The decoder's own parameters first: for AAC they come from the AudioSpecificConfig.
        // The MP4 sample entry stores the rate in 16 bits, so a 96 kHz AAC file says 48000
        // there (playing it at that rate halves the speed).
        let dparams = decoder.codec_params();
        let rate = dparams.sample_rate.or(codec_params.sample_rate).ok_or(DecodeError::NoTrack)?;
        let channels = dparams.channels.as_ref().or(codec_params.channels.as_ref()).map(|c| c.count()).unwrap_or(2);
        if !RATES.contains(&rate) {
            return Err(DecodeError::Corrupt("its sample rate makes no sense"));
        }
        if !(1..=MAX_CHANNELS).contains(&channels) {
            return Err(DecodeError::Corrupt("its number of channels makes no sense"));
        }
        let channels = channels as u16;

        let gain = opts.gain.filter(|g| (g - 1.0).abs() > 1e-6);
        let format_out = if gain.is_some() {
            PcmFormat::F32
        } else if lossless {
            match bits {
                Some(b) if b <= 16 => PcmFormat::S16,
                _ => PcmFormat::S32,
            }
        } else {
            PcmFormat::F32
        };

        // AAC in MP4: Symphonia does not apply iTunSMPB, so trim manually.
        let mut manual_trim = None;
        let mut trim_start = delay;
        let mut trim_end = padding;
        let mut total_frames = num_frames;
        if codec == "AAC" {
            // Apple's iTunSMPB first, then the MP4 edit list (ffmpeg-style files).
            let trim = find_itunsmpb(&mut *format)
                .map(|s| (s.delay, s.valid, Some(s.padding)))
                .or_else(|| {
                    crate::mp4_gapless::read_edit_list(path).map(|e| (e.skip, e.valid, None))
                });
            if let Some((skip, valid, padding)) = trim {
                manual_trim = Some(ManualTrim { skip, valid, seen: 0 });
                trim_start = skip;
                trim_end = padding.unwrap_or(0);
                total_frames = Some(valid);
            }
        }

        let info = SourceInfo {
            codec,
            lossless,
            bits_per_sample: if lossless { bits } else { None },
            spec: StreamSpec { rate, channels, format: format_out },
            total_frames,
            trim_start,
            trim_end,
            gain_db: gain.map(|g| 20.0 * g.log10()),
        };

        Ok(Decoder { format, decoder, track_id, time_base, info, manual_trim, position: 0, gain })
    }

    pub fn info(&self) -> &SourceInfo {
        &self.info
    }

    /// Playback position in frames (after trimming).
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Decode the next packet and append its PCM (in `info().spec.format`) to `out`.
    /// Returns the number of frames appended, or `None` at the end of the stream.
    pub fn next_block(&mut self, out: &mut Vec<u8>) -> Result<Option<usize>, DecodeError> {
        guarded(|| self.next_block_unguarded(out))
    }

    fn next_block_unguarded(&mut self, out: &mut Vec<u8>) -> Result<Option<usize>, DecodeError> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(None),
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let buf = match self.decoder.decode(&packet) {
                Ok(b) => b,
                // A damaged packet: skip it, keep playing.
                Err(SymError::DecodeError(e)) => {
                    tracing::warn!("skipping undecodable packet: {e}");
                    continue;
                }
                Err(e) => return Err(e.into()),
            };

            let frames = buf.frames();
            let (mut start, mut end) = (0usize, frames);
            if let Some(t) = &mut self.manual_trim {
                let first = t.seen;
                t.seen += frames as u64;
                // Drop priming frames.
                if first < t.skip {
                    start = ((t.skip - first) as usize).min(frames);
                }
                // Drop padding beyond the valid length.
                let valid_end = t.skip.saturating_add(t.valid);
                if t.seen > valid_end {
                    end = valid_end.saturating_sub(first) as usize;
                    end = end.max(start).min(frames);
                }
            }
            if start >= end {
                if self.manual_trim.is_some_and(|t| t.seen >= t.skip.saturating_add(t.valid)) {
                    return Ok(None);
                }
                continue;
            }

            let n = end - start;
            match self.gain {
                Some(g) => write_gained(&buf, start, end, g, out),
                None => write_interleaved(&buf, start, end, self.info.spec.format, out),
            }
            self.position += n as u64;
            return Ok(Some(n));
        }
    }

    /// Seek to `secs`. Returns the new position in frames.
    pub fn seek(&mut self, secs: f64) -> Result<u64, DecodeError> {
        guarded(|| self.seek_unguarded(secs))
    }

    fn seek_unguarded(&mut self, secs: f64) -> Result<u64, DecodeError> {
        let time = Time::try_from_secs_f64(secs.max(0.0)).unwrap_or_default();
        let seeked = self
            .format
            .seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(self.track_id) })?;
        self.decoder.reset();
        // Timestamps in this track's time base; for audio tracks this is 1/sample_rate.
        let frame = self.ts_to_frames(seeked.actual_ts);
        if let Some(t) = &mut self.manual_trim {
            // `actual_ts` counts decoded frames from the start of the stream, priming included.
            t.seen = frame;
            self.position = frame.saturating_sub(t.skip);
        } else {
            self.position = frame;
        }
        Ok(self.position)
    }

    fn ts_to_frames(&self, ts: Timestamp) -> u64 {
        match self.time_base {
            Some(tb) => {
                let t = tb.calc_time_saturating(ts);
                let secs = t.as_secs_f64();
                (secs * self.info.spec.rate as f64).round().max(0.0) as u64
            }
            None => ts.get().max(0) as u64,
        }
    }

    /// Finish decoding; returns the checksum verification result if one was requested and the
    /// container provides one (FLAC MD5).
    pub fn finish(&mut self) -> Option<bool> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.decoder.finalize().verify_ok)).unwrap_or(None)
    }
}

fn codec_name(dec: &dyn AudioDecoder) -> &'static str {
    let short = dec.codec_info().short_name;
    match short {
        "flac" => "FLAC",
        "mp3" | "mpa" => "MP3",
        "aac" => "AAC",
        "alac" => "ALAC",
        "vorbis" => "Vorbis",
        s if s.starts_with("pcm") => "PCM",
        _ => "Other",
    }
}

struct ITunSmpb {
    delay: u64,
    padding: u64,
    valid: u64,
}

/// Parse the iTunes gapless tag: " 00000000 00000840 0000002D 000000000045B393 ...".
/// Fields: (reserved) delay padding valid_samples.
fn find_itunsmpb(format: &mut dyn FormatReader) -> Option<ITunSmpb> {
    let mut meta = format.metadata();
    let rev = meta.skip_to_latest()?;
    let tags = rev.media.tags.iter().chain(rev.per_track.iter().flat_map(|t| t.metadata.tags.iter()));
    for tag in tags {
        if !tag.raw.key.to_ascii_lowercase().contains("itunsmpb") {
            continue;
        }
        let RawValue::String(s) = &tag.raw.value else { continue };
        let fields: Vec<u64> =
            s.split_whitespace().filter_map(|f| u64::from_str_radix(f, 16).ok()).collect();
        if fields.len() >= 4 && fields[3] > 0 {
            return Some(ITunSmpb { delay: fields[1], padding: fields[2], valid: fields[3] });
        }
    }
    None
}

/// Frames `start..end` as 32-bit float scaled by `gain` (ReplayGain).
fn write_gained(buf: &GenericAudioBufferRef<'_>, start: usize, end: usize, gain: f32, out: &mut Vec<u8>) {
    let ch = buf.spec().channels().count();
    let mut tmp: Vec<f32> = Vec::new();
    buf.clone().copy_to_vec_interleaved(&mut tmp);
    out.reserve((end - start) * ch * 4);
    for s in &tmp[start * ch..end * ch] {
        out.extend_from_slice(&(s * gain).to_le_bytes());
    }
}

/// Interleave frames `start..end` of a decoded buffer into `out` as `fmt`, little-endian.
/// Integer → integer paths are exact; float sources stay float.
fn write_interleaved(
    buf: &GenericAudioBufferRef<'_>,
    start: usize,
    end: usize,
    fmt: PcmFormat,
    out: &mut Vec<u8>,
) {
    let n = end - start;
    match (buf, fmt) {
        (GenericAudioBufferRef::S32(b), PcmFormat::S32) => {
            interleave(*b, start, end, out, |s: i32| s.to_le_bytes())
        }
        (GenericAudioBufferRef::S32(b), PcmFormat::S16) => {
            // Left-aligned 16-bit data: the low 16 bits are zero, the shift is exact.
            interleave(*b, start, end, out, |s: i32| ((s >> 16) as i16).to_le_bytes())
        }
        (GenericAudioBufferRef::S16(b), PcmFormat::S16) => {
            interleave(*b, start, end, out, |s: i16| s.to_le_bytes())
        }
        (GenericAudioBufferRef::S16(b), PcmFormat::S32) => {
            interleave(*b, start, end, out, |s: i16| ((s as i32) << 16).to_le_bytes())
        }
        (GenericAudioBufferRef::F32(b), PcmFormat::F32) => {
            interleave(*b, start, end, out, |s: f32| s.to_le_bytes())
        }
        // Anything else (rare source formats): convert through Symphonia's generic path.
        _ => {
            let ch = buf.spec().channels().count();
            let sliced = buf.clone();
            match fmt {
                PcmFormat::F32 => {
                    let mut tmp: Vec<f32> = Vec::new();
                    sliced.copy_to_vec_interleaved(&mut tmp);
                    for s in &tmp[start * ch..end * ch] {
                        out.extend_from_slice(&s.to_le_bytes());
                    }
                }
                PcmFormat::S32 => {
                    let mut tmp: Vec<i32> = Vec::new();
                    sliced.copy_to_vec_interleaved(&mut tmp);
                    for s in &tmp[start * ch..end * ch] {
                        out.extend_from_slice(&s.to_le_bytes());
                    }
                }
                PcmFormat::S16 => {
                    let mut tmp: Vec<i16> = Vec::new();
                    sliced.copy_to_vec_interleaved(&mut tmp);
                    for s in &tmp[start * ch..end * ch] {
                        out.extend_from_slice(&s.to_le_bytes());
                    }
                }
            }
        }
    }
    debug_assert!(n > 0);
}

fn interleave<S, const N: usize>(
    buf: &symphonia::core::audio::AudioBuffer<S>,
    start: usize,
    end: usize,
    out: &mut Vec<u8>,
    enc: impl Fn(S) -> [u8; N],
) where
    S: symphonia::core::audio::sample::Sample + Copy,
{
    let planes: Vec<&[S]> = (0..buf.num_planes()).filter_map(|i| buf.plane(i)).collect();
    out.reserve((end - start) * planes.len() * N);
    for i in start..end {
        for p in &planes {
            out.extend_from_slice(&enc(p[i]));
        }
    }
}

/// Where the ID3v2 tags at the start of a file end (there may be several); 0 without any.
/// Symphonia would look for the audio byte by byte from the start of the file, and give up
/// after 1 MB: a song with a large cover would not play. On the way it could also take a piece
/// of the picture for audio.
fn after_id3(f: &mut File) -> io::Result<u64> {
    let len = f.metadata()?.len();
    let mut pos = 0;
    loop {
        let mut h = [0u8; 10];
        f.seek(SeekFrom::Start(pos))?;
        match f.read_exact(&mut h) {
            Ok(()) if &h[..3] == b"ID3" => {}
            Err(e) if e.kind() != io::ErrorKind::UnexpectedEof => return Err(e),
            _ => return Ok(pos),
        }
        let size = h[6..].iter().fold(0, |n, b| n << 7 | u64::from(b & 0x7f));
        let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
        let end = pos + 10 + size + footer;
        // A tag that says it is longer than the file: Symphonia's search may still find the audio.
        if end >= len {
            return Ok(pos);
        }
        pos = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16-bit WAV that says it has this rate and these channels, whatever they are.
    fn wav(rate: u32, channels: u16) -> Vec<u8> {
        let data = [0u8; 4096];
        let align = channels.wrapping_mul(2);
        let mut f = b"RIFF".to_vec();
        f.extend((36 + data.len() as u32).to_le_bytes());
        f.extend(b"WAVEfmt ");
        f.extend(16u32.to_le_bytes());
        f.extend([1, channels].map(u16::to_le_bytes).concat());
        f.extend([rate, rate.wrapping_mul(align as u32)].map(u32::to_le_bytes).concat());
        f.extend([align, 16].map(u16::to_le_bytes).concat());
        f.extend(b"data");
        f.extend((data.len() as u32).to_le_bytes());
        f.extend(data);
        f
    }

    #[test]
    fn a_rate_or_channel_count_that_makes_no_sense_is_refused() {
        let p = std::env::temp_dir().join(format!("vinile-decode-{}.wav", std::process::id()));
        let open = |rate, channels| {
            std::fs::write(&p, wav(rate, channels)).unwrap();
            Decoder::open(&p, DecoderOptions::default()).map(|d| d.info().spec)
        };
        for rate in [8_000, 44_100, 192_000, 768_000] {
            assert_eq!(open(rate, 2).unwrap().rate, rate);
        }
        assert_eq!(open(48_000, 8).unwrap().channels, 8);
        let refused = [(0, 2), (1, 2), (999, 1), (768_001, 2), (u32::MAX, 2), (44_100, 0), (44_100, 33), (44_100, 2_000)].map(|(r, c)| open(r, c).is_err());
        let _ = std::fs::remove_file(&p);
        assert_eq!(refused, [true; 8]);
    }

    /// `n` silent MP3 frames: 128 kbps, at 44.1 kHz or (`rate` = 4) 48 kHz.
    fn mp3(rate: u8, n: usize) -> Vec<u8> {
        let mut frame = vec![0u8; if rate == 4 { 384 } else { 417 }];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90 | rate, 0x64]);
        frame.repeat(n)
    }

    fn id3(body: &[u8], says: usize) -> Vec<u8> {
        let size = [21, 14, 7, 0].map(|s| (says >> s & 0x7f) as u8);
        [b"ID3\x04\0\0", &size[..], body].concat()
    }

    #[test]
    fn the_audio_is_found_after_tags_of_any_size() {
        let p = std::env::temp_dir().join(format!("vinile-decode-id3-{}.mp3", std::process::id()));
        let decode = |parts: &[&[u8]]| {
            std::fs::write(&p, parts.concat()).unwrap();
            let mut d = Decoder::open(&p, DecoderOptions::default()).map_err(|e| e.to_string())?;
            let (mut out, rate) = (Vec::new(), d.info().spec.rate);
            while d.next_block(&mut out).map_err(|e| e.to_string())?.is_some() {}
            Ok::<_, String>((rate, out.len()))
        };
        let audio = mp3(0, 40);
        let plain = decode(&[&audio]);
        assert_eq!(plain.as_ref().map(|p| p.0), Ok(44_100));
        let large = vec![0u8; 3 << 20];
        // What a picture can hold by chance: something that looks just like audio.
        let lookalike = [vec![1; 100], mp3(4, 20)].concat();
        let got = [
            decode(&[&id3(&large, large.len()), &audio]),
            decode(&[&id3(&lookalike, lookalike.len()), &audio]),
            decode(&[&id3(&large, large.len()), &id3(&lookalike, lookalike.len()), &audio]),
            // One that says it is longer than the file.
            decode(&[&id3(&[], 200 << 20), &audio]),
        ];
        let _ = std::fs::remove_file(&p);
        for (i, g) in got.iter().enumerate() {
            assert_eq!(g, &plain, "file {i}");
        }
    }
}
