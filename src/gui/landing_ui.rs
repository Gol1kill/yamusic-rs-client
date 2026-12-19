
use super::covers::Cover;
use super::*;
use crate::landing::{BlockDef, LBlock as Block, LCard as Card2};
use crate::net::group_digits;

#[derive(Default)]
struct LandingState {
    page: Option<Page>,
    skeleton: Option<Arc<Data>>,
    tab: HashMap<String, usize>,
    defs: Vec<BlockDef>,
    shown: Vec<Option<Arc<Data>>>,
    cards: Vec<Vec<Card2>>,
    tracks: Vec<Vec<Track>>,
    sub: HashMap<String, usize>,
    model: Option<Rc<VecModel<LBlock>>>,
    chart_shown: Option<Arc<Data>>,
    chart_tracks: Vec<Track>,
}

thread_local! {
    static LS: RefCell<LandingState> = RefCell::new(LandingState::default());
}

const FEED: &str = "/concerts/feed";

fn color(c: Option<[u8; 3]>) -> Color {
    c.map(rgb).unwrap_or(Color::from_argb_u8(0, 0, 0, 0))
}

fn view_kind(kind: &str) -> &str {
    match kind {
        "RECOMMENDED_PLAYLISTS" | "NEW_PLAYLISTS" | "EDITORIAL_COMPILATION" | "NON_MUSIC_EDITORIAL_COMPILATION" | "PERSONAL_PLAYLISTS"
        | "EDITORIAL_ARTISTS" | "PERSONAL_ARTISTS" | "EDITORIAL_ALBUMS" | "NON_MUSIC_CATALOG" | "NON_MUSIC_CATEGORY" => "CARDS",
        "PODCASTS_CHART_ALBUMS" => "CHART_ALBUMS",
        "META_TAG_PLAYLISTS" | "META_TAG_POPULAR_PLAYLISTS" | "META_TAG_NEW_ALBUMS" | "META_TAG_POPULAR_ARTISTS" => "CARDS",
        "EDITORIAL_WAVES" | "META_TAG_WAVE" => "WAVES",
        k => k,
    }
}

fn is_empty(b: &Block) -> bool {
    b.cards.is_empty() && b.tracks.is_empty() && b.banner.is_none() && b.tabs.iter().all(|t| t.2.is_empty())
}

pub(super) fn hidden_titles(cfg: &crate::config::Config) -> String {
    cfg.hidden_blocks.iter().map(|h| h.title.as_str()).collect::<Vec<_>>().join(", ")
}

pub(super) fn card_cover(target: &str) -> Option<String> {
    LS.with(|l| l.borrow().cards.iter().flatten().find(|c| c.target == target).and_then(|c| c.covers.first().cloned()))
}

fn landing_cards<'a>(def: &BlockDef, block: &'a Block) -> (&'a [Card2], usize) {
    let (cards, tab) = if block.tabs.is_empty() {
        (block.cards.as_slice(), 0)
    } else {
        let tab = LS.with(|l| l.borrow().sub.get(&def.id).copied()).unwrap_or(0).min(block.tabs.len() - 1);
        (block.tabs[tab].2.as_slice(), tab)
    };
    let split = cards.len().min(5);
    match def.kind.as_str() {
        "CONCERTS_BIG" => (&cards[..split], tab),
        "CONCERTS_GRID" => (&cards[split..], tab),
        _ => (cards, tab),
    }
}

fn landing_block_cover<'a>(def: &BlockDef, block: &'a Block) -> (Option<&'a str>, f32) {
    if def.kind == "SPECIAL" {
        (block.banner.as_ref().and_then(|b| b.image.as_deref()), 211.0)
    } else {
        (block.cover.as_deref(), 58.0)
    }
}

// Match the strides in ui/landing.slint. A carousel can expose part of
// the following card. ConcertGrid wraps into full columns instead.
fn visible_cards(kind: &str, width: f32, height: f32) -> usize {
    let count = match kind {
        "CONCERTS_BIG" | "ALBUM_PROMO" | "SIMPLE_ALBUM_PROMO" |
        "SETS_BY_WAVES" | "WAVES" | "EDITORIAL_WAVES" | "META_TAG_WAVE" => 3,
        "CONCERTS_GRID" => {
            let columns = ((width + 16.0) / 202.0).floor().max(1.0) as usize;
            let rows = ((height - 700.0) / 369.0).ceil().max(1.0) as usize;
            columns.saturating_mul(rows)
        }
        "NEW_RELEASES" | "EDITORIAL_NEW_RELEASES" => (width / 356.0).ceil() as usize,
        "EDITORIAL_PROMOTIONS" => (width / 372.0).ceil() as usize,
        "DONATIONS" => 3,
        "CONTINUE_LISTEN" | "ITEM_LIST" => 12,
        "IN_STYLE" | "CONCERTS_PERSONAL" | "CONCERTS_TOP" | "VIEWED_CONCERTS" => (width / 202.0).ceil() as usize,
        _ => (width / 207.0).ceil() as usize,
    };
    count.clamp(1, 32)
}

