//! Keeping a phone in step (Settings → Phone): pairing it, and syncing when asked to, here or on
//! the phone. Until a phone is paired or a code is on show, nothing of this runs.
//!
//! The work itself is `vinile-sync`'s, on threads of their own; this is what the window knows
//! of it.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gio, glib};

use vinile_library::Library;
use vinile_sync::computer::{self, Choice, Device, Gone, Last};
use vinile_sync::find::{Finder, Seen};
use vinile_sync::listen::PORT;
use vinile_sync::progress::{Now, Stopped};
use vinile_sync::secure::{HungUp, NotPaired, Unreachable};
use vinile_sync::{Computer, Identity, Invitation, Pairing, Progress, Selection};

use crate::app::App;
use crate::background;
use crate::secrets::Secrets;
use crate::widgets::plural;

/// This computer's secret key: phones know it by that.
const KEY: &str = "phone-key";
/// A sync the phone asked for that broke off is tried again after these.
const AGAIN: [Duration; 3] = [Duration::from_secs(5), Duration::from_secs(30), Duration::from_secs(120)];

/// What the page shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    pub phone: Option<Device>,
    /// A phone is paired, but the keyring doesn't give the key it knows this computer by.
    pub no_key: bool,
    pub chosen: Selection,
    /// The songs that makes, and their bytes.
    pub size: (usize, u64),
    /// Many songs are gone, as the last sync found, and still are.
    pub held: Option<Gone>,
    /// Playlists, artists and albums to choose from (without the whole library).
    pub lists: [Vec<Choice>; 3],
}

/// Why the last sync didn't work (until the next one).
#[derive(Debug, Clone, PartialEq)]
pub struct Trouble {
    pub text: String,
    /// The phone isn't where it was looked for.
    pub away: bool,
}

/// What the phone asked for last.
#[derive(Debug, Clone, Copy, Default)]
struct Wish {
    want: u64,
    by_hand: bool,
    tries: usize,
    done: bool,
}

pub enum CodeNews {
    /// To show, until then.
    Ready(Invitation, Instant),
    Trouble(String),
    /// The name of the phone.
    Paired(String),
}

type Tell = Box<dyn Fn(&Rc<App>, CodeNews)>;

/// A pairing code on show.
pub struct Code {
    pairing: RefCell<Option<Arc<Mutex<Pairing>>>>,
    id: RefCell<String>,
    /// Where the phone that scanned it is.
    at: RefCell<Vec<SocketAddr>>,
    trying: Cell<bool>,
    tell: Tell,
}

#[derive(Default)]
pub struct PhoneSync {
    secrets: OnceCell<Arc<Secrets>>,
    /// Look for phones on the network (not in check runs).
    pub(crate) look: Cell<bool>,
    computer: RefCell<Option<Arc<Computer>>>,
    finder: RefCell<Option<Finder>>,
    view: RefCell<Option<View>>,
    /// Counts the readings of the view: only the last one is shown.
    reading: Cell<u64>,
    seen: RefCell<HashMap<String, Seen>>,
    syncing: RefCell<Option<Arc<Progress>>>,
    trouble: RefCell<Option<Trouble>>,
    wish: Cell<Wish>,
    code: RefCell<Option<Rc<Code>>>,
}

impl PhoneSync {
    /// `None`: not read yet.
    pub fn view(&self) -> Option<View> {
        self.view.borrow().clone()
    }

    pub fn syncing(&self) -> Option<Arc<Progress>> {
        self.syncing.borrow().clone()
    }

    /// What the code on show says (checks: a phone would scan it).
    pub(crate) fn code(&self) -> Option<Invitation> {
        let c = self.code.borrow();
        let p = c.as_ref()?.pairing.borrow();
        Some(p.as_ref()?.lock().unwrap_or_else(PoisonError::into_inner).invitation.clone())
    }

    pub fn trouble(&self) -> Option<Trouble> {
        self.trouble.borrow().clone()
    }
}

/// `own`: this is the user's own profile, whose key is in the keyring. Another one (a check, a
/// try) keeps its key in its folder, and never touches that one.
pub fn start(app: &Rc<App>, config: &Path, own: bool, look: bool) {
    let s = if own { Secrets::new(config.to_path_buf()) } else { Secrets::in_file(config.to_path_buf()) };
    let _ = app.phone.secrets.set(Arc::new(s));
    app.phone.look.set(look);
    refresh(app);
}

