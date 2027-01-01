//! Cards for albums, artists, genres, playlists and generated mixes (and Home's Continue
//! playing), laid out in recycled rows.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;

use crate::app::App;
use crate::list::{CardSection, Recyclable};
use crate::nav::Route;
use crate::art::Art;
use crate::widgets::{ellipsized, set_cover_at, toggle_class};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardKind {
    Album,
    Artist,
    Genre,
    Playlist,
    /// A generated playlist: index into [`App::current_mixes`].
    Mix,
    /// Home → Continue playing: index into `App::continue_items`.
    Continue,
}

impl CardKind {
    pub fn route(self, app: &App, i: usize) -> Route {
        if let Some((k, i)) = self.underlying(app, i) {
            return k.route(app, i);
        }
        let s = app.store();
        match self {
            CardKind::Album => Route::Album(s.albums[i].id),
            CardKind::Artist => Route::Artist(s.artists[i].id),
            CardKind::Genre => Route::Genre(s.genres[i].id),
            CardKind::Playlist => Route::Playlist(s.playlists[i].id),
            CardKind::Mix => app.current_mixes().mixes.get(i).map(|m| Route::Mix(m.id.clone())).unwrap_or(Route::Explore),
            CardKind::Continue => Route::Home,
        }
    }

    /// The queue context of what it plays ("album:42"); empty when there is nothing to play.
    fn context(self, app: &App, i: usize) -> String {
        if let Some((k, i)) = self.underlying(app, i) {
            return k.context(app, i);
        }
        let s = app.store();
        match self {
            CardKind::Album => format!("album:{}", s.albums[i].id),
            CardKind::Artist => format!("artist:{}", s.artists[i].id),
            CardKind::Genre => format!("genre:{}", s.genres[i].id),
            CardKind::Playlist => format!("playlist:{}", s.playlists[i].id),
            CardKind::Mix => app.current_mixes().mixes.get(i).map(|m| m.context()).unwrap_or_default(),
            CardKind::Continue => String::new(),
        }
    }

    /// What "Play" plays, and the queue context for it.
    pub fn tracks(self, app: &App, i: usize) -> (String, Vec<usize>) {
        if let Some((k, i)) = self.underlying(app, i) {
            return k.tracks(app, i);
        }
        let s = app.store();
        let tracks = match self {
            CardKind::Album => s.albums[i].tracks.clone(),
            CardKind::Artist => s.top_tracks(i),
            CardKind::Genre => s.genres[i].tracks.clone(),
            CardKind::Playlist => s.playlists[i].tracks(),
            CardKind::Mix => app.current_mixes().mixes.get(i).map(|m| m.tracks.clone()).unwrap_or_default(),
            CardKind::Continue => Vec::new(),
        };
        (self.context(app, i), tracks)
    }

    /// The card a Continue playing card stands for.
    pub fn underlying(self, app: &App, i: usize) -> Option<(CardKind, usize)> {
        (self == CardKind::Continue).then(|| app.continue_items.borrow().get(i).map(|c| c.card)).flatten()
    }
}

/// What a card shows as its picture; loaded only while the card is near the visible area.
enum CardArt {
    Cover(Option<Art>),
    Mosaic(Vec<Art>),
    /// An artist without a picture (yet): initials, and a lookup when it comes into view.
    Initials(i64),
}

struct Card {
    art: RefCell<Option<CardArt>>,
    root: gtk::Overlay,
    pic: gtk::Image,
    mosaic: gtk::Grid,
    tile: gtk::Box,
    tile_icon: gtk::Image,
    tile_text: gtk::Label,
    /// A mix's cover: its colour over the covers, its kind and name.
    mix: gtk::Box,
    mix_label: gtk::Label,
    mix_name: gtk::Label,
    /// How far through (Continue playing).
    progress: gtk::ProgressBar,
    play: gtk::Button,
    title: gtk::Label,
    sub: gtk::Label,
    target: Cell<Option<(CardKind, usize)>>,
    /// The queue context its Play starts (empty: none).
    context: RefCell<String>,
}