fn afisha_size(px: u32) -> u32 {
    [100, 200, 400].into_iter().find(|&s| s >= px).unwrap_or(400)
}

impl Ctx {
    fn landing_key(def: &BlockDef) -> Option<String> {
        let kind = match def.kind.as_str() {
            "CONCERTS_BIG" | "CONCERTS_GRID" => "CONCERTS_PERSONAL",
            kind => kind,
        };
        def.uri.as_ref().map(|u| format!("lblock:{kind}|{u}"))
    }

    fn landing_tab_key(&self, page: Page) -> String {
        match page {
            Page::Landing => format!("landing:{}", self.st.borrow().landing_key.clone().unwrap_or_default()),
            p => format!("{p:?}"),
        }
    }

    fn landing_defs(&self, page: Page, sk: Option<&crate::landing::Skeleton>) -> Vec<BlockDef> {
        let def = |kind: &str, title: &str, uri: Option<&str>| BlockDef {
            id: kind.to_string(),
            kind: kind.to_string(),
            title: title.to_string(),
            desc: String::new(),
            uri: uri.map(String::from),
            more: false,
            more_target: None,
            text: String::new(),
            lines: 0,
        };
        if page == Page::Concerts {
            return vec![def("CONCERTS_BIG", "Топ для вас", Some(FEED)), def("CONCERTS_GRID", "Концерты для вас", Some(FEED))];
        }
        let Some(sk) = sk else { return Vec::new() };
        let key = self.landing_tab_key(page);
        let st = self.st.borrow();
        let shown = |d: &&BlockDef| !st.cfg.hidden_blocks.iter().any(|h| h.id == d.id);
        let mut out: Vec<BlockDef> = sk.head.iter().filter(shown).cloned().collect();
        if !sk.tabs.is_empty() {
            let sel = LS.with(|l| l.borrow().tab.get(&key).copied()).unwrap_or(sk.selected).min(sk.tabs.len() - 1);
            if sk.tabs.len() > 1 {
                out.push(def("TABS", "", None));
            }
            out.extend(sk.tabs[sel].blocks.iter().filter(shown).cloned());
        }
        out
    }

    pub(super) fn startup_landing_covers(&self, net: &Net, page: Page, width: f32, key: Option<&str>) -> Option<Vec<(String, u32)>> {
        let id;
        let skeleton = match page {
            Page::Landing => { id = format!("skeleton:{}", key?); Some(id.as_str()) }
            Page::Trends => Some("skeleton:main"),
            Page::Nonmusic => Some("skeleton:non_music"),
            Page::Concerts => None,
            _ => return Some(Vec::new()),
        };
        let skeleton = match skeleton {
            Some(key) => net.get(key)?.ok(),
            None => None,
        };
        let skeleton = skeleton.as_deref().and_then(|data| match data {
            Data::Skeleton(skeleton) => Some(skeleton),
            _ => None,
        });
        let mut covers = Vec::new();
        let mut push = |uri: Option<&str>, css| {
            if let Some(cover) = self.cover(uri, css, |_: &mut (), _| {}) {
                covers.push((cover.url, cover.px));
            }
        };
        if let Some(skeleton) = skeleton.filter(|s| s.tabs.len() > 1) {
            for tab in skeleton.tabs.iter().take(6) {
                for uri in tab.covers.iter().take(2) {
                    push(Some(uri), 36.0);
                }
            }
        }
        // The API can put empty or filtered groups above the first visible
        // shelves. Include the following release row in the same batch.
        let max_blocks = if page == Page::Concerts { 2 } else { 6 };
        let defs = self.landing_defs(page, skeleton);
        let blocks = defs.iter().filter_map(|def| Self::landing_key(def).map(|key| (def, net.get(&key))))
            .take(max_blocks).collect::<Vec<_>>();
        if blocks.iter().any(|(_, data)| data.is_none()) {
            return None;
        }
        let ui = self.ui();
        let height = ui.window().size().to_logical(ui.window().scale_factor()).height;
        let mut cards = Vec::new();
        for (def, data) in blocks {
            let Some(data) = data.and_then(Result::ok) else { continue };
            let Data::Block(block) = &*data else { continue };
            let (cover, css) = landing_block_cover(def, block);
            push(cover, css);
            for (_, uri, _) in block.tabs.iter().take(6) {
                push(uri.as_deref(), 32.0);
            }
            for track in block.tracks.iter().take(8) {
                push(track.cover.as_deref(), 40.0);
            }
            let visible = visible_cards(&def.kind, width, height);
            for card in landing_cards(def, block).0.iter().take(visible) {
                cards.extend(self.landing_card_covers(def, card).into_iter().map(|cover| (cover.url, cover.px)));
            }
        }
        covers.extend(cards);
        Some(covers)
    }

