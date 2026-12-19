//! Prepare the next view without changing what the listener can currently use.
//! Timers here are short-lived. There is no polling while the app is idle.
use super::*;

const STARTUP_LIMIT: Duration = Duration::from_millis(3200);
const PAGE_LIMIT: Duration = Duration::from_millis(2700);
const COVER_LIMIT: Duration = Duration::from_millis(1400);
const POLL: Duration = Duration::from_millis(24);

#[derive(Default)]
pub(super) struct Presentation {
    route: Cell<u64>,
    pub profile_ready: Cell<bool>,
    pub wheel_ready: Cell<bool>,
    pub pins_ready: Cell<bool>,
    pub search: RefCell<Option<Arc<Data>>>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Direction {
    Push,
    Replace,
    Back,
    Forward,
}

struct Navigation {
    page: Page,
    key: Option<String>,
    direction: Direction,
    generation: u64,
    started: Instant,
    pending: Option<Rc<Cell<usize>>>,
}

impl Navigation {
    fn ready(&self) -> bool {
        self.started.elapsed() >= PAGE_LIMIT || self.pending.as_ref().is_some_and(|count| count.get() == 0)
    }
}

type Covers = Vec<(String, u32)>;

impl Ctx {
    pub(super) fn begin_intro(self: &Rc<Self>, net: &Net) {
        self.presentation.profile_ready.set(false);
        self.presentation.wheel_ready.set(false);
        self.presentation.pins_ready.set(false);
        self.ui().global::<App>().set_preparing(true);
        self.poll_intro(net.clone(), Instant::now() + STARTUP_LIMIT);
    }

    fn poll_intro(&self, net: Net, deadline: Instant) {
        if !self.session_is_current(&net) { return; }
        let ui = self.ui();
        let app = ui.global::<App>();
        let state = self.player.state();
        let art = if app.get_has_cutout() {
            app.get_cutout().size().width > 0
        } else {
            self.st.borrow().cover_big_current
        };
        let ready = self.presentation.profile_ready.get() && self.presentation.wheel_ready.get()
            && self.presentation.pins_ready.get() && !state.resume_pending
            && (!state.resumed || (app.get_has_track() && art));
        if ready || Instant::now() >= deadline {
            app.set_preparing(false);
            return;
        }
        Timer::single_shot(POLL, move || with_ctx(|c| c.poll_intro(net, deadline)));
    }

    pub(super) fn after_covers(&self, covers: Covers, done: impl FnOnce(&Rc<Ctx>) + 'static) {
        fn check(left: Rc<Cell<usize>>, deadline: Instant, done: impl FnOnce(&Rc<Ctx>) + 'static) {
            if left.get() == 0 || Instant::now() >= deadline {
                with_ctx(done);
            } else {
                Timer::single_shot(POLL, move || check(left, deadline, done));
            }
        }
        check(self.images.prepare(covers), Instant::now() + COVER_LIMIT, done);
    }

    pub(super) fn cancel_navigation(&self) {
        self.presentation.route.set(self.presentation.route.get().wrapping_add(1));
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_page_pending(false);
        app.set_page_progress(false);
    }

    pub(super) fn prepare_navigation(self: &Rc<Self>, page: Page, mut key: Option<String>, direction: Direction) {
        self.cancel_navigation();
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_guest() && matches!(page, Page::Collection | Page::History | Page::Artists | Page::Wave) {
            return self.toast("Для этого раздела нужен вход");
        }
        if page == Page::List && key.as_deref().and_then(|k| k.strip_prefix("playlist:")?.strip_suffix(":3"))
            == Some(self.st.borrow().uid.as_str()) {
            key = Some("likes".into());
        }
        if page == Page::History {
            if let Some(net) = self.st.borrow().net.as_ref().filter(|n| n.peek("history").is_some()) {
                net.refresh("history");
            }
        }
        app.set_menu_open(false);
        app.set_hint_open(false);
        app.set_next_page(page);
        let request = Navigation {
            page, key, direction, generation: self.presentation.route.get(),
            started: Instant::now(), pending: None,
        };
        self.poll_navigation(request);
    }

    fn poll_navigation(self: &Rc<Self>, mut request: Navigation) {
        if request.generation != self.presentation.route.get() { return; }
        let ui = self.ui();
        let app = ui.global::<App>();
        if request.pending.is_none() {
            let net = self.st.borrow().net.clone();
            let paths = match net {
                Some(net) => self.viewport_covers(&net, request.page, request.key.as_deref()),
                None => Some(Vec::new()),
            };
            request.pending = paths.map(|covers| self.images.prepare(covers));
        }
        if !request.ready() {
            app.set_page_pending(true);
            if request.started.elapsed() > Duration::from_millis(180) { app.set_page_progress(true); }
            Timer::single_shot(POLL, move || with_ctx(|c| c.poll_navigation(request)));
            return;
        }
        app.set_page_pending(false);
        app.set_page_progress(false);
        // History changes only on commit. Canceled transitions never leave an
        // extra Back entry or lose a scroll position.
        let back = match request.direction {
            Direction::Back | Direction::Forward => {
                let backwards = request.direction == Direction::Back;
                let entry = {
                    let mut st = self.st.borrow_mut();
                    if backwards { st.history.pop() } else { st.forward.pop() }
                };
                let Some((_, spot)) = entry else { return };
                let current = (self.here(), scroll_memory::take(&app));
                let mut st = self.st.borrow_mut();
                if backwards { st.forward.push(current); } else { st.history.push(current); }
                Some(spot)
            }
            _ => None,
        };
        self.open_page(request.page, request.key, request.direction == Direction::Push, back);
        if app.get_guest() { app.set_preparing(false); }
    }

