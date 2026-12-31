//! Builds the app's icons into the program as a GResource, so it finds them wherever it is
//! installed (or run from the build folder). Every file under `data/icons/hicolor/` goes in,
//! served at `/io/github/ahmuro/Vinile/icons/…`, which GTK searches for an app with this id.
//! Needs `glib-compile-resources` (part of GLib's development files, as GTK's are needed).
//!
//! Also finds which commit this is built from, for `src/version.rs`.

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

/// What git answers, run in this crate's folder. `None` without git, or if it can't tell.
fn git(args: &[&str]) -> Option<String> {
    // (No optional locks: looking must not write to the repository.)
    let out = Command::new("git").arg("--no-optional-locks").args(args).output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The commit's hash and date, and whether the source has changes that aren't in it. The hash
/// is empty if there's no telling.
fn commit() -> (String, String, bool) {
    // An archive of a commit (the Fedora package, GitHub's tarballs): git wrote it in this file
    // when making the archive (`.gitattributes`). In a clone it still has the placeholders.
    println!("cargo:rerun-if-changed=commit.txt");
    let noted = std::fs::read_to_string("commit.txt").unwrap_or_default();
    if let Some((hash, date)) = noted.trim().split_once(' ').filter(|(h, _)| !h.contains('$')) {
        return (hash.into(), date.into(), false);
    }
    // A clone. Only Vinile's own: a copy of the source can be inside another repository.
    let none = (String::new(), String::new(), false);
    if git(&["rev-parse", "--show-prefix"]).is_none_or(|p| p != "crates/app/") {
        return none;
    }
    let Some(hash) = git(&["rev-parse", "HEAD"]) else { return none };
    let date = git(&["log", "-1", "--format=%cs"]).unwrap_or_default();
    // Tests and examples aren't in the program.
    let changes = git(&["status", "--porcelain", "--", "../../Cargo.toml", "../../Cargo.lock", "..", ":(exclude,glob,top)crates/*/tests/**", ":(exclude,glob,top)crates/*/examples/**"]);

    // Look again after a commit or a checkout, and when anything in the program changes.
    let mut watch: Vec<PathBuf> = ["HEAD", "logs/HEAD"].iter().filter_map(|f| git(&["rev-parse", "--git-path", f])).map(PathBuf::from).collect();
    watch.extend(["../../Cargo.toml", "../../Cargo.lock"].map(PathBuf::from));
    for krate in std::fs::read_dir("..").into_iter().flatten().flatten() {
        watch.extend(std::fs::read_dir(krate.path()).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| !p.ends_with("tests") && !p.ends_with("examples")));
    }
    // (Cargo runs this every time for a file that doesn't exist.)
    for f in watch.iter().filter(|f| f.exists()) {
        println!("cargo:rerun-if-changed={}", f.display());
    }
    (hash, date, changes.is_some_and(|c| !c.is_empty()))
}

fn main() {
    let (hash, date, modified) = commit();
    println!("cargo:rustc-env=VINILE_COMMIT={}", hash.get(..7).unwrap_or_default());
    println!("cargo:rustc-env=VINILE_COMMIT_DATE={date}");
    println!("cargo:rustc-env=VINILE_MODIFIED={}", if modified { "yes" } else { "" });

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