    fn landing_card_covers(&self, def: &BlockDef, card: &Card2) -> Vec<Cover<LCard>> {
        let (css, css2): (f32, f32) = match def.kind.as_str() {
            "LIKES_AND_HISTORY" => (58.0, 48.0),
            "ALBUM_PROMO" => (80.0, 321.0),
            "SIMPLE_ALBUM_PROMO" => (64.0, 64.0),
            "NEW_RELEASES" | "EDITORIAL_NEW_RELEASES" => (64.0, 282.0),
            "SETS_BY_WAVES" | "WAVES" | "EDITORIAL_WAVES" | "META_TAG_WAVE" => (321.0, 0.0),
            "CONCERTS_BIG" => (333.0, 0.0),
            "CONCERTS_PERSONAL" | "CONCERTS_TOP" | "VIEWED_CONCERTS" | "CONCERTS_GRID" => (265.0, 0.0),
            "DONATIONS" => (156.0, 0.0),
            "MIXES_MUSIC" | "MIXES_GRID" => (115.0, 99.0),
            "EDITORIAL_PROMOTIONS" => (356.0, 0.0),
            "CONTINUE_LISTEN" => (58.0, 0.0),
            "IN_STYLE" => (186.0, 0.0),
            _ => (191.0, 0.0),
        };
        let concert = def.kind.starts_with("CONCERTS") || def.kind == "VIEWED_CONCERTS";
        let second = match def.kind.as_str() {
            "NEW_RELEASES" | "EDITORIAL_NEW_RELEASES" => Some(0),
            "ALBUM_PROMO" | "LIKES_AND_HISTORY" | "MIXES_MUSIC" | "MIXES_GRID" => Some(1),
            _ => None,
        };
        let uri = |i: usize| card.covers.get(i).map(String::as_str);
        let main = uri(matches!(def.kind.as_str(), "NEW_RELEASES" | "EDITORIAL_NEW_RELEASES") as usize);
        let mut main = self.cover(main, css, |r: &mut LCard, img| r.cover = img);
        if let (true, Some(m), Some(u)) = (concert, &mut main, card.covers.first()) {
            m.url = crate::api::pic(u, afisha_size(m.px));
        }
        let cover2 = second.and_then(|i| self.cover(uri(i), css2, |r: &mut LCard, img| r.cover2 = img));
        let cover3 = if def.kind == "LIKES_AND_HISTORY" { self.cover(uri(2), css2, |r: &mut LCard, img| r.cover3 = img) } else { None };
        [main, cover2, cover3].into_iter().flatten().collect()
    }

    fn landing_hide(self: &Rc<Self>, b: usize) {
        let Some(def) = LS.with(|l| l.borrow().defs.get(b).cloned()) else { return };
        let ui = self.ui();
        let app = ui.global::<App>();
        let Some(row) = app.get_landing_blocks().row_data(b).filter(|r| r.can_hide) else { return };
        {
            let mut st = self.st.borrow_mut();
            if !st.cfg.hidden_blocks.iter().any(|h| h.id == def.id) {
                st.cfg.hidden_blocks.push(crate::config::HiddenBlock { id: def.id.clone(), title: row.title.to_string() });
            }
            st.cfg.save();
            app.set_hidden_blocks(hidden_titles(&st.cfg).into());
        }
        app.set_landing_hover(-1);
        self.refresh_landing();
        self.toast(format!("Блок «{}» скрыт. Вернуть его можно в настройках", row.title));
    }