fn new_computer(lib: &Arc<Library>, me: Identity) -> Arc<Computer> {
    let trash = |p: &Path| Ok(gio::File::for_path(p).trash(gio::Cancellable::NONE)?);
    Arc::new(Computer::new(lib.clone(), me, &glib::host_name(), Box::new(trash), None))
}

fn stored_key(s: &Secrets) -> Option<Identity> {
    s.get(KEY).and_then(|k| Identity::from_secret(&k).ok())
}

fn read(lib: &Arc<Library>, computer: Option<&Computer>) -> anyhow::Result<View> {
    // (The window only offers to pair one.)
    let Some(phone) = computer::devices(lib)?.pop() else { return Ok(View::default()) };
    let Some(computer) = computer else { return Ok(View { phone: Some(phone), no_key: true, ..Default::default() }) };
    let c = lib.reader()?;
    let chosen = computer.selection(&phone.id)?;
    let held = match phone.last.as_ref().and_then(|l| l.held.as_ref()) {
        Some(_) => computer.held(&phone.id)?,
        None => None,
    };
    let lists = if chosen.everything { Default::default() } else { [computer::playlists(&c)?, computer::artists(&c)?, computer::albums(&c)?] };
    Ok(View { no_key: false, size: chosen.size(&c)?, chosen, held, lists, phone: Some(phone) })
}

/// Read again what the page shows, and redraw it if that is something else.
pub fn refresh(app: &Rc<App>) {
    let Some(secrets) = app.phone.secrets.get().cloned() else { return };
    let turn = app.phone.reading.get() + 1;
    app.phone.reading.set(turn);
    let (lib, computer) = (app.lib.clone(), app.phone.computer.borrow().clone());
    let a = Rc::downgrade(app);
    background::run(
        move || {
            // (The keyring is only asked once there is a phone.)
            let computer = match computer {
                None if !computer::devices(&lib)?.is_empty() => stored_key(&secrets).map(|me| new_computer(&lib, me)),
                c => c,
            };
            Ok((read(&lib, computer.as_deref())?, computer))
        },
        move |r| {
            let Some(app) = a.upgrade() else { return };
            let p = &app.phone;
            match r {
                Ok((view, computer)) => {
                    if p.computer.borrow().is_none() {
                        *p.computer.borrow_mut() = computer;
                    }
                    if p.reading.get() != turn {
                        return;
                    }
                    let paired = view.phone.is_some() && !view.no_key;
                    let news = p.view.replace(Some(view.clone())).is_none_or(|old| old != view);
                    if paired {
                        find(&app);
                    }
                    if news {
                        crate::pages::settings::phone_changed(&app);
                    }
                }
                Err(e) => tracing::error!("the paired phone could not be read: {e:#}"),
            }
        },
    );
}

// -------------------------------------------------------------------------- finding it

/// Look for phones on the network from now on.
fn find(app: &Rc<App>) {
    let p = &app.phone;
    if !p.look.get() || p.finder.borrow().is_some() {
        return;
    }
    let (tx, rx) = async_channel::unbounded();
    match Finder::start(move |s| drop(tx.send_blocking(s))) {
        Ok(f) => *p.finder.borrow_mut() = Some(f),
        // (The address it last had, or one typed in, still works.)
        Err(e) => return tracing::warn!("can't look for phones on the network: {e:#}"),
    }
    let a = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        while let Ok(s) = rx.recv().await {
            let Some(app) = a.upgrade() else { return };
            seen(&app, s);
        }
    });
}

pub(crate) fn seen(app: &Rc<App>, s: Seen) {
    let p = &app.phone;
    let code = p.code.borrow().clone();
    if let Some(c) = code.filter(|c| *c.id.borrow() == s.id) {
        *c.at.borrow_mut() = s.at;
        return try_code(app, &c);
    }
    // (Only known ones: anyone can announce as many as they like.)
    if p.view.borrow().as_ref().and_then(|v| v.phone.as_ref()).is_some_and(|d| d.id == s.id) {
        if p.wish.get().want != s.want {
            p.wish.set(Wish { want: s.want, by_hand: s.by_hand, ..Default::default() });
        }
        p.seen.borrow_mut().insert(s.id.clone(), s);
        follow_wish(app);
    }
}