impl Card {
    /// Its Play button: Pause while what the card stands for plays.
    fn show_play(&self, loaded: Option<&str>, playing: bool) {
        let Some((kind, _)) = self.target.get() else { return };
        let pause = playing && loaded.is_some_and(|c| *self.context.borrow() == c);
        self.play.set_icon_name(if pause { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
        self.play.set_tooltip_text(Some(if pause { "Pause" } else { "Play" }));
        let verb = match kind {
            _ if pause => "Pause",
            CardKind::Continue => "Continue",
            _ => "Play",
        };
        crate::a11y::name(&self.play, &format!("{verb} {}", self.title.text()));
    }
}

pub struct CardRow {
    root: gtk::Widget,
    row: gtk::Box,
    /// Gives the row its height; the cards sit in an overlay, so they never set a minimum
    /// width (the window can shrink, then the list re-chunks the cards to fit).
    spacer: gtk::Box,
    cards: RefCell<Vec<Rc<Card>>>,
    app: Weak<App>,
    width: Cell<i32>,
    /// Near the visible area (decided by the page list): covers are loaded.
    near: Cell<bool>,
    bound: RefCell<Option<(Rc<CardSection>, usize)>>,
    /// The cards show the bound items. Rows far from the visible area only take their height
    /// until they come near: GTK keeps ~200 rows alive, and creating 1,200 cards up front made
    /// the Albums and Artists pages take over a second to open.
    filled: Cell<bool>,
}

thread_local! {
    /// A card row's height minus the card width (title and subtitle lines, margins), measured
    /// from a filled row, so unfilled rows get the right height.
    static TEXT_HEIGHT: Cell<Option<i32>> = const { Cell::new(None) };
}

impl Recyclable for CardRow {
    fn root(&self) -> &gtk::Widget {
        &self.root
    }
}

/// A card's text block height (title and subtitle), once a card has been laid out.
pub fn text_height() -> Option<i32> {
    TEXT_HEIGHT.with(Cell::get)
}

impl CardRow {
    pub fn new(app: &Rc<App>) -> Rc<CardRow> {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 18);
        row.add_css_class("sn-cardrow");
        row.set_halign(gtk::Align::Start);
        row.set_valign(gtk::Align::Start);
        let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let outer = gtk::Overlay::new();
        outer.set_child(Some(&spacer));
        outer.add_overlay(&row);
        outer.set_clip_overlay(&row, true);
        Rc::new(CardRow {
            root: outer.upcast(),
            row,
            spacer,
            cards: RefCell::new(Vec::new()),
            app: Rc::downgrade(app),
            width: Cell::new(0),
            near: Cell::new(false),
            bound: RefCell::new(None),
            filled: Cell::new(false),
        })
    }

    fn make_card(&self) -> Rc<Card> {
        // One stop for Tab: Enter opens it, the Menu key opens its menu (Play is in it). An
        // overlay, as a box never takes the focus itself.
        let root = gtk::Overlay::builder().accessible_role(gtk::AccessibleRole::Button).build();
        root.add_css_class("sn-card");
        root.set_focusable(true);
        root.set_focus_on_click(false);
        let col = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_child(Some(&col));
        let art = gtk::Overlay::new();
        let pic = gtk::Image::new();
        pic.set_overflow(gtk::Overflow::Hidden);
        pic.add_css_class("sn-cover");
        pic.add_css_class("r6");
        art.set_child(Some(&pic));
        let mosaic = gtk::Grid::new();
        mosaic.set_overflow(gtk::Overflow::Hidden);
        mosaic.add_css_class("sn-cover");
        mosaic.add_css_class("r6");
        for k in 0..4 {
            mosaic.attach(&gtk::Image::new(), k % 2, k / 2, 1, 1);
        }
        art.add_overlay(&mosaic);
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 0);
        tile.add_css_class("sn-genre-tile");
        let tile_icon = gtk::Image::new();
        tile_icon.set_vexpand(true);
        tile_icon.set_valign(gtk::Align::Center);
        tile_icon.set_halign(gtk::Align::Center);
        tile.append(&tile_icon);
        let tile_text = gtk::Label::new(None);
        tile_text.add_css_class("sn-initials");
        tile_text.set_vexpand(true);
        tile_text.set_valign(gtk::Align::Center);
        tile.append(&tile_text);
        art.add_overlay(&tile);
        let (mix, mix_label, mix_name) = mix_cover_parts();
        art.add_overlay(&mix);
        let progress = gtk::ProgressBar::new();
        progress.add_css_class("sn-card-progress");
        progress.set_valign(gtk::Align::End);
        progress.set_visible(false);
        art.add_overlay(&progress);
        let play = gtk::Button::from_icon_name("media-playback-start-symbolic");
        play.add_css_class("sn-card-play");
        play.set_halign(gtk::Align::End);
        play.set_valign(gtk::Align::End);
        play.set_margin_end(8);
        play.set_margin_bottom(8);
        play.set_tooltip_text(Some("Play"));
        play.set_focus_on_click(false);
        play.set_can_focus(false);
        art.add_overlay(&play);
        col.append(&art);
        let title = ellipsized("", "sn-card-title");
        title.set_margin_top(8);
        // Ellipsized labels ask for their whole text: keep them to the card's width.
        title.set_max_width_chars(1);
        title.set_width_chars(1);
        col.append(&title);
        let sub = ellipsized("", "sn-card-sub");
        sub.set_max_width_chars(1);
        sub.set_width_chars(1);
        col.append(&sub);
        root.set_hexpand(false);

        let card = Rc::new(Card {
            art: RefCell::new(None),
            root: root.clone(),
            pic,
            mosaic,
            tile,
            tile_icon,
            tile_text,
            mix,
            mix_label,
            mix_name,
            progress,
            play: play.clone(),
            title,
            sub,
            target: Cell::new(None),
            context: RefCell::default(),
        });
        let (c, a) = (Rc::downgrade(&card), self.app.clone());
        play.connect_clicked(move |_| {
            if let (Some(c), Some(app)) = (c.upgrade(), a.upgrade())
                && let Some((k, i)) = c.target.get() {
                    // Already in the player: pause it, or go on with it.
                    if app.playing_context().is_some_and(|p| p == *c.context.borrow()) {
                        app.player().send(vinile_playback::engine::Command::PlayPause);
                    } else if k == CardKind::Continue {
                        app.resume(i);
                    } else {
                        let (ctx, tracks) = k.tracks(&app, i);
                        app.play(&ctx, &tracks, 0, false);
                    }
                }
        });
        let click = gtk::GestureClick::new();
        click.set_button(0);
        let (c, a) = (Rc::downgrade(&card), self.app.clone());
        click.connect_released(move |g, _, x, y| {
            let (Some(c), Some(app)) = (c.upgrade(), a.upgrade()) else { return };
            let Some((k, i)) = c.target.get() else { return };
            if g.current_button() == 3 {
                crate::menu::card_menu(&app, k, i, c.root.upcast_ref(), Some((x, y)));
            } else if g.current_button() == 1 {
                app.go(k.route(&app, i));
            }
        });
        root.add_controller(click);
        let (c, a) = (Rc::downgrade(&card), self.app.clone());
        crate::a11y::on_enter(&root, move || {
            if let (Some(c), Some(app)) = (c.upgrade(), a.upgrade())
                && let Some((k, i)) = c.target.get()
            {
                app.go(k.route(&app, i));
            }
        });
        let (c, a) = (Rc::downgrade(&card), self.app.clone());
        crate::a11y::on_menu_key(&root, move |w| {
            if let (Some(c), Some(app)) = (c.upgrade(), a.upgrade())
                && let Some((k, i)) = c.target.get()
            {
                crate::menu::card_menu(&app, k, i, w, None);
            }
        });
        card
    }

