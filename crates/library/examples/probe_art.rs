//! Diagnose cover extraction for specific files.
use lofty::prelude::*;
fn main() {
    for p in std::env::args().skip(1) {
        let t = match lofty::read_from_path(&p) { Ok(t) => t, Err(e) => { println!("{p}: lofty error {e}"); continue } };
        let tags: Vec<String> = t.tags().iter().map(|t| format!("{:?}({} pics)", t.tag_type(), t.pictures().len())).collect();
        let tag = t.primary_tag().or_else(|| t.first_tag());
        let pic = tag.and_then(|t| t.pictures().first());
        let res = pic.map(|p| match image::load_from_memory(p.data()) {
            Ok(i) => format!("decoded {}x{} {:?}", i.width(), i.height(), p.mime_type()),
            Err(e) => format!("DECODE ERROR {e} mime={:?} len={} head={:02x?}", p.mime_type(), p.data().len(), &p.data()[..8.min(p.data().len())]),
        });
        println!("{}: tags {:?} primary={:?} → {:?}", std::path::Path::new(&p).file_name().unwrap().to_string_lossy(), tags, tag.map(|t| t.tag_type()), res);
    }
}