/// Stop looking when there is nobody to look for.
fn rest(app: &App) {
    let p = &app.phone;
    if p.code.borrow().is_none() && p.view.borrow().as_ref().is_none_or(|v| v.phone.is_none()) {
        p.finder.take();
    }
}

/// An address as the phone shows it, with or without the port.
pub fn address(text: &str) -> Option<SocketAddr> {
    let t = text.trim();
    t.parse().ok().or_else(|| t.trim_matches(['[', ']']).parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, PORT)))
}

// -------------------------------------------------------------------------- pairing

/// Make a code to show. `tell` hears when it is there, and how it goes, until [`stop_code`].
pub fn show_code(app: &Rc<App>, tell: impl Fn(&Rc<App>, CodeNews) + 'static) {
    let Some(secrets) = app.phone.secrets.get().cloned() else { return };
    let code = Rc::new(Code { pairing: RefCell::default(), id: RefCell::default(), at: RefCell::default(), trying: Cell::new(false), tell: Box::new(tell) });
    *app.phone.code.borrow_mut() = Some(code.clone());
    let (lib, known) = (app.lib.clone(), app.phone.computer.borrow().clone());
    let a = Rc::downgrade(app);
    background::run(
        move || {
            let computer = match known {
                Some(c) => c,
                // (Only offered with no phone paired: no other knows a key this would replace.)
                None => new_computer(&lib, match stored_key(&secrets) {
                    Some(me) => me,
                    None => {
                        let me = Identity::new()?;
                        secrets.set(KEY, &me.secret())?;
                        me
                    }
                }),
            };
            let p = computer.invite()?;
            Ok((computer, p))
        },
        move |r| {
            let Some(app) = a.upgrade().filter(|app| is_shown(app, &code)) else { return };
            match r {
                Ok((computer, p)) => {
                    *app.phone.computer.borrow_mut() = Some(computer);
                    *code.id.borrow_mut() = p.invitation.id();
                    let (invitation, until) = (p.invitation.clone(), p.until);
                    *code.pairing.borrow_mut() = Some(Arc::new(Mutex::new(p)));
                    find(&app);
                    (code.tell)(&app, CodeNews::Ready(invitation, until));
                }
                Err(e) => (code.tell)(&app, CodeNews::Trouble(format!("No code could be made: {e:#}"))),
            }
        },
    );
}

fn is_shown(app: &App, code: &Rc<Code>) -> bool {
    app.phone.code.borrow().as_ref().is_some_and(|c| Rc::ptr_eq(c, code))
}

pub fn stop_code(app: &App) {
    app.phone.code.take();
    rest(app);
}

/// The address of the phone was typed in.
pub fn code_at(app: &Rc<App>, at: SocketAddr) {
    let code = app.phone.code.borrow().clone();
    if let Some(c) = code {
        *c.at.borrow_mut() = vec![at];
        try_code(app, &c);
    }
}

fn try_code(app: &Rc<App>, code: &Rc<Code>) {
    let (Some(computer), Some(pairing)) = (app.phone.computer.borrow().clone(), code.pairing.borrow().clone()) else { return };
    let at = code.at.borrow().clone();
    if at.is_empty() || code.trying.replace(true) {
        return;
    }
    let (a, code) = (Rc::downgrade(app), code.clone());
    background::run(
        move || {
            let mut p = pairing.lock().unwrap_or_else(PoisonError::into_inner);
            anyhow::ensure!(Instant::now() < p.until, "the code is too old");
            let mut why = anyhow::Error::from(Unreachable);
            for at in at {
                match computer.pair(&mut p, at) {
                    Ok(phone) => {
                        // To begin with: all of it, if the phone has room for that. Nothing is
                        // copied before the user says so.
                        let all = Selection { everything: true, ..Default::default() };
                        let (_, bytes) = all.size(&computer.library().reader()?)?;
                        let fits = phone.room.is_none_or(|room| bytes + vinile_sync::files::KEEP_FREE <= room);
                        computer.select(&phone.id, &if fits { all } else { Selection { liked: true, ..Default::default() } })?;
                        return Ok(phone.name);
                    }
                    Err(e) if e.is::<Unreachable>() => {}
                    Err(e) => why = e,
                }
            }
            Err(why)
        },
        move |r| {
            code.trying.set(false);
            let Some(app) = a.upgrade() else { return };
            match r {
                // (Paired is paired, also when the code was put away meanwhile.)
                Ok(name) => {
                    app.phone.trouble.take();
                    app.phone.wish.take();
                    refresh(&app);
                    if is_shown(&app, &code) {
                        (code.tell)(&app, CodeNews::Paired(name));
                    }
                }
                Err(e) if is_shown(&app, &code) => {
                    let text = if e.is::<HungUp>() { "The device at that address hasn't read this code yet.".into() } else { trouble(&e).text };
                    (code.tell)(&app, CodeNews::Trouble(text));
                    let a = Rc::downgrade(&app);
                    glib::timeout_add_local_once(Duration::from_secs(3), move || {
                        if let Some(app) = a.upgrade().filter(|app| is_shown(app, &code)) {
                            try_code(&app, &code);
                        }
                    });
                }
                Err(_) => {}
            }
        },
    );
}

