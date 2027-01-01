//! Likes kept as a playlist in the music folder (optional, off by default).
//!
//! `Liked.m3u8` follows every like and unlike made in Vinile, oldest first, new likes at the
//! end. Editing that playlist, in Vinile or in another program, changes the likes: a track
//! added there is liked, a track taken out is no longer liked. The likes in the database stay
//! the record (and what backups carry); the playlist mirrors them. If the playlist disappears
//! (deleted, or renamed outside Vinile) the option turns itself off and no like is lost.

use std::collections::HashSet;
use std::rc::Rc;

use gtk::glib;
use vinile_library::Library;
use vinile_library::edit::EntryRef;

use crate::app::App;

pub const TITLE: &str = "Liked";

impl App {
    /// The linked playlist's id, when the option is on and the playlist exists.
    pub fn liked_playlist(&self) -> Option<i64> {
        let rel = self.settings.borrow().liked_playlist.clone()?;
        let s = self.store();
        s.playlists.iter().find(|p| p.rel == rel).map(|p| p.id)
    }

    /// Turn the option on (create `Liked.m3u8`, or adopt an existing one and merge both ways)
    /// or off (the file stays as it is).
    pub fn set_liked_playlist(self: &Rc<Self>, on: bool) {
        if !on {
            self.settings.borrow_mut().liked_playlist = None;
            self.save_settings();
            return;
        }
        let Some(name) = vinile_library::edit::file_name_for(TITLE) else { return };
        let r = self.link_liked_playlist(&name);
        match r {
            Ok(msg) => {
                self.settings.borrow_mut().liked_playlist = Some(name);
                self.save_settings();
                self.reload();
                self.toast(&msg);
            }
            Err(e) => {
                self.toast(&format!("Could not create the {TITLE} playlist: {e}"));
                self.refresh();
            }
        }
    }

    fn link_liked_playlist(&self, name: &str) -> anyhow::Result<String> {
        let store = self.store();
        let liked: Vec<i64> = {
            let c = self.lib.reader()?;
            Library::likes_in_order(&c)?.into_iter().filter(|id| store.track_ix.contains_key(id)).collect()
        };
        let existing = store.playlists.iter().find(|p| p.rel == name);
        match existing {
            None => {
                self.lib.create_playlist(TITLE, &liked)?;
                Ok(format!("Created the {TITLE} playlist with {}", crate::widgets::plural(liked.len(), "track", "tracks")))
            }
            Some(p) => {
                // Both ways: what the playlist lists is liked, and likes it lacks are added.
                let listed: Vec<i64> = p.tracks().into_iter().map(|t| store.tracks[t].id).collect();
                let in_list: HashSet<i64> = listed.iter().copied().collect();
                let add: Vec<i64> = liked.iter().copied().filter(|id| !in_list.contains(id)).collect();
                let likes = store.likes.borrow().clone();
                let newly: Vec<i64> = listed.iter().copied().filter(|id| !likes.contains(id)).collect();
                let pid = p.id;
                drop(store);
                if !add.is_empty() {
                    self.lib.add_to_playlist(pid, &add, None)?;
                }
                for id in &newly {
                    self.lib.set_like(*id, true)?;
                }
                Ok(format!(
                    "Linked your existing {TITLE} playlist: {} added to it, {} newly liked",
                    crate::widgets::plural(add.len(), "track", "tracks"),
                    crate::widgets::plural(newly.len(), "track", "tracks")
                ))
            }
        }
    }

    /// After a restore: when likes are kept as a playlist, merge both ways again (likes the
    /// playlist lacks are added to it; nothing is taken out of it). Returns a note when
    /// something changed.
    pub(crate) fn relink_liked_playlist(self: &Rc<Self>) -> Option<String> {
        let name = self.settings.borrow().liked_playlist.clone()?;
        self.liked_playlist()?;
        match self.link_liked_playlist(&name) {
            Ok(msg) => {
                self.reload();
                Some(msg)
            }
            Err(e) => Some(format!("Could not update the {TITLE} playlist: {e}")),
        }
    }