    /// Build the cards now if the row was bound far from the view without them (the keyboard
    /// coming in).
    fn ensure_filled(&self) {
        if !self.filled.get()
            && let (Some(app), Some((cs, row))) = (self.app.upgrade(), self.bound.borrow().clone())
        {
            self.near.set(true);
            self.fill(&app, &cs, row, self.width.get());
        }
    }

    /// The row's cards (shown, with something to open), in order.
    fn live(&self) -> Vec<Rc<Card>> {
        self.cards.borrow().iter().filter(|c| c.root.is_visible() && c.target.get().is_some()).cloned().collect()
    }

    /// Focus the row's first card (or its `last`). False if it has none.
    pub fn focus_edge(&self, last: bool) -> bool {
        self.ensure_filled();
        let cards = self.live();
        let card = if last { cards.last() } else { cards.first() };
        card.is_some_and(|c| c.root.grab_focus())
    }

    /// The column of the focused card.
    pub fn focused_index(&self) -> Option<usize> {
        self.live().iter().position(|c| c.root.has_focus())
    }

    /// How many cards the row shows.
    pub fn count(&self) -> usize {
        self.ensure_filled();
        self.live().len()
    }

    /// Focus the card in column `i`, or the row's last when it is shorter.
    pub fn focus_index(&self, i: usize) -> bool {
        self.ensure_filled();
        let cards = self.live();
        cards.get(i).or(cards.last()).is_some_and(|c| c.root.grab_focus())
    }