/// Forget the phone, and tell it if it can be reached. Nothing that was copied goes away.
pub fn unpair(app: &Rc<App>) {
    let Some(phone) = app.phone.view().and_then(|v| v.phone) else { return };
    if let Some(p) = app.phone.syncing() {
        p.stop();
    }
    let at = places(app, &phone);
    let (lib, known) = (app.lib.clone(), app.phone.computer.borrow().clone());
    let a = Rc::downgrade(app);
    let name = phone.name.clone();
    background::run(
        move || {
            // Without its key this computer can't tell the phone, only forget it.
            let computer = known.map_or_else(|| Ok(new_computer(&lib, Identity::new()?)), anyhow::Ok)?;
            computer.unpair(&phone.id, &at)
        },
        move |r| {
            let Some(app) = a.upgrade() else { return };
            match r {
                Ok(()) => {
                    app.phone.trouble.take();
                    app.phone.seen.take();
                    *app.phone.view.borrow_mut() = Some(View::default());
                    rest(&app);
                    crate::pages::settings::phone_changed(&app);
                    app.toast(&format!("{name} isn't paired any more"));
                }
                Err(e) => app.toast(&format!("Could not unpair: {e:#}")),
            }
        },
    );
}

// -------------------------------------------------------------------------- what to copy

pub fn choose(app: &Rc<App>, change: impl FnOnce(&mut Selection)) {
    let (Some(computer), Some(View { phone: Some(phone), mut chosen, .. })) = (app.phone.computer.borrow().clone(), app.phone.view()) else { return };
    change(&mut chosen);
    if let Err(e) = computer.select(&phone.id, &chosen) {
        app.toast(&format!("Could not save: {e:#}"));
    }
    if let Some(v) = app.phone.view.borrow_mut().as_mut() {
        v.chosen = chosen;
    }
    crate::pages::settings::phone_changed(app);
    refresh(app);
}

/// The songs the phone has that are gone here: title, artist, path.
pub fn gone(app: &App) -> Vec<computer::Missing> {
    let (Some(computer), Some(phone)) = (app.phone.computer.borrow().clone(), app.phone.view().and_then(|v| v.phone)) else { return Vec::new() };
    computer.missing(&phone.id).unwrap_or_default()
}

// -------------------------------------------------------------------------- syncing

/// Where the phone may be, the likeliest first.
fn places(app: &App, phone: &Device) -> Vec<SocketAddr> {
    let mut at = app.phone.seen.borrow().get(&phone.id).map_or_else(Vec::new, |s| s.at.clone());
    at.extend(phone.address.filter(|a| !at.contains(a)));
    at
}

/// The user wants one. `at`: an address they typed in. `agreed`: the songs they were shown as
/// gone, and said the phone can delete.
pub fn sync_now(app: &Rc<App>, at: Option<SocketAddr>, agreed: Option<usize>) {
    sync(app, true, at, agreed);
}

/// The phone wants one: its Vinile was opened, or the button there was pressed.
fn follow_wish(app: &Rc<App>) {
    let p = &app.phone;
    // The first one starts here: it can take long, and the user chooses what it copies.
    let begun = p.view.borrow().as_ref().and_then(|v| v.phone.as_ref()).is_some_and(|d| d.last.is_some());
    let wish = p.wish.get();
    if begun && (app.settings.borrow().phone_auto_sync || wish.by_hand) && !wish.done {
        sync(app, false, None, None);
    }
}

