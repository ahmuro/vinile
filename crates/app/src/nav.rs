//! Where the user is, and where they have been (Back / Forward).

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Home,
    Search,
    Recents,
    Insights,
    Settings,
    Tracks,
    Albums,
    Artists,
    Genres,
    /// Every generated playlist.
    Explore,
    /// A generated playlist, by its id ("discovery", "mood:happy"…).
    Mix(String),
    Album(i64),
    Artist(i64),
    Genre(i64),
    Playlist(i64),
}

#[derive(Debug, Clone)]
pub struct Visit {
    pub route: Route,
    /// Vertical scroll position to restore on Back.
    pub scroll: f64,
}

#[derive(Debug)]
pub struct History {
    pub current: Route,
    back: Vec<Visit>,
    forward: Vec<Visit>,
}

impl History {
    pub fn new(start: Route) -> History {
        History { current: start, back: Vec::new(), forward: Vec::new() }
    }

    pub fn go(&mut self, to: Route, scroll_here: f64) {
        if to == self.current {
            return;
        }
        let from = std::mem::replace(&mut self.current, to);
        self.back.push(Visit { route: from, scroll: scroll_here });
        if self.back.len() > 100 {
            self.back.remove(0);
        }
        self.forward.clear();
    }

    pub fn back(&mut self, scroll_here: f64) -> Option<Visit> {
        let v = self.back.pop()?;
        let from = std::mem::replace(&mut self.current, v.route.clone());
        self.forward.push(Visit { route: from, scroll: scroll_here });
        Some(v)
    }

    pub fn forward(&mut self, scroll_here: f64) -> Option<Visit> {
        let v = self.forward.pop()?;
        let from = std::mem::replace(&mut self.current, v.route.clone());
        self.back.push(Visit { route: from, scroll: scroll_here });
        Some(v)
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}