    pub(super) fn refresh_landing(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let page = app.get_page();
        let Some(net) = self.st.borrow().net.clone() else { return };
        let landing_key = self.st.borrow().landing_key.clone().unwrap_or_default();
        let (title, skel) = match page {
            Page::Trends => ("Для вас и Тренды", Some("main")),
            Page::Nonmusic => ("Книги и подкасты", Some("non_music")),
            Page::Concerts => ("Концерты", None),
            Page::Landing => ("", Some(landing_key.as_str())),
            _ => return,
        };
        if page != Page::Landing {
            app.set_landing_title(crate::i18n::tr(title).into());
        }
        app.set_landing_back(page == Page::Landing);


        let sk_data = match skel {
            Some(id) => match net.get(&format!("skeleton:{id}")) {
                None => {
                    app.set_landing_loading(true);
                    return;
                }
                Some(Err(_)) => {
                    app.set_landing_loading(false);
                    app.set_page_error(crate::i18n::tr("Не удалось загрузить страницу").into());
                    return;
                }
                Some(Ok(d)) => Some(d),
            },
            None => None,
        };
        app.set_landing_loading(false);
        let sk = sk_data.as_deref().and_then(|d| match d {
            Data::Skeleton(s) => Some(s),
            _ => None,
        });
        if let Some(sk) = sk.filter(|_| page == Page::Landing) {
            app.set_landing_title(sk.title.as_str().into());
        }

        let defs = self.landing_defs(page, sk);
        let same = LS.with(|l| {
            let l = l.borrow();
            l.page == Some(page)
                && l.model.is_some()
                && match (&l.skeleton, &sk_data) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                }
                && l.defs.iter().map(|d| &d.id).eq(defs.iter().map(|d| &d.id))
        });
        if !same {
            if let Some(sk) = sk.filter(|sk| sk.tabs.len() > 1) {
                let key = self.landing_tab_key(page);
                let sel = LS.with(|l| l.borrow().tab.get(&key).copied()).unwrap_or(sk.selected).min(sk.tabs.len().saturating_sub(1));
                let tabs: Vec<LTab> = sk.tabs.iter().map(|t| LTab { title: crate::i18n::tr(&t.title).into(), subtitle: t.subtitle.clone().into(), ..Default::default() }).collect();
                let tabs_model = Rc::new(VecModel::from(tabs));
                for (i, t) in sk.tabs.iter().enumerate() {
                    self.load_cover(&tabs_model, i, t.covers.first().map(|s| s.as_str()), 36.0, |r, img| r.cover = img);
                    self.load_cover(&tabs_model, i, t.covers.get(1).map(|s| s.as_str()), 36.0, |r, img| r.cover2 = img);
                }
                app.set_landing_tabs(ModelRc::from(tabs_model));
                app.set_landing_tab(sel as i32);
            } else {
                app.set_landing_tabs(ModelRc::default());
            }
            let rows: Vec<LBlock> = defs
                .iter()
                .map(|d| match d.kind.as_str() {
                    "OVERVIEW" if !d.text.is_empty() => LBlock {
                        kind: "OVERVIEW".into(),
                        title: d.title.clone().into(),
                        desc: d.text.clone().into(),
                        lines: d.lines as i32,
                        ready: true,
                        ..Default::default()
                    },
                    "TABS" => LBlock { kind: "TABS".into(), ..Default::default() },
                    _ => LBlock { kind: if d.uri.is_some() { "LOADING".into() } else { SharedString::new() }, ..Default::default() },
                })
                .collect();
            let model = Rc::new(VecModel::from(rows));
            app.set_landing_blocks(ModelRc::from(model.clone()));
            LS.with(|l| {
                let mut l = l.borrow_mut();
                l.page = Some(page);
                l.skeleton = sk_data.clone();
                l.shown = vec![None; defs.len()];
                l.cards = vec![Vec::new(); defs.len()];
                l.tracks = vec![Vec::new(); defs.len()];
                l.defs = defs.clone();
                l.model = Some(model);
            });
        }