fn sync(app: &Rc<App>, by_hand: bool, at: Option<SocketAddr>, agreed: Option<usize>) {
    let p = &app.phone;
    let (Some(computer), Some(phone)) = (p.computer.borrow().clone(), p.view().and_then(|v| v.phone)) else { return };
    if p.syncing.borrow().is_some() {
        return;
    }
    let at: Vec<SocketAddr> = at.into_iter().chain(places(app, &phone)).collect();
    let progress = Arc::new(Progress::default());
    *p.syncing.borrow_mut() = Some(progress.clone());
    if by_hand {
        p.trouble.take();
    }
    crate::pages::settings::phone_changed(app);
    let wish = p.wish.get().want;
    let a = Rc::downgrade(app);
    let (id, now) = (phone.id.clone(), progress.clone());
    background::run_long(
        "vinile-phone",
        move || computer.sync_at(&id, &at, agreed, &progress),
        move |r| {
            if let Some(app) = a.upgrade() {
                synced(&app, &phone, by_hand, wish, now.now(), r);
            }
        },
    );
}

fn synced(app: &Rc<App>, phone: &Device, by_hand: bool, wish: u64, now: Now, r: anyhow::Result<computer::Outcome>) {
    let p = &app.phone;
    p.syncing.take();
    if now.came.any() {
        app.reload_moods();
        app.reload();
    }
    let mut w = p.wish.get();
    // (It may have asked for another one meanwhile.)
    let same = w.want == wish;
    let shown = crate::pages::settings::phone_shown(app);
    match &r {
        Ok(o) => {
            p.trouble.take();
            w.done |= same;
            let asked_before = phone.last.as_ref().is_some_and(|l| l.held.is_some());
            if let Some(gone) = &o.held {
                if !shown && (by_hand || !asked_before) {
                    ask_about(app, &phone.name, gone);
                }
            } else if by_hand && !shown {
                let last = Last { came: now.came, files: o.files.clone(), ..Default::default() };
                app.toast(&format!("Synced with {}. {}", phone.name, summary(&last)));
            }
        }
        Err(e) if e.is::<Stopped>() => w.done |= same,
        Err(e) => {
            tracing::info!("sync with the phone: {e:#}");
            let t = trouble(e);
            let hopeless = e.is::<NotPaired>();
            // The phone asked and went away again: nobody here is waiting for it.
            if by_hand || !t.away {
                *p.trouble.borrow_mut() = Some(t);
            }
            if same && !by_hand {
                match AGAIN.get(w.tries).filter(|_| !hopeless) {
                    Some(wait) => {
                        w.tries += 1;
                        let a = Rc::downgrade(app);
                        glib::timeout_add_local_once(*wait, move || {
                            if let Some(app) = a.upgrade().filter(|app| app.phone.wish.get().want == wish) {
                                follow_wish(&app);
                            }
                        });
                    }
                    None => w.done = true,
                }
            }
        }
    }
    p.wish.set(w);
    crate::pages::settings::phone_changed(app);
    refresh(app);
    if !same {
        follow_wish(app);
    }
}

fn ask_about(app: &Rc<App>, phone: &str, gone: &Gone) {
    let text = if gone.folder { "Your music folder is empty or not there".to_string() } else { format!("{} gone from your music folder", plural(gone.songs, "song is", "songs are")) };
    let t = adw::Toast::new(&glib::markup_escape_text(&format!("{text}. {phone} still has them.")));
    t.set_timeout(0);
    t.set_button_label(Some("Show"));
    let a = Rc::downgrade(app);
    t.connect_button_clicked(move |_| {
        if let Some(app) = a.upgrade() {
            crate::pages::settings::show_phone(&app);
        }
    });
    app.toasts.add_toast(t);
}

// -------------------------------------------------------------------------- in words

pub fn trouble(e: &anyhow::Error) -> Trouble {
    if e.is::<Unreachable>() {
        return Trouble { text: "The phone wasn't found. Open Vinile on it, with both devices on the same network.".into(), away: true };
    }
    if e.is::<HungUp>() {
        let text = "The phone closed the connection. If it isn't paired with this computer any more, unpair it here, and pair it again.";
        return Trouble { text: text.into(), away: false };
    }
    match e.downcast_ref() {
        Some(NotPaired::Other) => Trouble { text: "Another device answered where the phone was. Open Vinile on the phone, and try again.".into(), away: true },
        Some(NotPaired::Refused) => Trouble { text: "The phone doesn't know this computer any more. Unpair it here, and pair it again.".into(), away: false },
        None if e.is::<std::io::Error>() => {
            Trouble { text: format!("The connection broke off ({e}). What was copied stays, and the next sync goes on from there."), away: false }
        }
        None => {
            let text = format!("{e:#}");
            let mut c = text.chars();
            let first = c.next().map(|f| f.to_uppercase().to_string()).unwrap_or_default();
            Trouble { text: format!("{first}{}.", c.as_str().trim_end_matches('.')), away: false }
        }
    }
}

