//! Write the decoder's output (exactly what would be sent to the audio server) to a raw file.
use vinile_playback::decode::{Decoder, DecoderOptions};
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let mut d = Decoder::open(a[1].as_ref(), DecoderOptions::default())?;
    eprintln!("{:?}", d.info().spec);
    let mut out = Vec::new();
    while d.next_block(&mut out)?.is_some() {}
    std::fs::write(&a[2], out)?;
    Ok(())
}