    /// The cards' Play buttons: Pause on what is playing.
    pub fn show_play(&self, app: &App) {
        let (loaded, playing) = (app.playing_context(), app.is_playing());
        for c in self.live() {
            c.show_play(loaded.as_deref(), playing);
        }
    }

    /// Bind again with the same items (an artist picture arrived).
    pub fn rebind(&self, app: &Rc<App>) {
        let b = self.bound.borrow().clone();
        if let Some((cs, row)) = b {
            self.bind(app, &cs, row, self.width.get(), false);
        }
    }

    /// `visible`: the row is probably on screen, so it shows its cards (and covers) at once.
    pub fn bind(&self, app: &Rc<App>, cs: &Rc<CardSection>, row: usize, width: i32, visible: bool) {
        if visible {
            self.near.set(true);
        }
        *self.bound.borrow_mut() = Some((cs.clone(), row));
        self.width.set(width);
        let per_row = cs.per_row.get().max(1);
        // Far away and without enough cards yet: only the height, the cards come later.
        if !self.near.get()
            && self.cards.borrow().len() < per_row
            && let Some(text) = TEXT_HEIGHT.with(Cell::get)
        {
            self.filled.set(false);
            for c in self.cards.borrow().iter() {
                c.root.set_visible(false);
            }
            self.spacer.set_size_request(-1, width + text);
            return;
        }
        self.fill(app, cs, row, width);
    }

