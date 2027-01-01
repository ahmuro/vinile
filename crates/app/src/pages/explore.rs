//! Explore: every generated playlist (docs/design.md, Home and generated playlists), grouped like Home's rows but all of them.

use std::rc::Rc;

use adw::prelude::*;

use crate::app::{App, Page};
use crate::cards::CardKind;
use crate::hero::{compact_hero, section_title, sticky};
use crate::list::{Block, CardSection, PageList};
use crate::mixes::MixKind;
use crate::nav::Route;
use crate::widgets::plural;

/// A line inviting to turn analysis on, with a button to its settings.
pub fn analysis_hint(app: &Rc<App>, text: &str) -> gtk::Widget {
    let a = Rc::downgrade(app);
    let open = move || {
        if let Some(app) = a.upgrade() {
            super::set_tab(3);
            app.go(Route::Settings);
        }
    };
    hint(text, Some(("Analysis settings", Box::new(open))))
}

type Act = Box<dyn Fn()>;

/// A line of explanation, with a button (its name and what it does) when there is one.
pub(super) fn hint(text: &str, button: Option<(&str, Act)>) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    b.add_css_class("sn-page-hint");
    let icon = gtk::Image::from_icon_name("vinile-generated-symbolic");
    icon.set_valign(gtk::Align::Center);
    b.append(&icon);
    let l = gtk::Label::new(Some(text));
    l.set_wrap(true);
    l.set_xalign(0.0);
    l.set_hexpand(true);
    b.append(&l);
    let Some((name, act)) = button else { return b.upcast() };
    let go = gtk::Button::with_label(name);
    go.add_css_class("sn-secondary");
    go.set_valign(gtk::Align::Center);
    go.connect_clicked(move |_| act());
    b.append(&go);
    b.upcast()
}

pub fn build(app: &Rc<App>) -> Page {
    let set = app.mixes();
    let pl = PageList::new(app);
    let art = set.mixes.iter().find(|m| m.kind == MixKind::Discovery).or(set.mixes.first()).and_then(|m| m.art.first());
    let meta = format!("{} · made from your library and what you play", plural(set.mixes.len(), "mix", "mixes"));
    pl.widget(compact_hero(app, "Explore", &meta, art, None));
    pl.set_sticky(&sticky(app, "Explore", art, None));
    if !app.settings.borrow().analysis {
        pl.widget(analysis_hint(
            app,
            "Turn on audio analysis for daily mixes of what you listen to, mood mixes, and mixes that flow from one track to the next.",
        ));
    } else if set.partial(app) {
        pl.widget(analysis_hint(app, "Analysis is still going through your library: moods and daily mixes use what it has heard so far, and are made again as it goes."));
    }
    let sections: [(&str, Vec<usize>); 5] = [
        ("Made for you", set.of(|k| matches!(k, MixKind::Discovery | MixKind::Daily(_) | MixKind::Forgotten))),
        ("Moods", set.of(|k| matches!(k, MixKind::Mood(_)))),
        ("Your music", set.of(|k| matches!(k, MixKind::TopAll | MixKind::TopMonth | MixKind::Recent))),
        ("Genre mixes", set.genres_by_taste.clone()),
        ("Decades", set.of(|k| matches!(k, MixKind::Decade(_)))),
    ];
    let no_daily = app.sound.borrow().is_some() && set.of(|k| matches!(k, MixKind::Daily(_))).is_empty();
    for (title, ids) in sections {
        if ids.is_empty() {
            continue;
        }
        pl.widget(section_title(title));
        pl.push(Block::Cards(CardSection::new(CardKind::Mix, ids, 0)));
        if title == "Made for you" && no_daily {
            pl.widget(hint("Daily mixes appear as you listen: they are made from the tracks you play and like, and others that sound like them.", None));
        }
    }
    pl.relayout();
    Page::of_list(Route::Explore, pl, None)
}