        let mut pending = 0;
        let mut failed = 0;
        let mut loaded = 0;
        for (i, def) in defs.iter().enumerate() {
            let Some(key) = Self::landing_key(def) else { continue };
            if pending >= 6
                && LS.with(|l| l.borrow().shown.get(i).is_some_and(|s| s.is_none()))
                && net.peek(&key).is_none()
            {
                continue;
            }
            match net.get(&key) {
                None => pending += 1,
                Some(Err(_)) => {
                    failed += 1;
                    self.landing_set(i, def, None);
                }
                Some(Ok(data)) => {
                    loaded += 1;
                    let same = LS.with(|l| l.borrow().shown.get(i).and_then(|s| s.clone()).is_some_and(|s| Arc::ptr_eq(&s, &data)));
                    if !same {
                        LS.with(|l| l.borrow_mut().shown[i] = Some(data.clone()));
                        if let Data::Block(b) = &*data {
                            self.landing_set(i, def, Some(b));
                        }
                    }
                }
            }
        }
        if pending == 0 && failed > 0 && loaded == 0 {
            app.set_page_error(crate::i18n::tr("Не удалось загрузить страницу").into());
        }
    }

    fn landing_set(self: &Rc<Self>, i: usize, def: &BlockDef, b: Option<&Block>) {
        let Some(model) = LS.with(|l| l.borrow().model.clone()) else { return };
        let empty = || LBlock { kind: SharedString::new(), ..Default::default() };
        let Some(b) = b.filter(|b| !is_empty(b)) else {
            model.set_row_data(i, empty());
            return;
        };
        let mut kind = view_kind(&def.kind).to_string();
        let (cards, tab) = landing_cards(def, b);
        let cards = cards.to_vec();
        let tabs = b.tabs.iter().map(|t| (t.0.clone(), t.1.clone())).collect::<Vec<_>>();
        if cards.is_empty() && b.tracks.is_empty() && b.banner.is_none() {
            model.set_row_data(i, empty());
            return;
        }
        if kind == "SPECIAL" && b.banner.is_none() {
            kind = String::new();
        }

        let rows = cards
            .iter()
            .map(|c| {
                let (month, day, weekday) = c.date.clone().unwrap_or_default();
                let item = LCard {
                    title: c.title.clone().into(),
                    playlist_target: playlist_cards::card_target(&c.target, &c.kind),
                    subtitle: c.subtitle.clone().into(),
                    sub2: c.sub2.clone().into(),
                    extra: c.extra.clone().into(),
                    round: c.round,
                    explicit: c.explicit,
                    likes: c.likes.map(group_digits).unwrap_or_default().into(),
                    bg: color(c.bg),
                    bg2: color(c.bg2.or(c.bg)),
                    fg: color(c.fg.or(Some([255, 255, 255]))),
                    month: month.to_uppercase().into(),
                    day: day.into(),
                    weekday: weekday.to_uppercase().into(),
                    pos: if c.pos > 0 { c.pos.to_string().into() } else { SharedString::new() },
                    trend: c.trend,
                    ..Default::default()
                };
                (item, self.landing_card_covers(def, c))
            })
            .collect();
        let cards_model = CoverModel::new(&self.images, rows);

        let tabs_model = Rc::new(VecModel::from(tabs.iter().map(|t| LTab { title: t.0.clone().into(), ..Default::default() }).collect::<Vec<_>>()));
        for (k, t) in tabs.iter().enumerate() {
            self.load_cover(&tabs_model, k, t.1.as_deref(), 32.0, |r, img| r.cover = img);
        }

        let tracks = b.tracks.clone();
        let chart = if def.kind == "CHART_TRACKS" {
            let rows = Rc::new(VecModel::from(
                tracks
                    .iter()
                    .zip(b.chart.iter())
                    .map(|(t, (pos, trend))| ChartRow { item: self.track_item(t), pos: pos.to_string().into(), trend: *trend })
                    .collect::<Vec<_>>(),
            ));
            for (k, t) in tracks.iter().enumerate() {
                let Some(uri) = t.cover.as_deref() else { continue };
                let size = self.size_for(40.0);
                let m = rows.clone();
                self.images.get(&crate::api::pic(uri, size), size, move |img| {
                    if let Some(mut r) = m.row_data(k) {
                        r.item.cover = img.clone();
                        m.set_row_data(k, r);
                    }
                });
            }
            ModelRc::from(rows)
        } else {
            ModelRc::default()
        };
        let track_items = if def.kind == "CHART_TRACKS" { ModelRc::default() } else { self.track_model(&tracks) };

        let banner = b.banner.clone().unwrap_or_default();
        let title = match def.kind.as_str() {
            "SPECIAL" => banner.title.clone(),
            "CONTINUE_LISTEN" if def.title.is_empty() => "Продолжить слушать".to_string(),
            _ => def.title.clone(),
        };
        let desc = if def.kind == "SPECIAL" { banner.subtitle.clone() } else { def.desc.clone() };
        let more = def.more || b.target.is_some() || def.kind == "CHART_TRACKS";
        let page = self.ui().global::<App>().get_page();
        let can_hide = !def.id.is_empty() && !title.is_empty() && !matches!(def.kind.as_str(), "CONCERTS_BIG" | "CONCERTS_GRID") && page != Page::Landing;
        let row = LBlock {
            kind: kind.into(),
            id: if def.id.is_empty() { format!("#{i}").into() } else { def.id.clone().into() },
            title: crate::i18n::tr(&title).into(),
            desc: desc.into(),
            more,
            can_hide,
            tabs: ModelRc::from(tabs_model),
            tab: tab as i32,
            cards: ModelRc::from(cards_model),
            tracks: track_items,
            chart,
            ready: true,
            button: banner.button.clone().into(),
            button_bg: color(banner.button_bg.or(Some([255, 255, 0]))),
            button_fg: color(banner.button_fg.or(Some([0, 0, 0]))),
            ink: if self.st.borrow().dark { Color::from_rgb_u8(255, 255, 255) } else { color(banner.text.or(Some([0, 0, 0]))) },
            ad: banner.ad,
            ..Default::default()
        };
        model.set_row_data(i, row);
        LS.with(|l| {
            let mut l = l.borrow_mut();
            if let Some(c) = l.cards.get_mut(i) {
                *c = cards;
            }
            if let Some(t) = l.tracks.get_mut(i) {
                *t = tracks;
            }
        });
        let (cover, css) = landing_block_cover(def, b);
        if let Some(uri) = cover {
            let size = self.size_for(css);
            let m = model.clone();
            self.images.get(&crate::api::pic(uri, size), size, move |img| {
                if let Some(mut r) = m.row_data(i) {
                    r.cover = img.clone();
                    m.set_row_data(i, r);
                }
            });
        }
    }

    pub(super) fn release_landing(&self) {
        LS.with(|l| {
            let mut l = l.borrow_mut();
            l.model = None;
            l.page = None;
            l.shown.clear();
            l.cards.clear();
            l.tracks.clear();
        });
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_landing_blocks(ModelRc::default());
        app.set_landing_tabs(ModelRc::default());
    }

    fn landing_select_tab(self: &Rc<Self>, k: usize) {
        let key = self.landing_tab_key(self.ui().global::<App>().get_page());
        LS.with(|l| {
            l.borrow_mut().tab.insert(key, k);
        });
        self.refresh_landing();
    }

    fn landing_subtab(self: &Rc<Self>, b: usize, k: usize) {
        let Some((def, data)) = LS.with(|l| {
            let l = l.borrow();
            Some((l.defs.get(b)?.clone(), l.shown.get(b)?.clone()?))
        }) else {
            return;
        };
        LS.with(|l| l.borrow_mut().sub.insert(def.id.clone(), k));
        if let Data::Block(blk) = &*data {
            self.landing_set(b, &def, Some(blk));
        }
    }

    fn landing_card(&self, b: usize, i: usize) -> Option<Card2> {
        LS.with(|l| l.borrow().cards.get(b)?.get(i).cloned())
    }

    pub(super) fn open_landing_target(self: &Rc<Self>, target: &str, title: &str, play: bool) {
        let (kind, arg) = target.split_once(':').unwrap_or((target, ""));
        match kind {
            "likes" => self.navigate(Page::List, Some("likes".into()), true),
            "history" => self.navigate(Page::History, None, true),
            "station" => {
                let src = if arg == crate::api::WAVE { Source::Wave } else { Source::Seed { station: arg.to_string(), header: "Моя волна".into(), title: title.to_string() } };
                self.player.send(Cmd::Wave(src));
                self.start();
            }
            "url" => match crate::client::browser_url(arg) {
                Some(u) => sys::open_url(&u),
                None => crate::config::log(format!("ссылка не открыта: {arg}")),
            },
            "concert" => sys::open_url(&format!("https://music.yandex.ru/concert/{arg}")),
            "album" | "playlist" if play => self.play_target(target, title),
            "artist" if play => self.play_target(target, title),
            _ => self.open_target(target, title),
        }
    }

    pub(super) fn play_target(self: &Rc<Self>, target: &str, title: &str) {
        self.play_target_from(target, title, None);
    }

    pub(super) fn play_target_from(self: &Rc<Self>, target: &str, title: &str, start: Option<String>) {
        let (net, request) = {
            let mut st = self.st.borrow_mut();
            let Some(net) = st.net.clone() else { return };
            st.play_target_request = st.play_target_request.wrapping_add(1);
            (net, st.play_target_request)
        };
        let (target, title) = (target.to_string(), title.to_string());
        std::thread::spawn(move || {
            let res = match target.split(':').collect::<Vec<_>>().as_slice() {
                ["artist", id] => net.api.artist_tracks(id).map(|t| (t, ListKind::Artist, id.to_string())),
                ["album", id] => net.api.album(id).map(|(_, t)| (t, ListKind::Album, id.to_string())),
                ["playlist", uid, kind] => net.api.playlist(uid, kind).map(|(_, t)| (t, ListKind::Playlist, format!("{uid}:{kind}"))),
                _ => return,
            };
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    if !c.session_is_current(&net) || c.st.borrow().play_target_request != request {
                        return;
                    }
                    match res {
                        Ok((tracks, kind, id)) => {
                            let index = match start {
                                Some(key) => match tracks.iter().position(|t| t.id == key) {
                                    Some(index) => index,
                                    None => return c.toast("Выбранный трек не найден в списке исполнителя"),
                                },
                                None => 0,
                            };
                            c.play_tracks(tracks, index, kind, &id, &title);
                        }
                        Err(e) => c.toast(format!("Не удалось включить: {e}")),
                    }
                })
            });
        });
    }

    fn landing_open(self: &Rc<Self>, b: usize, i: usize, play: bool) {
        let kind = LS.with(|l| l.borrow().defs.get(b).map(|d| d.kind.clone())).unwrap_or_default();
        if matches!(kind.as_str(), "SMART_OPEN_PLAYLIST" | "OPEN_PLAYLIST" | "NON_MUSIC_OPEN_PLAYLIST" | "CHART_TRACKS") {
            let tracks = LS.with(|l| l.borrow().tracks.get(b).cloned()).unwrap_or_default();
            let title = LS.with(|l| l.borrow().defs.get(b).map(|d| d.title.clone())).unwrap_or_default();
            let id = LS.with(|l| {
                let l = l.borrow();
                l.shown.get(b).cloned().flatten().and_then(|d| match &*d {
                    Data::Block(x) => x.target.clone(),
                    _ => None,
                })
            });
            let id = id.unwrap_or_default();
            let id = id.trim_start_matches("playlist:").to_string();
            let id = if kind == "CHART_TRACKS" { "414787002:1076".to_string() } else { id };
            return self.play_tracks(tracks, i, ListKind::Playlist, &id, &title);
        }
        if kind == "SPECIAL" {
            let url = LS.with(|l| {
                let l = l.borrow();
                l.shown.get(b).cloned().flatten().and_then(|d| match &*d {
                    Data::Block(x) => x.banner.as_ref().map(|bn| bn.url.clone()),
                    _ => None,
                })
            });
            if let Some(u) = url.filter(|u| !u.is_empty()) {
                match crate::client::browser_url(&u) {
                    Some(safe) => sys::open_url(&safe),
                    None => crate::config::log(format!("ссылка баннера не открыта: {u}")),
                }
            }
            return;
        }
        let Some(c) = self.landing_card(b, i) else { return };
        let play = play || matches!(kind.as_str(), "SETS_BY_WAVES" | "WAVES" | "EDITORIAL_WAVES" | "META_TAG_WAVE" | "NEUROMUSIC");
        self.open_landing_target(&c.target, &c.title, play);
    }

    fn landing_header(self: &Rc<Self>, b: usize) {
        let Some((def, data)) = LS.with(|l| {
            let l = l.borrow();
            Some((l.defs.get(b)?.clone(), l.shown.get(b)?.clone()?))
        }) else {
            return;
        };
        let Data::Block(blk) = &*data else { return };
        if def.kind == "CHART_TRACKS" {
            return self.navigate(Page::Chart, None, true);
        }
        if let Some(t) = &blk.target {
            return self.open_target(t, &def.title);
        }
        if let Some(t) = def.more_target.as_deref().filter(|t| ["landing:", "tag:", "nm-category:"].iter().any(|p| t.starts_with(p))) {
            return self.open_target(t, &def.title);
        }
        if matches!(def.kind.as_str(), "NEW_RELEASES" | "EDITORIAL_NEW_RELEASES") {
            let key = format!("entities:{}", def.id);
            self.st.borrow_mut().grid_titles.insert(key.clone(), def.title.clone());
            return self.navigate(Page::Grid, Some(key), true);
        }
        let cards: Vec<Card> = LS.with(|l| l.borrow().cards.get(b).cloned()).unwrap_or_default()
            .into_iter()
            .map(|c| Card { title: c.title, subtitle: c.subtitle, year: c.sub2, likes: c.likes, covers: c.covers, round: c.round, explicit: c.explicit, target: c.target, kind: c.kind })
            .collect();
        let key = format!("landing-{}", def.id);
        self.st.borrow_mut().cards.insert(key.clone(), cards);
        self.st.borrow_mut().grid_titles.insert(key.clone(), def.title.clone());
        self.navigate(Page::Grid, Some(key), true);
    }

    pub(super) fn landing_track(&self, block: &str, i: usize) -> Option<Track> {
        if block == "chart-page" {
            return LS.with(|l| l.borrow().chart_tracks.get(i).cloned());
        }
        let b: usize = block.strip_prefix('L')?.parse().ok()?;
        LS.with(|l| l.borrow().tracks.get(b)?.get(i).cloned())
    }

    fn landing_like(self: &Rc<Self>, b: usize, i: usize) {
        let Some(t) = self.landing_track(&format!("L{b}"), i) else { return };
        self.like(t);
    }


    pub(super) fn refresh_chart(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let Some(net) = self.st.borrow().net.clone() else { return };
        match net.get("lblock:CHART_TRACKS|/landing3/chart") {
            None => app.set_chart_loading(true),
            Some(Err(_)) => {
                app.set_chart_loading(false);
                app.set_page_error(crate::i18n::tr("Не удалось загрузить чарт").into());
            }
            Some(Ok(data)) => {
                app.set_chart_loading(false);
                if LS.with(|l| l.borrow().chart_shown.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data))) {
                    return;
                }
                let Data::Block(b) = &*data else { return };
                let rows = b.tracks.iter().zip(&b.chart).map(|(track, (pos, trend))| {
                    let row = ChartRow { item: self.track_item(track), pos: pos.to_string().into(), trend: *trend };
                    let cover = self.cover(track.cover.as_deref(), 40.0, |row: &mut ChartRow, img| row.item.cover = img);
                    (row, cover.into_iter().collect())
                }).collect();
                app.set_chart_rows(ModelRc::from(CoverModel::new(&self.images, rows)));
                LS.with(|l| {
                    let mut l = l.borrow_mut();
                    l.chart_shown = Some(data.clone());
                    l.chart_tracks = b.tracks.clone();
                });
            }
        }
    }

    pub(super) fn release_chart(&self) {
        LS.with(|l| {
            let mut l = l.borrow_mut();
            l.chart_shown = None;
        });
        self.ui().global::<App>().set_chart_rows(ModelRc::default());
    }
}