    fn fill(&self, app: &Rc<App>, cs: &Rc<CardSection>, row: usize, width: i32) {
        self.filled.set(true);
        let ids: Vec<(CardKind, usize)> = cs.chunk(row).to_vec();
        let per_row = cs.per_row.get().max(1);
        {
            let mut cards = self.cards.borrow_mut();
            while cards.len() < per_row {
                let c = self.make_card();
                self.row.append(&c.root);
                cards.push(c);
            }
        }
        let store = app.store();
        let (loaded, playing) = (app.playing_context(), app.is_playing());
        let cards = self.cards.borrow();
        for (k, card) in cards.iter().enumerate() {
            card.root.set_size_request(width, -1);
            card.pic.set_pixel_size(width);
            card.mosaic.set_size_request(width, width);
            card.tile.set_size_request(width, width);
            if k >= per_row {
                card.root.set_visible(false);
                continue;
            }
            let Some(&(kind, i)) = ids.get(k) else {
                // Keep the slot (so the row stays aligned) but empty.
                card.root.set_visible(true);
                card.root.set_opacity(0.0);
                card.root.set_can_target(false);
                card.root.set_focusable(false);
                card.target.set(None);
                *card.art.borrow_mut() = None;
                card.clear_art();
                continue;
            };
            card.root.set_visible(true);
            card.root.set_opacity(1.0);
            card.root.set_can_target(true);
            card.root.set_focusable(true);
            card.target.set(Some((kind, i)));
            *card.context.borrow_mut() = kind.context(app, i);
            card.clear_art();
            card.mosaic.set_visible(false);
            card.tile.set_visible(false);
            card.tile.remove_css_class("round");
            card.tile_text.set_visible(false);
            card.tile_icon.set_visible(true);
            card.mix.set_visible(false);
            card.progress.set_visible(false);
            // A Continue playing card shows as what it continues, with its progress.
            let cont = (kind == CardKind::Continue).then(|| app.continue_items.borrow().get(i).cloned()).flatten();
            let (kind, i) = match &cont {
                Some(c) => c.card,
                None if kind == CardKind::Continue => continue,
                None => (kind, i),
            };
            toggle_class(&card.pic, "round", kind == CardKind::Artist);
            let sub_kind = if cont.is_none() && cs.items.iter().any(|(k, _)| *k != kind) { kind_name(kind) } else { "" };
            match kind {
                CardKind::Album => {
                    let a = &store.albums[i];
                    *card.art.borrow_mut() = Some(CardArt::Cover(a.art.clone()));
                    card.title.set_text(&a.title);
                    let year = a.year.map(|y| format!(" · {y}")).unwrap_or_default();
                    let pre = if sub_kind.is_empty() { String::new() } else { format!("{sub_kind} · ") };
                    card.sub.set_text(&format!("{pre}{}{year}", a.artist));
                }
                CardKind::Artist => {
                    let a = &store.artists[i];
                    match app.artist_photo(a.id) {
                        Some(p) => *card.art.borrow_mut() = Some(CardArt::Cover(Some(p))),
                        None => {
                            *card.art.borrow_mut() = Some(CardArt::Initials(a.id));
                            card.show_initials(app, &a.name, a.art.as_ref(), width);
                        }
                    }
                    card.title.set_text(&a.name);
                    card.sub.set_text(&if sub_kind.is_empty() {
                        crate::widgets::plural(a.tracks.len(), "track", "tracks")
                    } else {
                        "Artist".to_string()
                    });
                }
                CardKind::Genre => {
                    let g = &store.genres[i];
                    *card.art.borrow_mut() = Some(CardArt::Cover(g.arts.first().cloned()));
                    card.tile.set_visible(true);
                    for c in card.tile.css_classes() {
                        if c.starts_with("pal-") {
                            card.tile.remove_css_class(&c);
                        }
                    }
                    if let Some(a) = g.arts.first() {
                        card.tile.add_css_class(&app.palettes.class_for(&a.palette));
                    }
                    card.tile_icon.set_icon_name(Some(crate::genres::icon_for(&g.name)));
                    card.tile_icon.set_pixel_size(width / 3);
                    card.title.set_text(&g.name);
                    card.sub.set_text(&if sub_kind.is_empty() {
                        crate::widgets::plural(g.tracks.len(), "track", "tracks")
                    } else {
                        "Genre".to_string()
                    });
                }
                CardKind::Playlist => {
                    let p = &store.playlists[i];
                    *card.art.borrow_mut() = Some(match (&p.cover, p.mosaic.len()) {
                        (Some(c), _) => CardArt::Cover(Some(c.clone())),
                        (None, 4) => CardArt::Mosaic(p.mosaic.clone()),
                        (None, _) => CardArt::Cover(p.mosaic.first().cloned()),
                    });
                    card.title.set_text(&p.title);
                    card.sub.set_text(&format!("Playlist · {}", crate::widgets::plural(p.entries.len(), "track", "tracks")));
                }
                CardKind::Mix => {
                    let set = app.current_mixes();
                    let Some(m) = set.mixes.get(i) else { continue };
                    *card.art.borrow_mut() = Some(if m.art.len() == 4 { CardArt::Mosaic(m.art.clone()) } else { CardArt::Cover(m.art.first().cloned()) });
                    show_mix(app, &card.mix, &card.mix_label, &card.mix_name, m, width);
                    card.title.set_text(&m.title);
                    card.sub.set_text(&if sub_kind.is_empty() { m.subtitle.clone() } else { format!("Mix · {}", m.subtitle) });
                }
                CardKind::Continue => {}
            }
            if let Some(c) = &cont {
                card.progress.set_visible(true);
                card.progress.set_fraction(c.progress.max(0.02));
                card.sub.set_text(&c.note);
            }
            // For a screen reader: the title, then what it is ("Album, Café Tacvba, 2019").
            let title = card.title.text();
            crate::a11y::name(&card.root, &title);
            let sub = card.sub.text().replace(" · ", ", ");
            let what = kind_name(kind);
            let desc = if sub.starts_with(what) || what.is_empty() { sub } else { format!("{what}, {sub}") };
            crate::a11y::describe(&card.root, &desc);
            card.show_play(loaded.as_deref(), playing);
        }
        drop(cards);
        self.width.set(width);
        if self.near.get() {
            self.load_art();
        }
        let (h, _, _, _) = self.row.measure(gtk::Orientation::Vertical, -1);
        self.spacer.set_size_request(-1, h);
        if ids.len() == per_row || TEXT_HEIGHT.with(Cell::get).is_none() {
            TEXT_HEIGHT.with(|c| c.set(Some(h - width)));
        }
    }

