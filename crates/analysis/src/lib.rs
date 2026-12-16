//! Audio analysis: Essentia-compatible mel front end, Discogs-EffNet styles and mood heads, and
//! bliss features, from one decode of each file; then, in a second pass, MAEST embeddings for
//! similarity ([`maest`]). The networks can also run on the graphics card, through the
//! `vinile-gpu` helper ([`gpu`]).
pub mod effnet;
pub mod gpu;
pub mod maest;
pub mod mel;
pub mod models;
pub mod pipeline;
pub mod resample;

pub use effnet::{EMBEDDING_DIM, STYLE_DIM};
pub use pipeline::{Analyzer, Cancelled, MaestAnalysis, ModelUnavailable, Mood, TrackAnalysis, VERSION};

/// Discogs style names, in the order of the model's 400 outputs ("Rock---Shoegaze").
pub const STYLES: &str = include_str!("styles.txt");
