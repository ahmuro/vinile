//! Secrets (the Last.fm key, secret and session, the fanart.tv key, the key phones know this
//! computer by) live in the system keyring
//! (Secret Service, or the portal inside a sandbox), never in settings.json. Without a keyring
//! they go to a private file (mode 600) next to the settings, and Settings says so.
//!
//! Every call blocks (the keyring may ask to be unlocked): call from worker threads only.
//!
//! The app was called Sonance until 2026-12-12. Entries saved under that name are still read
//! (and removed with the new ones), and [`move_old_entries`] moves them to the new name.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

const APP: &str = "io.github.ahmuro.Vinile";
/// The app's id before the rename; its keyring entries are moved over.
const OLD_APP: &str = "io.github.sonance.Sonance";

/// The bits of a keyring the secrets need (tests use a stand-in, never the real keyring).
trait Store {
    /// Entries of app `app` (all, or the one called `name`): (name, secret).
    fn find(&self, app: &str, name: Option<&str>) -> Vec<(String, String)>;
    fn put(&self, app: &str, name: &str, secret: &str) -> anyhow::Result<()>;
    fn remove(&self, app: &str, name: &str) -> anyhow::Result<()>;
}

struct Keyring(oo7::Keyring);

impl Store for Keyring {
    fn find(&self, app: &str, name: Option<&str>) -> Vec<(String, String)> {
        let mut attrs = HashMap::from([("application", app)]);
        if let Some(n) = name {
            attrs.insert("name", n);
        }
        futures_lite::future::block_on(async {
            let mut out = Vec::new();
            for item in self.0.search_items(&attrs).await.unwrap_or_default() {
                let (Ok(a), Ok(secret)) = (item.attributes().await, item.secret().await) else { continue };
                if let (Some(n), Ok(v)) = (a.get("name"), String::from_utf8(secret.to_vec())) {
                    out.push((n.clone(), v));
                }
            }
            out
        })
    }

    fn put(&self, app: &str, name: &str, secret: &str) -> anyhow::Result<()> {
        let attrs = HashMap::from([("application", app), ("name", name)]);
        Ok(futures_lite::future::block_on(self.0.create_item(&format!("Vinile: {name}"), &attrs, secret, true))?)
    }

    fn remove(&self, app: &str, name: &str) -> anyhow::Result<()> {
        let attrs = HashMap::from([("application", app), ("name", name)]);
        Ok(futures_lite::future::block_on(self.0.delete(&attrs))?)
    }
}

fn keyring() -> anyhow::Result<Keyring> {
    Ok(Keyring(futures_lite::future::block_on(oo7::Keyring::new())?))
}

/// The entry under the new name, else under the old one. Asked in the order new, old, new:
/// the move (on another thread at start-up) writes the new entry before removing the old one,
/// so a move that happens between two of the reads can't hide the entry from all three.
fn lookup(s: &impl Store, name: &str) -> Option<String> {
    [APP, OLD_APP, APP].into_iter().find_map(|app| s.find(app, Some(name)).into_iter().next().map(|(_, v)| v))
}

/// Move entries saved under the old name to the new one (an entry already there wins), and
/// remove the old ones. Returns how many were moved.
fn move_entries(s: &impl Store) -> usize {
    let mut moved = 0;
    for (name, secret) in s.find(OLD_APP, None) {
        let have = !s.find(APP, Some(&name)).is_empty();
        if (have || s.put(APP, &name, &secret).is_ok()) && s.remove(OLD_APP, &name).is_ok() {
            moved += 1;
        }
    }
    moved
}

/// Move the keyring entries saved by Sonance to Vinile. Only for the normal profile: a test
/// run (`--data-dir`) shares the keyring and must not change it.
pub fn move_old_entries() {
    match keyring() {
        Ok(k) => {
            let n = move_entries(&k);
            if n > 0 {
                tracing::info!("moved {n} keyring entries from Sonance to Vinile");
            }
        }
        Err(e) => tracing::info!("keyring entries not moved yet: {e:#}"),
    }
}