    /// Show or drop the covers (the page list calls this as rows come near or go far).
    pub fn set_near(&self, near: bool) {
        if self.near.replace(near) == near {
            return;
        }
        if near {
            if !self.filled.get() {
                let b = self.bound.borrow().clone();
                if let (Some((cs, row)), Some(app)) = (b, self.app.upgrade()) {
                    self.fill(&app, &cs, row, self.width.get());
                    return; // fill() loads the covers of a near row
                }
            }
            self.load_art();
        } else {
            for c in self.cards.borrow().iter() {
                c.clear_art();
            }
        }
    }

    fn load_art(&self) {
        let w = self.width.get();
        for c in self.cards.borrow().iter() {
            c.load_art(w);
            if let (Some(CardArt::Initials(id)), Some(app)) = (&*c.art.borrow(), self.app.upgrade()) {
                app.online.want_artist(*id);
            }
        }
    }
}

/// "Bonnie Dobson" → "BD", "a-ha" → "A", "宇宙ネコ子" → "宇".
pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).collect();
    let first = |w: &str| w.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    match words.as_slice() {
        [] => "♪".into(),
        [one] => first(one),
        [a, .., b] => {
            let (x, y) = (first(a), first(b));
            // Scripts without word spacing: one character reads better.
            if !x.is_ascii() { x } else { x + &y }
        }
    }
}

impl Card {
    fn show_initials(&self, app: &App, name: &str, colours: Option<&Art>, width: i32) {
        self.tile.set_visible(true);
        self.tile.add_css_class("round");
        for c in self.tile.css_classes() {
            if c.starts_with("pal-") {
                self.tile.remove_css_class(&c);
            }
        }
        if let Some(a) = colours {
            self.tile.add_css_class(&app.palettes.class_for(&a.palette));
        }
        self.tile_icon.set_visible(false);
        self.tile_text.set_visible(true);
        self.tile_text.set_text(&initials(name));
        let attrs = gtk::pango::AttrList::new();
        attrs.insert(gtk::pango::AttrSize::new_size_absolute(width.max(40) * gtk::pango::SCALE * 3 / 10));
        self.tile_text.set_attributes(Some(&attrs));
    }

