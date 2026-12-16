//! Diagnose MP4 lyrics extraction at the ilst level.
use lofty::config::ParseOptions;
use lofty::mp4::{AtomIdent, Mp4File};
use lofty::prelude::*;
fn main() {
    for p in std::env::args().skip(1) {
        let mut f = std::fs::File::open(&p).unwrap();
        let mp4 = Mp4File::read_from(&mut f, ParseOptions::new().parsing_mode(lofty::config::ParsingMode::Relaxed)).unwrap();
        let ilst = mp4.ilst().unwrap();
        let atom = ilst.get(&AtomIdent::Fourcc(*b"\xa9lyr"));
        let n_atoms = ilst.len();
        let idents: Vec<String> = ilst.into_iter().map(|a| match a.ident() { AtomIdent::Fourcc(f) => String::from_utf8_lossy(&f[..]).into_owned(), AtomIdent::Freeform { name, .. } => format!("----:{name}") }).collect();
        println!("  parsed: {:?}", idents);
        let data: Vec<String> = atom.map(|a| a.data().map(|d| format!("{:?}", d).chars().take(60).collect::<String>()).collect()).unwrap_or_default();
        let tag: lofty::tag::Tag = ilst.clone().into();
        println!("{}: ilst atoms {} ©lyr={:?} → generic Lyrics={:?}", std::path::Path::new(&p).file_name().unwrap().to_string_lossy(), n_atoms, data, tag.get_string(ItemKey::Lyrics).map(|s| s.len()));
    }
}
