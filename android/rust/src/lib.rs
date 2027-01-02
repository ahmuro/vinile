//! What the Android app calls in Rust, through UniFFI. The app itself is Kotlin (`android/app`);
//! the library, the history and the sync are the same code as on the desktop (`crates/*`).

uniffi::setup_scaffolding!();

pub mod core;
mod log;
pub mod shelf;

pub use crate::core::Core;

#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum CoreError {
    #[error("{0:#}")]
    Any(#[from] anyhow::Error),
}
