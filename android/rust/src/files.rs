//! Tries what an app may do in the shared Music folder, one step at a time, and says what
//! happened. Every file it makes starts with "vinile-probe".

use std::fs;
use std::io::Write;
use std::path::Path;

use crate::CoreError;

fn said<T: std::fmt::Debug>(out: &mut Vec<String>, what: &str, r: std::io::Result<T>) {
    out.push(match r {
        Ok(v) => format!("ok    {what}: {v:?}").chars().take(200).collect(),
        Err(e) => format!("FAIL  {what}: {e}"),
    });
}

fn write(p: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = fs::File::create(p)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Make, rename, change and delete files of several kinds in `dir`.
#[uniffi::export]
pub fn probe_writing(dir: String, mp3: Vec<u8>) -> Vec<String> {
    let d = Path::new(&dir);
    let mut out = Vec::new();
    said(&mut out, "make the folder", fs::create_dir_all(d));
    for name in [
        "vinile-probe.mp3", "vinile-probe.m4a", "vinile-probe.flac", "vinile-probe.m3u8", "vinile-probe.m3u",
        ".vinile-probe-hidden.mp3", "vinile-probe.mp3.part", "vinile-probe.tmp", "vinile-probe.jpg", "vinile-probe.lrc",
        "vinile-probe Ñandú — “ü”.mp3", "vinile-probe with: colon?.mp3",
    ] {
        let body: &[u8] = if name.contains(".m3u") { b"#EXTM3U\nvinile-probe.mp3\n" } else { &mp3 };
        said(&mut out, &format!("write {name}"), write(&d.join(name), body));
    }
    let (a, b) = (d.join("vinile-probe-a.mp3"), d.join("vinile-probe-b.mp3"));
    said(&mut out, "write a", write(&a, &mp3));
    said(&mut out, "rename a to b", fs::rename(&a, &b));
    said(&mut out, "write a again", write(&a, &mp3));
    said(&mut out, "rename a over b", fs::rename(&a, &b));
    let (pa, pb) = (d.join("vinile-probe-new.m3u8"), d.join("vinile-probe.m3u8"));
    said(&mut out, "write a new playlist", write(&pa, b"#EXTM3U\n#changed\nvinile-probe.mp3\n"));
    said(&mut out, "rename it over the old playlist", fs::rename(&pa, &pb));
    said(&mut out, "read the playlist back", fs::read_to_string(&pb));
    let when = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    said(&mut out, "set a file's date", fs::File::options().write(true).open(&b).and_then(|f| f.set_modified(when)));
    said(&mut out, "its date now", fs::metadata(&b).and_then(|m| m.modified()).map(|t| t == when));
    said(&mut out, "make a folder inside", fs::create_dir_all(d.join("vinile-probe-folder")));
    said(&mut out, "write in it", write(&d.join("vinile-probe-folder/vinile-probe.mp3"), &mp3));
    said(&mut out, "delete b", fs::remove_file(&b));
    out.extend(probe_reading(dir));
    out
}

/// What can be seen, read, changed and deleted of what is there (after a reinstall, say).
/// Changes only files called "vinile-probe…".
#[uniffi::export]
pub fn probe_reading(dir: String) -> Vec<String> {
    let d = Path::new(&dir);
    let mut out = Vec::new();
    let mut names: Vec<String> = match fs::read_dir(d) {
        Ok(r) => r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(e) => return vec![format!("FAIL  list the folder: {e}")],
    };
    names.sort();
    out.push(format!("list: {} entries", names.len()));
    for n in names.iter().filter(|n| n.starts_with("vinile-probe") || n.starts_with(".vinile-probe")) {
        if d.join(n).is_file() {
            said(&mut out, &format!("read {n}"), fs::read(d.join(n)).map(|b| b.len()));
        }
    }
    out
}

/// After a reinstall: overwrite, replace and delete files the old installation made.
#[uniffi::export]
pub fn probe_changing(dir: String, mp3: Vec<u8>) -> Vec<String> {
    let d = Path::new(&dir);
    let mut out = probe_reading(dir.clone());
    said(&mut out, "open the old mp3 for writing", fs::File::options().write(true).open(d.join("vinile-probe.mp3")).map(|_| ()));
    let new = d.join("vinile-probe-new.mp3");
    said(&mut out, "write a new mp3", write(&new, &mp3));
    said(&mut out, "rename it over the old mp3", fs::rename(&new, d.join("vinile-probe.mp3")));
    said(&mut out, "delete the old m4a", fs::remove_file(d.join("vinile-probe.m4a")));
    let new = d.join("vinile-probe-new.m3u8");
    said(&mut out, "write a new playlist", write(&new, b"#EXTM3U\n#after\n"));
    said(&mut out, "rename it over the old playlist", fs::rename(&new, d.join("vinile-probe.m3u8")));
    said(&mut out, "read the playlist", fs::read_to_string(d.join("vinile-probe.m3u8")));
    out
}

/// Delete what the probes made.
#[uniffi::export]
pub fn probe_cleanup(dir: String) -> Vec<String> {
    let d = Path::new(&dir);
    let mut out = Vec::new();
    let _ = fs::remove_file(d.join("vinile-probe-folder/vinile-probe.mp3"));
    let _ = fs::remove_dir(d.join("vinile-probe-folder"));
    for e in fs::read_dir(d).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with("vinile-probe") || n.starts_with(".vinile-probe") {
            said(&mut out, &format!("delete {n}"), fs::remove_file(e.path()));
        }
    }
    out
}

#[uniffi::export]
pub fn checksum(path: String) -> Result<String, CoreError> {
    let b = fs::read(&path).map_err(anyhow::Error::from)?;
    Ok(format!("{:016x}", xxhash_rust::xxh3::xxh3_64(&b)))
}