fn list(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [all @ .., last] => format!("{} and {last}", all.join(", ")),
    }
}

/// "12 songs copied. 41 plays and 3 likes came back."
pub fn summary(l: &Last) -> String {
    let some = |n: usize, one: &str, many: &str| (n > 0).then(|| plural(n, one, many));
    let f = &l.files;
    let mut out = Vec::new();
    let mut files: Vec<String> = [some(f.copied, "song", "songs").map(|s| format!("{s} copied")), some(f.renamed, "renamed", "renamed"), some(f.removed, "deleted", "deleted")]
        .into_iter()
        .flatten()
        .collect();
    if f.copied == 0 && f.removed > 0 && f.renamed == 0 {
        files = vec![format!("{} deleted there", plural(f.removed, "song", "songs"))];
    }
    if !files.is_empty() {
        out.push(format!("{}.", list(&files)));
    }
    let c = &l.came;
    let came: Vec<String> =
        [some(c.plays, "play", "plays"), some(c.likes, "like", "likes"), some(c.playlists, "playlist change", "playlist changes"), some(c.others, "other change", "other changes")]
            .into_iter()
            .flatten()
            .collect();
    if !came.is_empty() {
        out.push(format!("{} came back.", list(&came)));
    }
    if f.later > 0 {
        out.push(format!("{} changed meanwhile, and will go with the next sync.", plural(f.later, "song", "songs")));
    }
    if out.is_empty() { "Nothing new.".into() } else { out.join(" ") }
}

/// 32.6 GB, 410 MB
pub fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 999.5e6 { format!("{:.1} GB", n / 1e9) } else { format!("{:.0} MB", (n / 1e6).ceil()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vinile_sync::files::Report;
    use vinile_sync::progress::Came;

    #[test]
    fn addresses_as_people_type_them() {
        let a = |t| address(t).map(|a| a.to_string());
        assert_eq!(a(" 192.168.1.20 ").as_deref(), Some("192.168.1.20:28466"));
        assert_eq!(a("192.168.1.20:4000").as_deref(), Some("192.168.1.20:4000"));
        assert_eq!(a("fe80::1").as_deref(), Some("[fe80::1]:28466"));
        assert_eq!(a("[fe80::1]:99").as_deref(), Some("[fe80::1]:99"));
        for bad in ["", "phone", "192.168.1", "192.168.1.20:", "http://192.168.1.20"] {
            assert_eq!(a(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_sync_in_words() {
        let say = |files, came| summary(&Last { files, came, ..Default::default() });
        assert_eq!(say(Report::default(), Came::default()), "Nothing new.");
        assert_eq!(
            say(Report { copied: 12, removed: 1, ..Default::default() }, Came { plays: 41, likes: 1, playlists: 2, others: 0 }),
            "12 songs copied and 1 deleted. 41 plays, 1 like and 2 playlist changes came back."
        );
        assert_eq!(say(Report { removed: 23, later: 1, ..Default::default() }, Came::default()), "23 songs deleted there. 1 song changed meanwhile, and will go with the next sync.");
        assert_eq!((bytes(32_640_000_000), bytes(999_900_000), bytes(1_200_000)), ("32.6 GB".into(), "1.0 GB".into(), "2 MB".into()));
    }

    #[test]
    fn errors_say_what_to_do() {
        assert!(trouble(&Unreachable.into()).away);
        assert!(trouble(&NotPaired::Refused.into()).text.contains("pair it again"));
        assert!(trouble(&HungUp.into()).text.contains("pair it again"));
        let broke = std::io::Error::new(std::io::ErrorKind::TimedOut, "the other device stopped answering");
        assert!(trouble(&broke.into()).text.contains("goes on from there"));
        assert_eq!(trouble(&anyhow::anyhow!("the phone is in the middle of another sync")).text, "The phone is in the middle of another sync.");
    }
}