    /// Likes changed in the app: mirror them into the playlist (soon, so the heart responds at
    /// once).
    pub(crate) fn mirror_likes(self: &Rc<Self>, ids: Vec<i64>, on: bool) {
        if self.settings.borrow().liked_playlist.is_none() {
            return;
        }
        let w = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(app) = w.upgrade() {
                app.mirror_likes_now(&ids, on);
            }
        });
    }

    fn mirror_likes_now(self: &Rc<Self>, ids: &[i64], on: bool) {
        let Some(pid) = self.liked_playlist() else { return };
        let store = self.store();
        let p = &store.playlists[store.playlist_ix[&pid]];
        let r = if on {
            let have: HashSet<i64> = p.tracks().into_iter().map(|t| store.tracks[t].id).collect();
            let add: Vec<i64> = ids.iter().copied().filter(|id| !have.contains(id)).collect();
            if add.is_empty() {
                return;
            }
            self.lib.add_to_playlist(pid, &add, None).map(|_| ())
        } else {
            let set: HashSet<i64> = ids.iter().copied().collect();
            let refs: Vec<EntryRef> = p
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.track.is_some_and(|t| set.contains(&store.tracks[t].id)))
                .map(|(i, e)| EntryRef { position: i, location: e.location.clone() })
                .collect();
            if refs.is_empty() {
                return;
            }
            // Kept for Undo (the like comes back, and so does its entry, in its place).
            self.lib.remove_from_playlist(pid, &refs).map(|removed| {
                *self.unliked_entries.borrow_mut() = Some((ids.to_vec(), pid, removed));
            })
        };
        drop(store);
        match r {
            Ok(()) => self.reload_keep_page(Some(pid)),
            Err(e) => self.toast(&format!("Could not update the {TITLE} playlist: {e}")),
        }
    }

    /// The linked playlist was edited (in Vinile, or by another program when `outside`): what
    /// it lists is what you like. Only tracks in the library count, so a file that went missing
    /// keeps its like.
    pub(crate) fn likes_from_playlist(self: &Rc<Self>, outside: bool) {
        let Some(pid) = self.liked_playlist() else { return };
        let store = self.store();
        let p = &store.playlists[store.playlist_ix[&pid]];
        let listed: HashSet<i64> = p.tracks().into_iter().map(|t| store.tracks[t].id).collect();
        let liked: HashSet<i64> = store.likes.borrow().iter().copied().filter(|id| store.track_ix.contains_key(id)).collect();
        let add: Vec<i64> = listed.difference(&liked).copied().collect();
        let remove: Vec<i64> = liked.difference(&listed).copied().collect();
        if add.is_empty() && remove.is_empty() {
            return;
        }
        for (ids, on) in [(&add, true), (&remove, false)] {
            for &id in ids {
                if let Err(e) = self.lib.set_like(id, on) {
                    self.toast(&format!("Could not save the like: {e}"));
                    return;
                }
                if on {
                    store.likes.borrow_mut().insert(id);
                } else {
                    store.likes.borrow_mut().remove(&id);
                }
            }
        }
        drop(store);
        self.rebind_rows();
        if let Some(p) = self.player.get() {
            p.show_like();
        }
        if outside {
            let mut parts = Vec::new();
            if !add.is_empty() {
                parts.push(format!("liked {}", crate::widgets::plural(add.len(), "track", "tracks")));
            }
            if !remove.is_empty() {
                parts.push(format!("unliked {}", crate::widgets::plural(remove.len(), "track", "tracks")));
            }
            self.toast(&format!("The {TITLE} playlist changed outside Vinile: {}", parts.join(", ")));
        }
    }

    /// After a reload: when the linked playlist is gone, turn the option off (likes are kept).
    pub(crate) fn check_liked_playlist(&self) {
        if self.settings.borrow().liked_playlist.is_some() && self.liked_playlist().is_none() && !self.scanning.get() {
            self.settings.borrow_mut().liked_playlist = None;
            self.save_settings();
            self.toast(&format!(
                "The {TITLE} playlist is gone, so likes are no longer kept as a playlist. Your likes are safe: turn it back on in Settings → Library."
            ));
        }
    }

    /// A playlist was renamed in Vinile: keep following it if it is the linked one.
    pub(crate) fn liked_playlist_renamed(&self, pid: i64, was_linked: bool) {
        if !was_linked {
            return;
        }
        let rel = self.lib.playlist_path(pid).ok().and_then(|p| p.strip_prefix(self.lib.root()).ok().map(|r| r.to_string_lossy().replace('\\', "/")));
        if let Some(rel) = rel {
            self.settings.borrow_mut().liked_playlist = Some(rel);
            self.save_settings();
        }
    }
}