    fn clear_art(&self) {
        self.pic.set_paintable(None::<&gtk::gdk::Paintable>);
        self.pic.remove_css_class("sn-noart");
        let mut c = self.mosaic.first_child();
        while let Some(w) = c {
            if let Some(img) = w.downcast_ref::<gtk::Image>() {
                img.set_paintable(None::<&gtk::gdk::Paintable>);
            }
            c = w.next_sibling();
        }
    }

    fn load_art(&self, width: i32) {
        let scale = self.pic.scale_factor().max(1);
        match &*self.art.borrow() {
            None | Some(CardArt::Initials(_)) => {}
            Some(CardArt::Cover(a)) => set_cover_at(&self.pic, a.as_ref(), width, scale),
            Some(CardArt::Mosaic(arts)) => {
                self.mosaic.set_visible(true);
                for (k, a) in arts.iter().enumerate() {
                    if let Some(img) = self.mosaic.child_at(k as i32 % 2, k as i32 / 2).and_downcast::<gtk::Image>() {
                        img.set_paintable(Some(&a.for_size(width / 2, scale)));
                        img.set_pixel_size(width / 2);
                    }
                }
            }
        }
    }
}

fn kind_name(k: CardKind) -> &'static str {
    match k {
        CardKind::Album => "Album",
        CardKind::Artist => "Artist",
        CardKind::Genre => "Genre",
        CardKind::Playlist => "Playlist",
        CardKind::Mix => "Mix",
        CardKind::Continue => "",
    }
}

/// The overlay a mix cover is drawn with: its colour, its kind and its name, at the bottom.
pub fn mix_cover_parts() -> (gtk::Box, gtk::Label, gtk::Label) {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
    b.add_css_class("sn-mix-cover");
    b.set_can_target(false);
    let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    b.append(&spacer);
    let label = gtk::Label::new(None);
    label.add_css_class("sn-mix-label");
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(1);
    b.append(&label);
    let name = gtk::Label::new(None);
    name.add_css_class("sn-mix-name");
    name.set_xalign(0.0);
    name.set_wrap(true);
    name.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    name.set_lines(2);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_max_width_chars(1);
    name.set_width_chars(1);
    b.append(&name);
    b.set_visible(false);
    (b, label, name)
}

/// Show `m` on a mix cover `width` pixels wide.
pub fn show_mix(app: &App, b: &gtk::Box, label: &gtk::Label, name: &gtk::Label, m: &crate::mixes::Mix, width: i32) {
    b.set_visible(true);
    for c in b.css_classes() {
        if c.starts_with("pal-") || (c.starts_with("sn-mix-") && c != "sn-mix-cover") {
            b.remove_css_class(&c);
        }
    }
    match m.kind.hue() {
        Some(h) => b.add_css_class(h),
        None => {
            b.add_css_class("sn-mix-art");
            if let Some(a) = m.art.first() {
                b.add_css_class(&app.palettes.class_for(&a.palette));
            }
        }
    }
    label.set_text(m.kind.label());
    name.set_text(&m.cover_text());
    // Text in proportion to the cover.
    let size = |frac: f64| {
        let attrs = gtk::pango::AttrList::new();
        attrs.insert(gtk::pango::AttrSize::new_size_absolute((width.max(60) as f64 * frac) as i32 * gtk::pango::SCALE));
        attrs
    };
    label.set_attributes(Some(&size(0.055)));
    name.set_attributes(Some(&size(0.115)));
    let pad = (width / 14).max(6);
    b.set_margin_start(0);
    for l in [label, name] {
        l.set_margin_start(pad);
        l.set_margin_end(pad);
    }
    name.set_margin_bottom(pad);
}