pub struct Secrets {
    /// The fallback file (used only when the keyring is unavailable).
    file: PathBuf,
    /// Never the keyring, whether or not it is there.
    only_file: bool,
}

impl Secrets {
    pub fn new(config_dir: PathBuf) -> Secrets {
        Secrets { file: config_dir.join("secrets.json"), only_file: false }
    }

    /// For a secret that belongs to this profile alone: the keyring is shared with the others.
    pub fn in_file(config_dir: PathBuf) -> Secrets {
        Secrets { only_file: true, ..Secrets::new(config_dir) }
    }

    fn keyring(&self) -> anyhow::Result<Keyring> {
        anyhow::ensure!(!self.only_file, "this profile keeps them in its folder");
        keyring()
    }

    /// Whether the system keyring answers.
    pub fn keyring_available(&self) -> bool {
        self.keyring().is_ok()
    }

    pub fn get(&self, name: &str) -> Option<String> {
        if let Ok(k) = self.keyring()
            && let Some(v) = lookup(&k, name)
        {
            return Some(v);
        }
        match self.read_file() {
            Ok(mut f) => f.remove(name),
            Err(e) => {
                tracing::warn!("{e:#}");
                None
            }
        }
    }

    pub fn set(&self, name: &str, value: &str) -> anyhow::Result<()> {
        match self.keyring() {
            Ok(k) => {
                k.put(APP, name, value)?;
                // An entry under the old name would only be read if this one went away.
                let _ = k.remove(OLD_APP, name);
                // Never leave a copy in the file once the keyring holds it.
                if let Err(e) = self.change_file(|f| f.remove(name).is_some()) {
                    tracing::warn!("{name} is in the keyring now, but the file could not be cleared of it: {e:#}");
                }
                Ok(())
            }
            Err(e) => {
                tracing::warn!("no keyring ({e:#}); keeping {name} in {}", self.file.display());
                self.change_file(|f| {
                    f.insert(name.to_string(), value.to_string());
                    true
                })
            }
        }
    }

    pub fn delete(&self, name: &str) {
        if let Ok(k) = self.keyring() {
            // Under both names: a sign-out must not leave the old entry to be read back.
            let _ = k.remove(APP, name);
            let _ = k.remove(OLD_APP, name);
        }
        if let Err(e) = self.change_file(|f| f.remove(name).is_some()) {
            tracing::warn!("{name} is still in {}: {e:#}", self.file.display());
        }
    }

    /// Read the file, change it (`f` says whether it did) and write it back. One at a time:
    /// the pictures and the scrobbling threads both keep secrets there, and each would write
    /// back the file without what the other just added.
    fn change_file(&self, f: impl FnOnce(&mut HashMap<String, String>) -> bool) -> anyhow::Result<()> {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let mut m = self.read_file()?;
        if f(&mut m) { self.write_file(&m) } else { Ok(()) }
    }

