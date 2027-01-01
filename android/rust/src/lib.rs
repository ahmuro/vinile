//! What the Android app calls in Rust, through UniFFI. So far this is the proof of step 1
//! (notes/android-plan.md): reading the desktop's database, receiving files, and trying out
//! what Android allows in the shared Music folder.

uniffi::setup_scaffolding!();

pub mod files;
pub mod library;
pub mod receiver;
pub mod wire;

#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum CoreError {
    #[error("{0:#}")]
    Any(#[from] anyhow::Error),
}
