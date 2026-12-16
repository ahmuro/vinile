//! Similarity search, radio and generated playlists over audio-analysis results (docs/design.md: Radio, and Home and generated playlists).
//!
//! Pure logic, no I/O: the app builds an [`Index`] from stored analysis and asks a [`Radio`]
//! for the next tracks. Tracks are identified by their library id (stable across reloads).

mod index;
pub mod mix;
mod radio;
mod rng;

pub use index::{Features, Index, Space};
pub use radio::{Radio, TrackMeta, Weights};
pub use rng::Rng;

/// Bliss feature positions used here (bliss-audio `AnalysisIndex`).
pub mod bliss {
    pub const TEMPO: usize = 0;
    pub const MEAN_LOUDNESS: usize = 8;

    /// bliss stores tempo as −1..1 over 0–206 BPM.
    pub fn bpm(tempo: f32) -> f32 {
        (tempo + 1.0) / 2.0 * 206.0
    }
}
