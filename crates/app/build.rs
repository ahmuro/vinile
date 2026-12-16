//! Builds the app's icons into the program as a GResource, so it finds them wherever it is
//! installed (or run from the build folder). Every file under `data/icons/hicolor/` goes in,
//! served at `/io/github/ahmuro/Vinile/icons/…`, which GTK searches for an app with this id.
//! Needs `glib-compile-resources` (part of GLib's development files, as GTK's are needed).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const PREFIX: &str = "/io/github/ahmuro/Vinile/icons";

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).expect("icons folder").flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|e| e == "svg") {
            out.push(p);
        }
    }
}

fn main() {
    let icons = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("data/icons/hicolor");
    println!("cargo:rerun-if-changed={}", icons.display());
    let mut list = Vec::new();
    files(&icons, &mut list);
    let mut xml = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gresources>\n  <gresource prefix=\"{PREFIX}\">\n");
    for f in &list {
        let rel = f.strip_prefix(&icons).unwrap().to_string_lossy().replace('\\', "/");
        writeln!(xml, "    <file compressed=\"true\" alias=\"{rel}\">{rel}</file>").unwrap();
    }
    xml.push_str("  </gresource>\n</gresources>\n");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let spec = out.join("vinile.gresource.xml");
    std::fs::write(&spec, xml).unwrap();
    let status = Command::new("glib-compile-resources")
        .arg("--sourcedir")
        .arg(&icons)
        .arg("--target")
        .arg(out.join("vinile.gresource"))
        .arg(&spec)
        .status()
        .expect("glib-compile-resources (GLib's development files) is needed to build Vinile");
    assert!(status.success(), "glib-compile-resources failed");
}