    /// An error when the file is there but can't be read: taking it for empty, the next change
    /// would write it back without the secrets in it.
    fn read_file(&self) -> anyhow::Result<HashMap<String, String>> {
        use anyhow::Context;
        match std::fs::read(&self.file) {
            Ok(b) => serde_json::from_slice(&b).with_context(|| format!("{} is damaged", self.file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
            Err(e) => Err(e).with_context(|| format!("{} can't be read", self.file.display())),
        }
    }

    fn write_file(&self, m: &HashMap<String, String>) -> anyhow::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        if m.is_empty() {
            let _ = std::fs::remove_file(&self.file);
            return Ok(());
        }
        if let Some(d) = self.file.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = self.file.with_extension("json.tmp");
        let write = || -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
            // Owner-only even if a leftover temp file had other permissions.
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            f.write_all(&serde_json::to_vec(m)?)?;
            f.sync_all()?;
            std::fs::rename(&tmp, &self.file)
        };
        if let Err(e) = write() {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A keyring in memory: (app, name) → secret.
    #[derive(Default)]
    struct Fake(RefCell<HashMap<(String, String), String>>);

    impl Store for Fake {
        fn find(&self, app: &str, name: Option<&str>) -> Vec<(String, String)> {
            let m = self.0.borrow();
            let mut v: Vec<(String, String)> =
                m.iter().filter(|((a, n), _)| a == app && name.is_none_or(|x| x == n)).map(|((_, n), s)| (n.clone(), s.clone())).collect();
            v.sort();
            v
        }
        fn put(&self, app: &str, name: &str, secret: &str) -> anyhow::Result<()> {
            self.0.borrow_mut().insert((app.into(), name.into()), secret.into());
            Ok(())
        }
        fn remove(&self, app: &str, name: &str) -> anyhow::Result<()> {
            self.0.borrow_mut().remove(&(app.into(), name.into()));
            Ok(())
        }
    }

    #[test]
    fn two_threads_keep_secrets_in_the_file_at_once() {
        let dir = std::env::temp_dir().join(format!("vinile-secrets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // One each, as the pictures and the scrobbling threads have.
        let all = [Secrets::new(dir.clone()), Secrets::new(dir.clone())];
        std::thread::scope(|s| {
            for (w, secrets) in all.iter().enumerate() {
                s.spawn(move || {
                    for i in 0..20 {
                        secrets.change_file(|f| f.insert(format!("{w}-{i}"), "x".into()).is_none()).unwrap();
                    }
                });
            }
        });
        let kept = all[0].read_file().unwrap().len();
        // A file that can't be made out is left as it is, not written over.
        std::fs::write(&all[0].file, b"{\"lastfm-key\": \"abc").unwrap();
        let refused = all[0].change_file(|f| f.insert("new".into(), "x".into()).is_none()).is_err();
        let left = std::fs::read(&all[0].file).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(kept, 40);
        assert!(refused && left.ends_with(b"abc"));
    }

    #[test]
    fn old_entries_are_read_then_moved_never_over_newer_ones() {
        let k = Fake::default();
        k.put(OLD_APP, "lastfm-key", "old-key").unwrap();
        k.put(OLD_APP, "fanart-key", "old-fanart").unwrap();
        k.put(APP, "fanart-key", "new-fanart").unwrap();
        k.put("some.other.App", "lastfm-key", "not ours").unwrap();
        // Before the move: the old entry is read, the new one wins where both exist.
        assert_eq!(lookup(&k, "lastfm-key").as_deref(), Some("old-key"));
        assert_eq!(lookup(&k, "fanart-key").as_deref(), Some("new-fanart"));
        assert_eq!(lookup(&k, "listenbrainz"), None);
        assert_eq!(move_entries(&k), 2);
        assert!(k.find(OLD_APP, None).is_empty());
        assert_eq!(k.find(APP, None), vec![("fanart-key".into(), "new-fanart".into()), ("lastfm-key".into(), "old-key".into())]);
        assert_eq!(k.find("some.other.App", None).len(), 1);
        // Nothing left to move.
        assert_eq!(move_entries(&k), 0);
    }

    /// A keyring where the move runs just after the first look under the new name (as the
    /// start-up move can, on its own thread): the entry must still be found.
    struct MovesMidway {
        k: Fake,
        looked: std::cell::Cell<bool>,
    }

    impl Store for MovesMidway {
        fn find(&self, app: &str, name: Option<&str>) -> Vec<(String, String)> {
            let found = self.k.find(app, name);
            if app == APP && !self.looked.replace(true) {
                move_entries(&self.k);
            }
            found
        }
        fn put(&self, app: &str, name: &str, secret: &str) -> anyhow::Result<()> {
            self.k.put(app, name, secret)
        }
        fn remove(&self, app: &str, name: &str) -> anyhow::Result<()> {
            self.k.remove(app, name)
        }
    }

    #[test]
    fn an_entry_moving_while_it_is_read_is_still_found() {
        let s = MovesMidway { k: Fake::default(), looked: std::cell::Cell::new(false) };
        s.k.put(OLD_APP, "lastfm-key", "the-key").unwrap();
        assert_eq!(lookup(&s, "lastfm-key").as_deref(), Some("the-key"));
        assert!(s.k.find(OLD_APP, None).is_empty());
    }
}