    pub(super) fn viewport_dimensions(&self) -> (f32, usize) {
        let ui = self.ui();
        let navbar = if ui.global::<App>().get_nav_collapsed() { 80.0 } else { 224.0 };
        let size = ui.window().size().to_logical(ui.window().scale_factor());
        let rows = ((size.height - 196.0) / 56.0).ceil().clamp(7.0, 40.0) as usize;
        ((size.width - navbar - 86.0).max(0.0), rows + 3)
    }

    fn viewport_covers(&self, net: &Net, page: Page, key: Option<&str>) -> Option<Covers> {
        let (width, rows) = self.viewport_dimensions();
        let app = self.ui();
        let search = app.global::<App>().get_search_text();
        let result_key;
        let key = match page {
            Page::Search if !search.trim().is_empty() => {
                let kind = if key == Some(SEARCH_TRACK_KIND) { SEARCH_TRACK_KIND } else { "all" };
                result_key = format!("search:{kind}:{}", search.trim());
                &result_key
            }
            Page::Search | Page::Trends | Page::Concerts | Page::Nonmusic | Page::Collection =>
                return self.startup_page_covers(net, page, width),
            Page::Landing => return self.startup_landing_covers(net, page, width, key),
            Page::Grid => return self.grid_covers(net, key.unwrap_or_default(), width, rows),
            Page::Artists => return self.grid_covers(net, "my-artists", width, rows),
            Page::Chart => "lblock:CHART_TRACKS|/landing3/chart",
            Page::History => "history",
            Page::List | Page::Artist => key.unwrap_or_default(),
            _ => return Some(Vec::new()),
        };
        let Ok(data) = net.get(key)? else { return Some(Vec::new()) };
        let mut paths = Vec::new();
        let mut add = |uri: Option<&str>, css: f32| {
            if let Some(uri) = uri.filter(|u| !u.is_empty()) {
                let px = self.size_for(css);
                paths.push((crate::api::pic(uri, px), px));
            }
        };
        match data.as_ref() {
            Data::Block(block) => {
                for t in block.tracks.iter().take(rows) { add(t.cover.as_deref(), 40.0); }
            }
            Data::List(list) => {
                add(list.covers.first().map(String::as_str), 204.0);
                add(list.album.as_ref().and_then(|a| a.artist_cover.as_deref()), 20.0);
                for t in list.tracks.iter().take(rows) { add(t.cover.as_deref(), 40.0); }
            }
            Data::Artist(artist) => {
                add(artist.cover.as_deref(), 204.0);
                if artist.familiar_tracks > 0 { add(Some(FAMILIAR_COVER), 58.0); }
                for t in artist.popular.iter().take(rows) { add(t.cover.as_deref(), 40.0); }
                for card in artist.release.iter().take(1) { add(card.covers.first().map(String::as_str), 204.0); }
                for card in artist.studio.iter().chain(&artist.albums).take(5) {
                    add(card.covers.first().map(String::as_str), 191.0);
                }
            }
            Data::Search(results) => return Some(self.search_covers(results, key.starts_with("search:track:"))),
            Data::History(days) => {
                let mut left = rows;
                for group in days.iter().flat_map(|d| d.groups.iter()) {
                    add(group.cover.as_deref(), 58.0);
                    if group.kind != crate::history::Kind::Album {
                        for t in group.tracks.iter().take(left) { add(t.cover.as_deref(), 40.0); }
                    }
                    left = left.saturating_sub(1 + group.tracks.len());
                    if left == 0 { break; }
                }
            }
            _ => {}
        }
        Some(paths)
    }

    pub(super) fn search_covers(&self, results: &crate::api::Search, tracks_only: bool) -> Covers {
        let (width, rows) = self.viewport_dimensions();
        let rows = if tracks_only { rows } else { 8 };
        let size = self.size_for(40.0);
        let mut paths: Covers = results.tracks.iter().take(rows)
            .filter_map(|t| t.cover_url(size).map(|u| (u, size))).collect();
        if !tracks_only {
            let cards = results.artists.iter().map(card_from_artist)
                .chain(results.albums.iter().map(card_from_album))
                .chain(results.playlists.iter().map(card_from_playlist));
            for card in cards.take(((width / 200.0).ceil() as usize).clamp(3, 10)) {
                for (i, cover) in card.covers.iter().take(3).enumerate() {
                    let px = self.size_for(if i == 0 { 186.0 } else { 186.0 * 0.6 });
                    paths.push((crate::api::pic(cover, px), px));
                }
            }
        }
        paths
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_waits_for_data_then_for_the_whole_visible_batch() {
        let mut nav = Navigation {
            page: Page::Chart, key: None, direction: Direction::Push, generation: 1,
            started: Instant::now(), pending: None,
        };
        assert!(!nav.ready());
        let remaining = Rc::new(Cell::new(2));
        nav.pending = Some(remaining.clone());
        remaining.set(1);
        assert!(!nav.ready());
        remaining.set(0);
        assert!(nav.ready());
        nav.started = Instant::now() - PAGE_LIMIT;
        remaining.set(1);
        assert!(nav.ready());
        nav.pending = None;
        assert!(nav.ready());
    }
}
