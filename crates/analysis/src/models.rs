//! The models analysis needs, where they come from, and how to check a download.
//!
//! MTG/Essentia models, CC BY-NC-SA 4.0 (https://essentia.upf.edu/models.html). Vinile
//! downloads them when analysis is turned on rather than shipping them.

use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

pub struct ModelFile {
    pub file: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

macro_rules! model {
    ($file:literal, $path:literal, $sha:literal, $size:literal) => {
        ModelFile { file: $file, url: concat!("https://essentia.upf.edu/models/", $path, $file), sha256: $sha, size: $size }
    };
}

pub const EFFNET: &str = "discogs-effnet-bsdynamic-1.onnx";

/// MAEST, for similarity (optional: Settings → Analysis), fetched apart from the others.
pub const MAEST: ModelFile = model!(
    "discogs-maest-30s-pw-2.onnx",
    "feature-extractors/maest/",
    "f914b27f066cbdfdf450bf2d373ff084c7bb7145812ef994f1c058cbdef79354",
    347686293
);

pub const MODELS: &[ModelFile] = &[
    model!("discogs-effnet-bsdynamic-1.onnx", "feature-extractors/discogs-effnet/", "a280825b334797cf677939db8cd5762c0392aedd0ca6415dbc1cd083f045e43c", 18027718),
    model!("mood_happy-discogs-effnet-1.onnx", "classification-heads/mood_happy/", "0ca322819ef137b4b87e9866bffe7370a630e6f1165184ec106326cef6f81e06", 514097),
    model!("mood_sad-discogs-effnet-1.onnx", "classification-heads/mood_sad/", "1a50d11c23181bdfdeabc7d6032a2dad829dfc19c3776d2ee57ef1724cb08805", 514093),
    model!("mood_relaxed-discogs-effnet-1.onnx", "classification-heads/mood_relaxed/", "8ba6515a1e5943a72b3b475e3a25fc7a2ff04142c3eaa6aa0716fca371efdfff", 514101),
    model!("mood_aggressive-discogs-effnet-1.onnx", "classification-heads/mood_aggressive/", "de36550b5d1660791ad732ed6de6ebfdc3e65dcf50b928b2578ddf103dbfb400", 514107),
    model!("mood_party-discogs-effnet-1.onnx", "classification-heads/mood_party/", "c50ac2106ec2f209dd04ad48756582df0e3f3512235310d1a4a3fcc453745f04", 514097),
    model!("danceability-discogs-effnet-1.onnx", "classification-heads/danceability/", "9ce9b8c44f1dd5df5ffc124e5d41d67acf254232c1b90c7e057e079ab7cead73", 514101),
    model!("mood_acoustic-discogs-effnet-1.onnx", "classification-heads/mood_acoustic/", "56b02abf772b9c1cf528e4d6521d6e09515cedccce47895ee5de8de33fbdf848", 514103),
    model!("mood_electronic-discogs-effnet-1.onnx", "classification-heads/mood_electronic/", "4cc09140d5b078cf39e55975a23cba813e6bd4014092b78e8c415fa32a382149", 514107),
];

/// The models page, for credits.
pub const INFO_URL: &str = "https://essentia.upf.edu/models.html";

pub fn total_size() -> u64 {
    MODELS.iter().map(|m| m.size).sum()
}

/// Models not (completely) in `dir` yet. Only sizes are checked here; downloads are checked
/// against their SHA-256 before they are put in place.
pub fn missing(dir: &Path) -> Vec<&'static ModelFile> {
    MODELS.iter().filter(|m| !present(dir, m)).collect()
}

pub fn present(dir: &Path, m: &ModelFile) -> bool {
    std::fs::metadata(dir.join(m.file)).is_ok_and(|md| md.len() == m.size)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Is the file at `path` exactly this model?
pub fn verify_file(path: &Path, m: &ModelFile) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => h.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    hex == m.sha256
}