pub(super) fn load_concert_assets(weak: slint::Weak<AppWindow>) {
    std::thread::spawn(move || {
        let Some(mut asar) = crate::assets::Asar::open() else { return };
        let mut mask = None;
        let mut mask_top = None;
        let dir = "app/_next/static/media";
        let path_of = |svg: &str| svg.split_once(" d=\"")?.1.split_once('"').map(|(path, _)| path.to_string());
        let names = asar.list(dir);
        for name in names {
            let small = name.starts_with("mask.") && name.ends_with(".svg");
            let top = name.starts_with("top-concerts-mask.") && name.ends_with(".svg");
            if !small && !top {
                continue;
            }
            let Some(bytes) = asar.read(&format!("{dir}/{name}")) else { continue };
            let svg = String::from_utf8_lossy(&bytes);
            if top {
                if let Some(p) = path_of(&svg) {
                    mask_top = Some(p);
                }
            } else if svg.contains("width=\"164\"") {
                if let Some(p) = path_of(&svg) {
                    mask = Some(p);
                }
            }
        }
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let app = ui.global::<App>();
            if let Some(path) = mask_top { app.set_concert_mask_top(path.into()); }
            if let Some(path) = mask { app.set_concert_mask(path.into()); }
        });
    });
}

pub(super) fn register(app: &App) {
    app.on_landing_select_tab(|k| with_ctx(|c| c.landing_select_tab(k.max(0) as usize)));
    app.on_landing_subtab(|b, k| with_ctx(|c| c.landing_subtab(b.max(0) as usize, k.max(0) as usize)));
    app.on_landing_open(|b, i| with_ctx(|c| c.landing_open(b.max(0) as usize, i.max(0) as usize, false)));
    app.on_landing_play(|b, i| with_ctx(|c| c.landing_open(b.max(0) as usize, i.max(0) as usize, true)));
    app.on_landing_like(|b, i| with_ctx(|c| c.landing_like(b.max(0) as usize, i.max(0) as usize)));
    app.on_landing_header(|b| with_ctx(|c| c.landing_header(b.max(0) as usize)));
    app.on_landing_more(|b| with_ctx(|c| c.landing_header(b.max(0) as usize)));
    app.on_landing_hide(|b| with_ctx(|c| c.landing_hide(b.max(0) as usize)));
    app.on_chart_play(|i| {
        with_ctx(|c| {
            let tracks = LS.with(|l| l.borrow().chart_tracks.clone());
            c.play_tracks(tracks, i.max(0) as usize, ListKind::Playlist, "414787002:1076", "Чарт");
        })
    });
    app.on_chart_like(|i| {
        with_ctx(|c| {
            let Some(t) = LS.with(|l| l.borrow().chart_tracks.get(i.max(0) as usize).cloned()) else { return };
            c.like(t);
        })
    });
}

#[test]
fn cover_batch_includes_the_last_concert_column_and_partial_releases() {
    assert_eq!(visible_cards("CONCERTS_BIG", 650.0, 640.0), 3);
    assert_eq!(visible_cards("CONCERTS_GRID", 970.0, 800.0), 4);
    assert_eq!(visible_cards("CONCERTS_GRID", 1370.0, 960.0), 6);
    assert_eq!(visible_cards("CONCERTS_GRID", 1370.0, 1200.0), 12);
    assert_eq!(visible_cards("NEW_RELEASES", 970.0, 800.0), 3);
    assert_eq!(visible_cards("NEW_RELEASES", 1370.0, 960.0), 4);
    assert_eq!(visible_cards("CARDS", 650.0, 640.0), 4);
}
