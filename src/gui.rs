
slint::include_modules!();

mod album_about;
mod appearance;
mod covers;
mod history_ui;
mod keys;
mod landing_ui;
mod login;
mod playlist_cards;
mod scroll_memory;
mod track_about;
mod track_card;
mod wheel;

use crate::save::{file_name_max, save_track, saved_already};
use crate::api::{album_kind_word, Album, Api, Card, Collection, Named, Pin, Playlist, Track};
use crate::assets::Sprite;
use crate::config::{log, Config};
use crate::images::Images;
use crate::net::{tracks_word, Data, ListData, Net};
use crate::player::{After, Cmd, ListKind, Loudness, Player, Repeat, Source, Status};
use crate::sys;
use covers::CoverModel;
use login::{device_verification_qr, DEVICE_VERIFICATION_URL};
use slint::winit_030::{winit, WinitWindowAccessor};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SEARCH_TRACK_KIND: &str = "track";

struct ListDownload {
    uid: String,
    list_key: String,
    stop: Arc<AtomicBool>,
}

impl ListDownload {
    fn stop_for(&self, uid: &str, list_key: Option<&str>) -> Option<&AtomicBool> {
        let key = list_key?;
        (self.uid == uid && self.list_key == Self::key(uid, key)).then_some(&self.stop)
    }

    fn key(uid: &str, key: &str) -> String {
        if key == "likes" { format!("playlist:{uid}:3") } else { key.to_string() }
    }
}

struct State {
    cfg: Config,
    dark: bool,
    uid: String,
    started: bool,
    wheel: Vec<crate::api::WheelItem>,
    wheel_seeds: Option<Vec<String>>,
    tune_seeds: Vec<String>,
    liked_albums: std::collections::HashSet<String>,
    liked_playlists: std::collections::HashSet<String>,
    liked_waves: std::collections::HashSet<String>,
    experiments: std::collections::HashSet<String>,
    wave_busy: std::collections::HashSet<&'static str>,
    pending_playlist_likes: HashMap<String, Arc<()>>,
    playlist_card_menu: Option<(String, String)>,
    play_target_request: u64,
    grid_key: Option<String>,
    grid_titles: HashMap<String, String>,
    grid: Vec<(String, Vec<Card>)>,
    grid_tab: usize,
    landing_key: Option<String>,
    net: Option<Net>,
    pins: Vec<Pin>,
    pins_checked: Option<Instant>,
    playlists: Vec<Playlist>,
    albums: Vec<Album>,
    coll_shown: Option<Arc<Data>>,
    pl_tab: usize,
    album_tab: usize,
    list_key: Option<String>,
    list_shown: Option<Arc<Data>>,
    view: Vec<usize>,
    history: Vec<scroll_memory::Visit>,
    forward: Vec<scroll_memory::Visit>,
    track_id: Option<String>,
    track_cover: Option<String>,
    cover_view_request: u64,
    cover_hold: Timer,
    cover_big_current: bool,
    cutout_raw: Option<SharedPixelBuffer<Rgba8Pixel>>,
    cutout_gen: u64,
    cutout_from: Option<f32>,
    cutout_busy: bool,
    toast_timer: Option<Timer>,
    cards: HashMap<String, Vec<Card>>,
    search_shown: Option<Arc<Data>>,
    results_key: Option<String>,
    results_shown: Option<Arc<Data>>,
    results: Vec<Track>,
    search_timer: Option<Timer>,
    chart: Vec<Track>,
    artist_key: Option<String>,
    artist_shown: Option<Arc<Data>>,
    artist_tracks: Vec<Track>,
    liked_artists: std::collections::HashSet<String>,
    disliked_artists: Option<std::collections::HashSet<String>>,
    menu_track: Option<Track>,
    rename_key: Option<String>,
    menu_playlists: Vec<Playlist>,
    lyrics_for: Option<String>,
    lyrics_track: Option<String>,
    lyrics: Vec<crate::api::SyncLine>,
    lyrics_static: bool,
    lyric_target: i32,
    lyrics_wheel_timer: Option<Timer>,
    lyrics_mouse_timer: Option<Timer>,
    queue_ids: Vec<String>,
    queue_model: Rc<VecModel<TrackItem>>,
    blob_src: Option<SharedPixelBuffer<Rgba8Pixel>>,
    blob_requested: bool,
    vibe_key: Option<(bool, Option<[u8; 3]>)>,
    vibe: VibeAnim,
    trailer: Option<Trailer>,
    wave_tune: Vec<(crate::api::WaveSettingGroup, usize)>,
    wave_settings_epoch: u64,
    wave_selection_revision: u64,
    download: Option<ListDownload>,
}

#[derive(Default)]
struct VibeAnim {
    handle: Option<crate::vibe::Vibe>,
    mounted: bool,
    visible: Option<bool>,
    playing: Option<bool>,
    palette: Option<crate::vibe::Palette>,
    tint: Option<[u8; 4]>,
    like: Option<(String, bool)>,
    failed: bool,
    crop: [usize; 4],
}

struct Trailer {
    ids: Vec<String>,
    seeked: Option<String>,
    start: f32,
    seek_at: Option<Instant>,
    done: Option<String>,
    began: bool,
}

const TRAILER_PART: f32 = 12.5;

impl State {
    fn download_stop(&self) -> Option<&AtomicBool> {
        self.list_shown.as_ref()?;
        self.download.as_ref()?.stop_for(&self.uid, self.list_key.as_deref())
    }
}

struct Ctx {
    ui: slint::Weak<AppWindow>,
    lite: Cell<bool>,
    player: Player,
    discord: Arc<crate::discord::Discord>,
    images: Images,
    tracks: Rc<VecModel<TrackItem>>,
    list_covers: RefCell<covers::Recent>,
    lyric_tick: Timer,
    st: RefCell<State>,
}

thread_local! {
    static CTX: RefCell<Option<Rc<Ctx>>> = const { RefCell::new(None) };
}

fn with_ctx(f: impl FnOnce(&Rc<Ctx>)) {
    let c = CTX.with(|c| c.borrow().clone());
    if let Some(c) = c {
        f(&c);
    }
}

fn rgb(c: [u8; 3]) -> Color {
    Color::from_rgb_u8(c[0], c[1], c[2])
}

fn mmss(secs: f32) -> String {
    let s = secs.max(0.0) as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn mm_ss(ms: u64) -> String {
    let s = (ms + 500) / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

use crate::net::group_digits;

fn matches_track_filter(t: &Track, query: &str) -> bool {
    query.is_empty() || t.title.to_lowercase().contains(query) || t.artists.to_lowercase().contains(query)
}

const NOTHING: usize = usize::MAX;

fn is_search_shelf(key: &str) -> bool {
    matches!(key, "search-mixes" | "search-missed" | "search-newpl" | "search-history")
}

fn selected_wave_option(group: &crate::api::WaveSettingGroup, station: Option<&str>, settings: &[String]) -> usize {
    group.options.iter().position(|option| {
        if group.kind == "activity" {
            station == Some(option.seed.as_str())
        } else {
            settings.contains(&option.seed)
        }
    }).or_else(|| group.options.iter().position(|option| option.any)).unwrap_or(NOTHING)
}

fn select_wave_option(
    groups: &mut [(crate::api::WaveSettingGroup, usize)], group: usize, option: usize,
) -> Option<(Vec<String>, Option<crate::api::WaveSettingOption>)> {
    let (entry, chosen) = groups.get_mut(group)?;
    let picked = entry.options.get(option)?;
    let activity = if entry.kind == "activity" && *chosen != option {
        Some(picked.clone())
    } else {
        None
    };
    *chosen = if entry.kind == "activity" && activity.is_none() { NOTHING } else { option };
    if activity.is_none() {
        for (_, chosen) in groups.iter_mut().filter(|(entry, _)| entry.kind == "activity") {
            *chosen = NOTHING;
        }
    }
    let settings = groups.iter()
        .filter(|(entry, _)| entry.kind != "activity")
        .filter_map(|(entry, chosen)| entry.options.get(*chosen))
        .filter(|option| !option.any)
        .map(|option| option.seed.clone())
        .collect();
    Some((settings, activity))
}

fn wave_option_icon(icons: &MaterialIcons, kind: &str, option: &crate::api::WaveSettingOption) -> Image {
    if option.any { return icons.get_tune(); }
    let tag = option.seed.rsplit(':').next().unwrap_or(&option.seed);
    match (kind, tag, option.name.as_str()) {
        ("activity", "wake-up" | "wakeup" | "morning", _) | ("activity", _, "Просыпаюсь") => icons.get_wave_sun(),
        ("activity", "road-trip" | "travel" | "road", _) | ("activity", _, "В дороге") => icons.get_wave_road(),
        ("activity", "work" | "working" | "focus", _) | ("activity", _, "Работаю") => icons.get_wave_work(),
        ("activity", "training" | "sport" | "workout", _) | ("activity", _, "Тренируюсь") => icons.get_wave_fitness(),
        ("activity", "rest" | "relax", _) | ("activity", _, "Отдыхаю") => icons.get_wave_rest(),
        ("activity", "sleep" | "fall-asleep", _) | ("activity", _, "Засыпаю") => icons.get_wave_sleep(),
        ("activity", _, _) => icons.get_concerts(),
        ("diversity", "favorite" | "favourite" | "favorite-tracks", _) | ("diversity", _, "Любимое") => icons.get_like(),
        ("diversity", "popular", _) | ("diversity", _, "Популярное") => icons.get_trends(),
        ("diversity", _, _) => icons.get_wave_new(),
        ("moodEnergy", "active" | "energetic", _) | ("moodEnergy", _, "Бодрое") => icons.get_wave_energy(),
        ("moodEnergy", "calm" | "relaxed", _) | ("moodEnergy", _, "Спокойное") => icons.get_wave_rest(),
        ("moodEnergy", "sad", _) | ("moodEnergy", _, "Грустное") => icons.get_wave_sad(),
        ("moodEnergy", _, _) => icons.get_wave_happy(),
        ("language", _, _) => icons.get_language(),
        _ => icons.get_tune(),
    }
}

fn wave_menu_enabled(station: &str) -> bool {
    station != crate::api::WAVE && station != "diversity:reshuffle" && !station.starts_with("playlist:")
}

fn wave_pin_toast(pin: bool, described: bool, title: &str, about: &str) -> String {
    match (described, pin) {
        (true, true) => format!("{about} {title} теперь в боковом меню"),
        (true, false) => format!("{about} {title} больше не в боковом меню"),
        (false, true) => format!("Моя волна {title} закреплена в боковом меню"),
        (false, false) => format!("Моя волна {title} удалена из бокового меню"),
    }
}

fn wave_share_enabled(station: &str) -> bool {
    wave_menu_enabled(station) && !matches!(station.split(':').next(), Some("multivibe" | "user"))
}

fn plural<'a>(n: u64, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    let (m10, m100) = (n % 10, n % 100);
    if m10 == 1 && m100 != 11 {
        one
    } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
        few
    } else {
        many
    }
}

fn listen_time(secs: u64) -> String {
    if secs < 3600 {
        let m = (secs + 30) / 60;
        return format!("{m} {}", plural(m, "минута", "минуты", "минут"));
    }
    let halves = (secs + 900) / 1800;
    let (h, half) = (halves / 2, halves % 2 == 1);
    if half {
        format!("{h},5 часа")
    } else {
        format!("{h} {}", plural(h, "час", "часа", "часов"))
    }
}

fn date_ru(iso: &str) -> String {
    const MONTHS: [&str; 12] = [
        "января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря",
    ];
    let mut it = iso.get(..10).unwrap_or("").split('-').map(|p| p.parse::<u32>().unwrap_or(0));
    let (y, m, d) = (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0));
    if m == 0 || m > 12 {
        return String::new();
    }
    let this_year = 1970 + (crate::config::now_secs() / 31_556_952) as u32;
    if y == this_year {
        format!("{d} {}", MONTHS[m as usize - 1])
    } else {
        format!("{d} {} {y}", MONTHS[m as usize - 1])
    }
}

impl Ctx {
    fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("окно живо")
    }

    fn fade_cutout_soon(&self) {
        let (raw, from, gen) = {
            let mut st = self.st.borrow_mut();
            let (Some(raw), Some(from)) = (st.cutout_raw.clone(), st.cutout_from) else { return };
            if st.cutout_busy {
                return;
            }
            st.cutout_busy = true;
            (raw, from, st.cutout_gen)
        };
        std::thread::spawn(move || {
            let faded = fade_cutout(raw, from);
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    let (same, stale) = {
                        let mut st = c.st.borrow_mut();
                        st.cutout_busy = false;
                        let same = st.cutout_gen == gen;
                        (same, !same || st.cutout_from.is_some_and(|f| (f - from).abs() > 0.002))
                    };
                    if same {
                        let ui = c.ui();
                        let app = ui.global::<App>();
                        app.set_cutout(Image::from_rgba8(faded));
                        app.set_wave_cover(Image::default());
                    }
                    if stale {
                        c.fade_cutout_soon();
                    }
                })
            });
        });
    }

    fn size_for(&self, css: f32) -> u32 {
        ((css * self.ui().window().scale_factor()).round() as u32).clamp(1, 1000)
    }

    fn toast(self: &Rc<Self>, msg: impl Into<String>) {
        let ui = self.ui();
        ui.global::<App>().set_toast_has_cover(false);
        ui.global::<App>().set_toast_icon(Image::default());
        ui.global::<App>().set_toast(crate::i18n::tr(&msg.into()).into());
        ui.global::<App>().set_toast_link(SharedString::new());
        let t = Timer::default();
        let weak = self.ui.clone();
        t.start(TimerMode::SingleShot, Duration::from_secs(4), move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<App>().set_toast(SharedString::new());
            }
        });
        self.st.borrow_mut().toast_timer = Some(t);
    }

    fn toast_icon(self: &Rc<Self>, msg: &str, icon: Image, unset: bool) {
        self.toast(msg);
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_toast_icon(icon);
        app.set_toast_icon_unset(unset);
        app.set_toast_has_cover(true);
    }

    fn copy_with_feedback(self: &Rc<Self>, text: &str, success: &str) {
        let ui = self.ui();
        self.toast(if sys::copy_text(ui.window(), text) { success } else { "Не удалось скопировать в буфер обмена" });
    }

    fn clear_player_artwork(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_cover(Image::default());
        app.set_player_cover_blur(Image::default());
        app.set_cover_big(Image::default());
        app.set_wave_cover(Image::default());
        app.set_cutout(Image::default());
    }

    fn sync_player(self: &Rc<Self>) {
        let s = self.player.state();
        let ui = self.ui();
        let app = ui.global::<App>();

        if let Status::Failed(e) = &s.status {
            if self.st.borrow().net.is_none() && e.contains("токен") && !app.get_logged_out() {
                {
                    let mut st = self.st.borrow_mut();
                    st.cfg.forget_token();
                    st.cfg.forget_refresh();
                    st.cfg.token_expires = None;
                    st.cfg.save();
                }
                self.login_start();
            } else if app.get_toast().is_empty() && !app.get_logged_out() {
                self.toast(e.clone());
            }
        }
        if app.get_page() == Page::Settings {
            app.set_discord_status(self.discord.status().into());
        }
        if s.status == Status::Ready && self.st.borrow().net.is_none() {
            self.on_ready(&s.uid);
        }

        if s.resumed && !self.st.borrow().started {
            self.st.borrow_mut().started = true;
        }
        let started = self.st.borrow().started;
        app.set_has_track(started && s.track.is_some());
        app.set_playing(s.playing);
        #[cfg(windows)]
        crate::thumbbar::update(ui.window(), started && s.track.is_some(), s.playing);
        self.update_source(&s.source);
        app.set_likes_revision(s.likes_revision);
        app.set_loading(s.loading);
        app.set_position(s.position);
        app.set_track_format(s.format.as_str().into());
        app.set_duration(s.duration);
        app.set_volume(s.volume);
        app.set_shuffle(s.shuffle);
        app.set_repeat(match s.repeat {
            Repeat::Off => 0,
            Repeat::All => 1,
            Repeat::One => 2,
        });
        app.set_is_wave(s.source.station().is_some());
        let (source_title, context) = match &s.source {
            Source::Wave => ("Моя волна".to_string(), false),
            Source::Seed { header, title, .. } if title.is_empty() => (header.clone(), true),
            Source::Seed { header, title, .. } if header == "Моя волна" => (title.clone(), true),
            Source::Seed { header, title, .. } => (format!("{header} «{title}»"), true),
            Source::List { title, .. } => (title.clone(), true),
        };
        app.set_source_title(source_title.into());
        app.set_wave_context(context);
        self.sync_wave_menu(&s.source);
        self.sync_wheel(&s.source);

        app.set_can_prev(s.track.is_some());
        let visible_track = s.track.as_ref().filter(|_| started);
        let wave_color = visible_track.and_then(|track| track.color);
        self.sync_vibe(visible_track.is_some(), wave_color);
        self.sync_vibe_anim(started && s.playing, visible_track.is_some(), wave_color);

        self.sync_trailer(&s);
        self.sync_queue(&s);
        let tid = s.track.as_ref().map(|t| t.id.clone());
        if self.st.borrow().lyrics_track != tid {
            self.st.borrow_mut().lyrics_track = tid;
            self.reset_lyrics();
        }
        let show_lyrics = app.get_fullscreen() && app.get_fs_mode() == 2;
        if show_lyrics {
            self.update_lyric_current(s.position);
            self.sync_lyrics();
        }
        let animate_lyrics = show_lyrics && s.playing && !self.st.borrow().lyrics.is_empty();
        if animate_lyrics && !self.lyric_tick.running() {
            self.lyric_tick.start(TimerMode::Repeated, Duration::from_millis(50), || {
                with_ctx(|c| c.update_lyric_current(c.player.state().position));
            });
        } else if !animate_lyrics && self.lyric_tick.running() {
            self.lyric_tick.stop();
        }
        let Some(t) = s.track.filter(|_| started) else {
            app.set_title(SharedString::new());
            app.set_artists(SharedString::new());
            let had_track = {
                let mut st = self.st.borrow_mut();
                st.cover_hold.stop();
                st.cover_big_current = false;
                st.cutout_raw = None;
                st.cutout_gen += 1;
                st.track_cover = None;
                st.track_id.take().is_some()
            };
            if had_track || app.get_cover().size().width > 0 || app.get_cover_big().size().width > 0
                || app.get_wave_cover().size().width > 0 || app.get_cutout().size().width > 0
            {
                self.clear_player_artwork();
            }
            return;
        };
        let liked = self.player.is_liked(&t.id);
        app.set_liked(liked);
        self.vibe_like(&t.id, liked);
        app.set_disliked(s.disliked);
        let changed = self.st.borrow().track_id.as_deref() != Some(t.id.as_str());
        if changed {
            {
                let mut st = self.st.borrow_mut();
                st.track_id = Some(t.id.clone());
                st.track_cover = None;
                st.cover_big_current = false;
                if app.get_cover().size().width > 0 && !st.cover_hold.running() {
                    st.cover_hold.start(TimerMode::SingleShot, Duration::from_millis(400), || {
                        with_ctx(|c| {
                            if c.st.borrow().track_cover.is_none() {
                                let ui = c.ui();
                                let app = ui.global::<App>();
                                app.set_cover(Image::default());
                                app.set_player_cover_blur(Image::default());
                            }
                        });
                    });
                }
            }
            app.set_title(t.title.clone().into());
            app.set_artists(t.artists.clone().into());
            let names: Vec<SharedString> = t.artist_list.iter().map(|a| SharedString::from(a.name.as_str())).collect();
            app.set_artist_list(ModelRc::from(Rc::new(VecModel::from(names))));
            let longest = t.artists.split_whitespace().max_by_key(|w| w.chars().count()).unwrap_or("");
            app.set_artists_longest(longest.into());
            app.set_track_version(t.version.clone().into());
            app.set_track_explicit(t.explicit);
            app.set_has_lyrics(t.lyrics);
            if let Some(c) = t.color {
                app.set_tint(player_tint(c));
                app.set_accent(rgb(c));
            }
            self.update_artist_current();
            {
                let mut st = self.st.borrow_mut();
                st.cutout_raw = None;
                st.cutout_gen += 1;
            }
            let cutout = t.cutout_url();
            app.set_has_cutout(cutout.is_some());
            self.load_current_cover(t.id.clone(), t.cover.iter().cloned().collect(), true);
            if let Some(url) = cutout {
                let id = t.id.clone();
                self.images.get_result(&url, 1000, move |img| {
                    with_ctx(|c| {
                        if c.st.borrow().track_id.as_deref() == Some(id.as_str()) {
                            if let Some(raw) = img.and_then(Image::to_rgba8) {
                                c.st.borrow_mut().cutout_raw = Some(raw);
                                c.fade_cutout_soon();
                            } else {
                                let ui = c.ui();
                                let app = ui.global::<App>();
                                app.set_has_cutout(false);
                                if c.st.borrow().cover_big_current {
                                    c.publish_wave_cover(&app, app.get_cover_big());
                                }
                            }
                        }
                    })
                });
            }
            self.update_list_current();
        }
    }

    fn on_ready(self: &Rc<Self>, uid: &str) {
        let token = self.st.borrow().cfg.token.clone().unwrap_or_default();
        let notify = notifier();
        let net = Net::new(Api::new(&token), uid.to_string(), notify);
        self.st.borrow_mut().net = Some(net.clone());
        self.st.borrow_mut().uid = uid.to_string();
        net.get("collection");
        if self.ui().global::<App>().get_startup_loading() {
            let cfg = &self.st.borrow().cfg;
            let mut pages = vec![(Page::Search, 3), (Page::Collection, 2)];
            pages.extend([
                (!cfg.hide_nav_trends, Page::Trends, 3),
                (!cfg.hide_nav_concerts, Page::Concerts, 2),
                (!cfg.hide_nav_nonmusic, Page::Nonmusic, 2),
            ].into_iter().filter_map(|(visible, page, weight)| visible.then_some((page, weight))));
            let weight_total: usize = pages.iter().map(|(_, weight)| weight).sum();
            let remaining = Rc::new(Cell::new(pages.len()));
            let budget = self.images.warm_budget();
            for (page, weight) in pages {
                Self::schedule_cache_warmup(net.clone(), page, budget * weight / weight_total, remaining.clone());
            }
        }

        let weak = self.ui.clone();
        let api = net.api.clone();
        let uid = uid.to_string();
        std::thread::spawn(move || {
            let about = api.about();
            let pins = api.pins();
            let liked_albums = api.liked_album_ids(&uid);
            let liked_playlists = api.liked_playlist_keys(&uid);
            let liked_waves = api.liked_waves();
            let experiments = api.experiments_on();
            let less_ai = api.account_settings().ok().and_then(|v| v.get("aiContentReductionEnabled").and_then(|b| b.as_bool()));
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    let Some(ui) = weak.upgrade() else { return };
                    let app = ui.global::<App>();
                    match about {
                        Ok((name, avatar)) => {
                            app.set_login(name.into());
                            if let Some(url) = avatar {
                                let w = weak.clone();
                                c.images.get(&url, 100, move |img| {
                                    if let Some(ui) = w.upgrade() {
                                        ui.global::<App>().set_avatar(img.clone());
                                    }
                                });
                            }
                        }
                        Err(e) => log(format!("профиль: {e}")),
                    }
                    match pins {
                        Ok(p) => c.set_pins(p),
                        Err(e) => log(format!("pins: {e}")),
                    }
                    match liked_albums {
                        Ok(ids) => c.st.borrow_mut().liked_albums = ids.into_iter().collect(),
                        Err(e) => log(format!("понравившиеся альбомы: {e}")),
                    }
                    match liked_playlists {
                        Ok(keys) => c.st.borrow_mut().liked_playlists = keys.into_iter().collect(),
                        Err(e) => log(format!("понравившиеся плейлисты: {e}")),
                    }
                    match liked_waves {
                        Ok(keys) => c.st.borrow_mut().liked_waves = keys,
                        Err(e) => log(format!("волны в Коллекции: {e}")),
                    }
                    match experiments {
                        Ok(on) => c.st.borrow_mut().experiments = on,
                        Err(e) => log(format!("эксперименты: {e}")),
                    }
                    c.update_playlist_cards();
                    if let Some(on) = less_ai {
                        crate::api::LESS_AI.store(on, std::sync::atomic::Ordering::Relaxed);
                        app.set_less_ai(on);
                    }
                })
            });
        });
        let s = self.player.state();
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_plus(s.has_plus);
        if app.get_login().is_empty() {
            app.set_login(s.login.into());
        }
    }

    fn schedule_cache_warmup(net: Net, page: Page, budget: usize, remaining: Rc<Cell<usize>>) {
        Timer::single_shot(Duration::from_millis(100), move || with_ctx(|c| {
            if !c.warmup_is_current(&net) { return; }
            let ui = c.ui();
            let navbar = if ui.global::<App>().get_nav_collapsed() { 80.0 } else { 224.0 };
            let width = ui.window().size().to_logical(ui.window().scale_factor()).width;
            let content = (width - navbar - 86.0).max(0.0);
            let Some(mut covers) = c.startup_page_covers(&net, page, content) else {
                Self::schedule_cache_warmup(net, page, budget, remaining);
                return;
            };
            let mut seen = std::collections::HashSet::new();
            let mut available = budget;
            covers.retain(|(url, size)| {
                let bytes = *size as usize * *size as usize * 4;
                if bytes > available || !seen.insert((url.clone(), *size)) {
                    return false;
                }
                available -= bytes;
                true
            });
            let pending = Rc::new(Cell::new(covers.len().max(1)));
            let finished = move || {
                pending.set(pending.get() - 1);
                if pending.get() == 0 {
                    remaining.set(remaining.get() - 1);
                    if remaining.get() == 0 {
                        with_ctx(|c| {
                            if c.warmup_is_current(&net) {
                                c.ui().global::<App>().set_startup_loading(false);
                            }
                        });
                    }
                }
            };
            if covers.is_empty() {
                finished();
            } else {
                for (url, size) in covers {
                    c.images.warm(&url, size, finished.clone());
                }
            }
        }));
    }

    fn startup_page_covers(&self, net: &Net, page: Page, width: f32) -> Option<Vec<(String, u32)>> {
        let data = match page {
            Page::Search => net.get("search-landing")?,
            Page::Collection => net.get("collection")?,
            _ => return self.startup_landing_covers(net, page, width),
        };
        let mut covers = Vec::new();
        let card_count = ((width + 16.0) / 202.0).floor() as usize + 1;
        let mut push = |uri: Option<&str>, css| {
            if let Some(uri) = uri.filter(|uri| !uri.is_empty()) {
                let size = self.size_for(css);
                covers.push((crate::api::pic(uri, size), size));
            }
        };
        match data.as_deref() {
            Ok(Data::Collection(data)) => {
                push(data.likes_cover.as_deref(), 58.0);
                for track in &data.likes_preview {
                    push(track.cover.as_deref(), 40.0);
                }
                for artist in data.top_artists.iter().take(card_count) {
                    push(artist.artist.cover.as_deref(), 191.0);
                }
                if let Some((_, playlists)) = data.playlist_tabs.first() {
                    for playlist in playlists.iter().take(card_count) {
                        push(playlist.covers.first().map(String::as_str), 186.0);
                    }
                }
                if let Some((_, albums)) = data.album_tabs.first() {
                    for album in albums.iter().take(card_count) {
                        push(album.cover.as_deref(), 186.0);
                    }
                }
            }
            Ok(Data::SearchLanding(data)) => {
                for (cards, css) in [(&data.mixes, 112.0), (&data.missed, 186.0), (&data.new_playlists, 186.0), (&data.history, 186.0)] {
                    for card in cards.iter().take(card_count) {
                        for (slot, uri) in card.covers.iter().take(3).enumerate() {
                            push(Some(uri), if slot == 0 { css } else { css * 0.6 });
                        }
                    }
                }
                for row in data.chart.iter().take(8) {
                    push(row.track.cover.as_deref(), 40.0);
                }
            }
            _ => {}
        }
        Some(covers)
    }

    fn warmup_is_current(&self, net: &Net) -> bool {
        self.st.borrow().net.as_ref().is_some_and(|active| active.same_session(net))
            && self.ui().global::<App>().get_startup_loading()
    }

    fn set_pins(self: &Rc<Self>, pins: Vec<Pin>) {
        if self.st.borrow().pins == pins {
            return;
        }
        let items: Vec<PinItem> = pins
            .iter()
            .map(|p| PinItem { title: p.title.clone().into(), subtitle: p.subtitle.clone().into(), cover: Image::default(), round: p.round })
            .collect();
        let model = Rc::new(VecModel::from(items));
        self.ui().global::<App>().set_pins(ModelRc::from(model.clone()));
        let size = self.size_for(40.0);
        for (i, p) in pins.iter().enumerate() {
            if let Some(uri) = &p.cover {
                let m = model.clone();
                self.images.get(&crate::api::pic(uri, size), size, move |img| {
                    if let Some(mut row) = m.row_data(i) {
                        row.cover = img.clone();
                        m.set_row_data(i, row);
                    }
                });
            }
        }
        self.st.borrow_mut().pins = pins;
        self.update_playlist_cards();
    }

    fn navigate(self: &Rc<Self>, page: Page, key: Option<String>, remember: bool) {
        self.open_page(page, key, remember, None);
    }

    fn open_page(self: &Rc<Self>, page: Page, key: Option<String>, remember: bool, back: Option<scroll_memory::Spot>) {
        let key = match key {
            Some(k) if page == Page::List && k.strip_prefix("playlist:").and_then(|s| s.strip_suffix(":3")) == Some(self.st.borrow().uid.as_str()) => Some("likes".into()),
            key => key,
        };
        let ui = self.ui();
        let app = ui.global::<App>();
        self.check_pins();
        app.set_text_focused(false);
        let from = app.get_page();
        let cur = self.here();
        let moved = cur.0 != page || cur.1 != key;
        if remember {
            let mut st = self.st.borrow_mut();
            if moved && st.history.last().map(|v| &v.0) != Some(&cur) {
                st.history.push((cur, scroll_memory::take(&app)));
                if st.history.len() > 100 {
                    st.history.remove(0);
                }
            }
            st.forward.clear();
        }
        if moved {
            wheel::cancel();
            self.close_track_card();
            self.close_wave_settings();
            scroll_memory::show(&app, back);
        }
        if page != Page::List {
            self.images.cancel_pending();
        }
        app.set_menu_open(false);
        app.set_page(page);
        app.set_hint_open(false);
        app.set_cover_open(false);
        app.set_overview_open(false);
        if from != page {
            self.release_page(from);
        }
        app.set_can_back(!self.st.borrow().history.is_empty());
        app.set_can_forward(!self.st.borrow().forward.is_empty());
        match page {
            Page::List => {
                if let Some(k) = key {
                    let same = self.st.borrow().list_key.as_deref() == Some(k.as_str());
                    if !same {
                        self.images.cancel_pending();
                        let mut st = self.st.borrow_mut();
                        st.list_key = Some(k);
                        st.list_shown = None;
                        st.view.clear();
                        drop(st);
                        self.tracks.set_vec(Vec::new());
                        app.set_list_disks(ModelRc::default());
                        app.set_list_filter(SharedString::new());
                        app.set_list_edit(0);
                        app.set_list_desc_raw(SharedString::new());
                        app.set_list_title(SharedString::new());
                        app.set_list_desc(SharedString::new());
                        app.set_list_meta(SharedString::new());
                        app.set_list_cover(Image::default());
                        app.set_list_label(SharedString::new());
                        app.set_list_label_id(SharedString::new());
                        app.set_list_tab(0);
                        app.set_list_tabs(ModelRc::default());
                        app.set_list_about(ModelRc::default());
                    }
                }
                self.refresh_list();
            }
            Page::Collection => self.refresh_collection(),
            Page::Search => {
                let text = app.get_search_text();
                let tracks_only = key.as_deref() == Some(SEARCH_TRACK_KIND) && !text.trim().is_empty();
                self.refresh_search();
                if app.get_search_tracks_only() != tracks_only {
                    app.set_search_tracks_only(tracks_only);
                    self.search_now(text.to_string());
                } else {
                    self.refresh_results();
                }
            }
            Page::Artist => {
                if let Some(k) = key {
                    if self.st.borrow().artist_key.as_deref() != Some(k.as_str()) {
                        self.images.cancel_pending();
                        let mut st = self.st.borrow_mut();
                        st.artist_key = Some(k);
                        st.artist_shown = None;
                        drop(st);
                        app.set_ar_name(SharedString::new());
                        app.set_ar_listeners(SharedString::new());
                        app.set_ar_cover(Image::default());
                        app.set_ar_familiar(SharedString::new());
                        app.set_ar_popular(ModelRc::default());
                        for f in [App::set_ar_release, App::set_ar_studio, App::set_ar_albums, App::set_ar_playlists, App::set_ar_compilations, App::set_ar_similar] {
                            f(&app, ModelRc::default());
                        }
                        app.set_ar_tint(Color::from_argb_u8(0, 0, 0, 0));
                    }
                }
                self.refresh_artist();
            }
            Page::Artists => self.refresh_my_artists(),
            Page::Trends | Page::Concerts | Page::Nonmusic => self.refresh_landing(),
            Page::Landing => {
                let other = key.filter(|k| self.st.borrow().landing_key.as_ref() != Some(k));
                if let Some(k) = &other {
                    self.release_landing();
                    self.st.borrow_mut().landing_key = Some(k.clone());
                }
                if other.is_some() || from != page {
                    app.set_landing_title(SharedString::new());
                }
                self.refresh_landing();
            }
            Page::Chart => self.refresh_chart(),
            Page::History => self.enter_history(),
            Page::Grid => {
                if let Some(k) = key {
                    let previous = self.st.borrow_mut().grid_key.replace(k.clone());
                    if previous.as_ref() != Some(&k) {
                        app.set_grid_label_popular(false);
                    }
                }
                self.refresh_grid();
            }
            _ => {}
        }
    }

    fn refresh_grid(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let Some(key) = self.st.borrow().grid_key.clone() else { return };
        let title = self.st.borrow().grid_titles.get(&key).cloned().unwrap_or_default();
        let label_overview = key.starts_with("label:");
        let label_releases = key.starts_with("label-releases:");
        let by_popularity = app.get_grid_label_popular();
        app.set_grid_title(title.into());
        app.set_grid_tabs(ModelRc::default());
        app.set_grid_cards(ModelRc::default());
        app.set_grid_create(false);
        app.set_grid_label(label_overview);
        app.set_grid_mix(key == "search-mixes");
        app.set_grid_status(SharedString::new());
        app.set_grid_loading(true);
        app.set_grid_label_sortable(label_releases);
        app.set_grid_label_releases(ModelRc::default());
        app.set_grid_label_artists(ModelRc::default());
        {
            let mut st = self.st.borrow_mut();
            st.grid.clear();
            st.grid_tab = 0;
        }
        let Some(net) = self.st.borrow().net.clone() else { return };
        if is_search_shelf(&key) {
            self.refresh_search_shelf(&net, &key);
            return;
        }
        let cached = self.st.borrow().cards.get(key.split(':').next().unwrap_or("")).cloned().unwrap_or_default();
        std::thread::spawn(move || {
            let (block, arg) = key.split_once(':').unwrap_or((key.as_str(), ""));
            let one = |r: Result<Vec<Card>, String>| r.map(|c| vec![(String::new(), c)]);
            let mut title = None;
            let res = match block {
                "tag" => one(net.api.tag_playlists(arg).map(|(t, c)| {
                    title = Some(t).filter(|t| !t.is_empty());
                    c
                })),
                "nm-category" => one(net.api.nonmusic_category(arg).map(|(t, c)| {
                    title = Some(t).filter(|t| !t.is_empty());
                    c
                })),
                "shelf" => net.api.bookshelf(),
                "playlists" => net.api.collection_tabs("playlists-liked-and-playlists-created"),
                "albums" => net.api.collection_tabs("albums-liked-and-albums-presaved"),
                "label" => (|| {
                    Ok(vec![
                        (String::new(), net.api.label_albums(arg, 12, false)?),
                        (String::new(), net.api.label_artists(arg, 12)?),
                    ])
                })(),
                "label-releases" => one(net.api.label_albums(arg, 100, by_popularity)),
                "label-artists" => one(net.api.label_artists(arg, 100)),
                "ar-studio" => one(net.api.artist_albums(arg, "discography-albums")),
                "ar-albums" => one(net.api.artist_albums(arg, "direct-albums")),
                "ar-compilations" => one(net.api.artist_albums(arg, "also-albums")),
                "ar-similar" => one(net.api.similar_artists(arg)),
                "entities" => one(net.api.block_entities(arg)),
                "disliked-artists" => one(net.api.disliked_artists(&net.uid).map(|list| list.iter().map(crate::api::artist_card).collect())),
                _ => Ok(vec![(String::new(), cached)]),
            };
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    let ui = c.ui();
                    let app = ui.global::<App>();
                    if app.get_page() != Page::Grid || c.st.borrow().grid_key.as_deref() != Some(key.as_str())
                        || (label_releases && app.get_grid_label_popular() != by_popularity) {
                        return;
                    }
                    app.set_grid_loading(false);
                    match res {
                        Ok(tabs) if label_overview => {
                            let mut cards = tabs.into_iter().map(|(_, cards)| cards);
                            app.set_grid_label_releases(c.card_model("label-releases", &cards.next().unwrap_or_default(), 191.0));
                            app.set_grid_label_artists(c.card_model("label-artists", &cards.next().unwrap_or_default(), 191.0));
                        }
                        Ok(tabs) => {
                            if let Some(t) = title {
                                c.ui().global::<App>().set_grid_title(t.as_str().into());
                                c.st.borrow_mut().grid_titles.insert(key.clone(), t);
                            }
                            c.st.borrow_mut().grid = tabs;
                            c.show_grid_tab();
                        }
                        Err(e) => {
                            app.set_grid_status(crate::i18n::tr("Не удалось загрузить раздел").into());
                            c.toast(format!("Не удалось загрузить: {e}"));
                        }
                    }
                })
            });
        });
    }

    fn refresh_search_shelf(self: &Rc<Self>, net: &Net, key: &str) {
        let Some(result) = net.get("search-landing") else { return };
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_grid_loading(false);
        let Ok(data) = result else {
            app.set_grid_status(crate::i18n::tr("Не удалось загрузить раздел").into());
            return;
        };
        let Data::SearchLanding(data) = data.as_ref() else { return };
        let cards = match key {
            "search-mixes" => &data.mixes,
            "search-missed" => &data.missed,
            "search-newpl" => &data.new_playlists,
            "search-history" => &data.history,
            _ => return,
        };
        self.st.borrow_mut().grid = vec![(String::new(), cards.clone())];
        self.show_grid_tab();
    }

    fn show_grid_tab(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let (names, cards, tab, playlists) = {
            let st = self.st.borrow();
            let tab = st.grid_tab.min(st.grid.len().saturating_sub(1));
            let names: Vec<SharedString> = st
                .grid
                .iter()
                .enumerate()
                .map(|(i, (t, items))| if i == tab { format!("{t} • {}", items.len()) } else { t.clone() }.into())
                .collect();
            let cards = st.grid.get(tab).map(|t| t.1.clone()).unwrap_or_default();
            (names, cards, tab, st.grid_key.as_deref() == Some("playlists"))
        };
        app.set_grid_tabs(ModelRc::from(Rc::new(VecModel::from(names))));
        app.set_grid_tab(tab as i32);
        app.set_grid_create(playlists && tab == 0);
        let size = if app.get_grid_mix() { 112.0 } else { 204.0 };
        let model = self.card_model("grid", &cards, size);
        app.set_grid_cards(model);
    }

    fn refresh_my_artists(self: &Rc<Self>) {
        self.show_my_top();
        let Some(net) = self.st.borrow().net.clone() else { return };
        let uid = self.st.borrow().uid.clone();
        std::thread::spawn(move || match net.api.liked_artists(&uid) {
            Ok(list) => {
                let _ = slint::invoke_from_event_loop(move || {
                    with_ctx(|c| {
                        if c.ui().global::<App>().get_page() != Page::Artists {
                            return;
                        }
                        let cards: Vec<Card> = list
                            .iter()
                            .map(|a| Card {
                                title: a.name.clone(),
                                subtitle: String::new(),
                                year: String::new(),
                                likes: None,
                                covers: a.cover.iter().cloned().collect(),
                                round: true,
                                explicit: false,
                                target: format!("artist:{}", a.id),
                                kind: String::new(),
                            })
                            .collect();
                        let model = c.card_model("my-artists", &cards, 178.0);
                        c.ui().global::<App>().set_my_artists(model);
                    })
                });
            }
            Err(e) => net.say(format!("Не удалось загрузить исполнителей: {e}")),
        });
    }

    fn show_my_top(self: &Rc<Self>) {
        let Some(data) = self.collection() else { return };
        if let Data::Collection(c) = &*data {
            self.set_top_artists(c);
        }
    }

    fn refresh(self: &Rc<Self>) {
        let said = self.st.borrow().net.as_ref().and_then(|n| n.toast.lock().unwrap().take());
        if let Some((msg, _)) = said {
            self.toast(msg);
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        match app.get_page() {
            Page::List => self.refresh_list(),
            Page::Collection => self.refresh_collection(),
            Page::Search => {
                self.refresh_search();
                self.refresh_results();
            }
            Page::Artist => self.refresh_artist(),
            Page::Artists => self.show_my_top(),
            Page::Trends | Page::Concerts | Page::Nonmusic | Page::Landing => self.refresh_landing(),
            Page::Chart => self.refresh_chart(),
            Page::History => self.refresh_history(),
            Page::Grid if app.get_grid_loading() => {
                let st = self.st.borrow();
                let request = st.grid_key.as_ref().filter(|key| is_search_shelf(key)).cloned().zip(st.net.clone());
                drop(st);
                if let Some((key, net)) = request {
                    self.refresh_search_shelf(&net, &key);
                }
            }
            _ => {}
        }
        if self.ui().global::<App>().get_menu_open() {
            self.load_menu_playlists();
        }
    }

    fn refresh_collection(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let Some(net) = self.st.borrow().net.clone() else { return };
        match net.get("collection") {
            None => app.set_coll_loading(true),
            Some(Err(e)) => {
                app.set_coll_loading(false);
                self.toast(format!("Не удалось загрузить коллекцию: {e}"));
            }
            Some(Ok(data)) => {
                app.set_coll_loading(false);
                if self.st.borrow().coll_shown.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data)) {
                    return;
                }
                let previous = self.st.borrow_mut().coll_shown.replace(data.clone());
                if let Data::Collection(c) = &*data {
                    self.show_likes_preview(c);
                    if let Some(Data::Collection(old)) = previous.as_deref() {
                        if old.likes_cover == c.likes_cover && Arc::ptr_eq(&old.top_artists, &c.top_artists)
                            && Arc::ptr_eq(&old.playlist_tabs, &c.playlist_tabs) && Arc::ptr_eq(&old.album_tabs, &c.album_tabs) {
                            return;
                        }
                    }
                    self.show_collection(c);
                }
            }
        }
    }

    fn collection(&self) -> Option<Arc<Data>> {
        if let Some(d) = self.st.borrow().coll_shown.clone() {
            return Some(d);
        }
        let net = self.st.borrow().net.clone()?;
        net.get("collection")?.ok()
    }

    fn load_cover<T: Clone + 'static>(&self, model: &Rc<VecModel<T>>, i: usize, uri: Option<&str>, css: f32, set: fn(&mut T, Image)) {
        let Some(uri) = uri else { return };
        let size = self.size_for(css);
        let m = Rc::downgrade(model);
        self.images.get(&crate::api::pic(uri, size), size, move |img| {
            let Some(m) = m.upgrade() else { return };
            if let Some(mut row) = m.row_data(i) {
                set(&mut row, img.clone());
                m.set_row_data(i, row);
            }
        });
    }

    fn cover<T>(&self, uri: Option<&str>, css: f32, set: fn(&mut T, Image)) -> Option<covers::Cover<T>> {
        let px = self.size_for(css);
        uri.filter(|u| !u.is_empty()).map(|u| covers::Cover { url: crate::api::pic(u, px), px, set })
    }

    fn show_likes_preview(&self, c: &Collection) {
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_likes_subtitle(tracks_word(c.likes_count).into());
        let preview = Rc::new(VecModel::from(c.likes_preview.iter().map(|t| self.track_item(t)).collect::<Vec<_>>()));
        app.set_likes_preview(ModelRc::from(preview.clone()));
        for (i, t) in c.likes_preview.iter().enumerate() {
            self.load_cover(&preview, i, t.cover.as_deref(), 40.0, |r, img| r.cover = img);
        }
    }

    fn show_collection(self: &Rc<Self>, c: &Collection) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if let Some(uri) = &c.likes_cover {
            let size = self.size_for(58.0);
            let w = self.ui.clone();
            self.images.get(&crate::api::pic(uri, size), size, move |img| {
                if let Some(ui) = w.upgrade() {
                    ui.global::<App>().set_likes_cover(img.clone());
                }
            });
        }

        self.set_top_artists(c);

        let names = |tabs: Vec<SharedString>| ModelRc::from(Rc::new(VecModel::from(tabs)));
        app.set_playlist_tabs(names(c.playlist_tabs.iter().map(|t| SharedString::from(t.0.as_str())).collect()));
        app.set_album_tabs(names(c.album_tabs.iter().map(|t| SharedString::from(t.0.as_str())).collect()));
        self.show_playlist_tab();
    }

    fn set_top_artists(self: &Rc<Self>, c: &crate::api::Collection) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let top = Rc::new(VecModel::from(
            c.top_artists
                .iter()
                .map(|a| TopArtistItem {
                    name: a.artist.name.clone().into(),
                    cover: Image::default(),
                    rank: a.position.to_string().into(),
                    trend: match (a.position, a.progress.as_str()) {
                        (1, _) => 0,
                        (_, "up") => 2,
                        (_, "down") => 3,
                        (_, "new") => 4,
                        _ => 1,
                    },
                    time: listen_time(a.seconds).into(),
                })
                .collect::<Vec<_>>(),
        ));
        app.set_top_artists(ModelRc::from(top.clone()));
        for (i, a) in c.top_artists.iter().enumerate() {
            self.load_cover(&top, i, a.artist.cover.as_deref(), 191.0, |r, img| r.cover = img);
        }
        self.show_album_tab();
    }

    fn show_playlist_tab(self: &Rc<Self>) {
        let Some(data) = self.collection() else { return };
        let Data::Collection(c) = &*data else { return };
        let tab = self.st.borrow().pl_tab.min(c.playlist_tabs.len().saturating_sub(1));
        let pls = c.playlist_tabs.get(tab).map(|t| t.1.clone()).unwrap_or_default();
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_playlist_tab(tab as i32);
        let rows = pls
            .iter()
            .map(|p| {
                let item = CardItem {
                    title: p.title.clone().into(),
                    playlist_target: format!("playlist:{}:{}", p.uid, p.kind).into(),
                    ..Default::default()
                };
                (item, self.cover(p.covers.first().map(|s| s.as_str()), 186.0, |r: &mut CardItem, img| r.cover = img).into_iter().collect())
            })
            .collect();
        app.set_playlists(ModelRc::from(CoverModel::new(&self.images, rows)));
        self.st.borrow_mut().playlists = pls;
    }

    fn show_album_tab(self: &Rc<Self>) {
        let Some(data) = self.collection() else { return };
        let Data::Collection(c) = &*data else { return };
        let tab = self.st.borrow().album_tab.min(c.album_tabs.len().saturating_sub(1));
        let albums = c.album_tabs.get(tab).map(|t| t.1.clone()).unwrap_or_default();
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_album_tab(tab as i32);
        let rows = albums
            .iter()
            .map(|a| {
                let item = CardItem { title: a.title.clone().into(), subtitle: a.artists.clone().into(), ..Default::default() };
                (item, self.cover(a.cover.as_deref(), 186.0, |r: &mut CardItem, img| r.cover = img).into_iter().collect())
            })
            .collect();
        app.set_albums(ModelRc::from(CoverModel::new(&self.images, rows)));
        self.st.borrow_mut().albums = albums;
    }

    fn track_item(&self, t: &Track) -> TrackItem {
        TrackItem {
            id: t.id.as_str().into(),
            title: t.title.clone().into(),
            version: t.version.clone().into(),
            artists: t.artists.clone().into(),
            duration: mm_ss(t.duration_ms).into(),
            cover: Image::default(),
            explicit: t.explicit,
            best: t.best,
            available: true,
            artist_names: ModelRc::from(Rc::new(VecModel::from(
                t.artist_list.iter().map(|a| SharedString::from(a.name.as_str())).collect::<Vec<_>>(),
            ))),
            shift: 0,
            num: 0,
            date: SharedString::new(),
            soon: false,
        }
    }

    fn refresh_list(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let (net, key) = {
            let st = self.st.borrow();
            (st.net.clone(), st.list_key.clone())
        };
        let (Some(net), Some(key)) = (net, key) else {
            app.set_list_loading(true);
            return;
        };
        match net.get(&key) {
            None => app.set_list_loading(true),
            Some(Err(e)) => {
                app.set_list_loading(false);
                self.toast(format!("Не удалось загрузить: {e}"));
            }
            Some(Ok(data)) => {
                app.set_list_loading(false);
                if self.st.borrow().list_shown.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data)) {
                    return;
                }
                let previous = self.st.borrow_mut().list_shown.replace(data.clone());
                if let Data::List(l) = &*data {
                    if let Some(Data::List(old)) = previous.as_deref() {
                        if old.kind == ListKind::Likes && l.kind == ListKind::Likes && self.update_liked_rows(&old.tracks, &l.tracks) {
                            self.update_list_current();
                            return;
                        }
                    }
                    self.show_list_header(l);
                    self.track_card_list_loaded(l);
                    self.apply_filter();
                }
            }
        }
    }

    fn show_list_header(self: &Rc<Self>, l: &ListData) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let soft = |c: [u8; 3]| Color::from_argb_u8(38, c[0], c[1], c[2]);
        app.set_list_desc(SharedString::new());
        app.set_list_year(SharedString::new());
        app.set_list_likes(SharedString::new());
        app.set_list_label(SharedString::new());
        app.set_list_label_id(SharedString::new());
        app.set_list_own(false);
        app.set_list_artist_cover(Image::default());
        app.set_list_tint(Color::from_argb_u8(0, 0, 0, 0));
        match l.kind {
            ListKind::Likes => {
                app.set_list_kind("likes".into());
                app.set_list_kind_label(crate::i18n::tr("Плейлист").into());
                app.set_list_meta(app.get_login());
                app.set_list_tint(Color::from_rgb_u8(217, 217, 217));
            }
            ListKind::Artist => {
                app.set_list_kind("artist".into());
                app.set_list_kind_label(crate::i18n::tr("Популярные треки").into());
                app.set_list_meta(tracks_word(l.tracks.len() as u64).into());
                if let Some(c) = l.artist.as_ref().and_then(|a| a.color) {
                    app.set_list_tint(soft(c));
                }
            }
            ListKind::Album => {
                let a = l.album.as_ref();
                app.set_list_kind("album".into());
                app.set_list_kind_label(crate::i18n::tr(album_kind_word(a.map(|a| a.kind.as_str()).unwrap_or(""))).into());
                app.set_list_meta(a.map(|a| a.artists.clone()).unwrap_or_default().into());
                let names: Vec<SharedString> = a.map(|a| a.artist_list.iter().map(|x| SharedString::from(x.name.as_str())).collect()).unwrap_or_default();
                app.set_list_artists(ModelRc::from(Rc::new(VecModel::from(names))));
                app.set_list_year(a.and_then(|a| a.year).map(|y| y.to_string()).unwrap_or_default().into());
                app.set_list_likes(a.map(|a| group_digits(a.likes)).unwrap_or_default().into());
                app.set_list_label(a.map(|a| a.label.clone()).unwrap_or_default().into());
                app.set_list_label_id(a.and_then(|a| a.label_id).map(|id| id.to_string()).unwrap_or_default().into());
                app.set_list_liked(a.is_some_and(|a| self.st.borrow().liked_albums.contains(&a.id)));
                if let Some(c) = l.tracks.first().and_then(|t| t.color) {
                    app.set_list_tint(soft(c));
                }
                if let Some(uri) = a.and_then(|a| a.artist_cover.clone()) {
                    let size = self.size_for(20.0);
                    let w = self.ui.clone();
                    self.images.get(&crate::api::pic(&uri, size), size, move |img| {
                        if let Some(ui) = w.upgrade() {
                            ui.global::<App>().set_list_artist_cover(img.clone());
                        }
                    });
                }
            }
            _ => {
                let p = l.playlist.as_ref();
                let date = p.map(|p| date_ru(&p.modified)).unwrap_or_default();
                let mine = p.is_some_and(|p| p.uid == self.st.borrow().uid);
                let raw = p.map(|p| p.description.clone()).unwrap_or_default();
                app.set_list_desc_raw(raw.clone().into());
                let desc = match raw {
                    d if d.is_empty() && mine => format!("{} ...", crate::i18n::tr("Добавить описание")),
                    d => d,
                };
                app.set_list_kind("playlist".into());
                app.set_list_kind_label(crate::i18n::tr("Плейлист").into());
                app.set_list_own(mine);
                if let Some(p) = p {
                    let key = format!("playlist:{}:{}", p.uid, p.kind);
                    app.set_list_liked(self.st.borrow().liked_playlists.contains(&key));
                    if p.likes > 0 {
                        app.set_list_likes(group_digits(p.likes).into());
                    }
                }
                app.set_list_desc(desc.into());
                app.set_list_meta(
                    match p {
                        Some(p) if !date.is_empty() => format!("{} обновил плейлист {date}", p.owner),
                        Some(p) => p.owner.clone(),
                        None => String::new(),
                    }
                    .into(),
                );
                if let Some(c) = p.and_then(|p| p.color) {
                    app.set_list_tint(soft(c));
                }
            }
        }
        match self.st.borrow().list_key.as_deref() {
            Some("dislikes") => app.set_list_kind("dislikes".into()),
            Some("new-episodes") => app.set_list_kind("plain".into()),
            _ => {}
        }
        self.show_album_about(l);
        app.set_list_title(l.title.clone().into());
        if l.playlist.is_some() && self.st.borrow().rename_key.is_some() && self.st.borrow().rename_key == self.st.borrow().list_key {
            self.st.borrow_mut().rename_key = None;
            app.set_list_edit_request(1);
        }
        app.set_pinned(self.list_target().is_some_and(|t| self.is_pinned(&t)));
        if let Some(uri) = l.covers.first() {
            let size = self.size_for(204.0);
            let weak = self.ui.clone();
            let key = self.st.borrow().list_key.clone();
            self.images.get(&crate::api::pic(uri, size), size, move |img| {
                with_ctx(|c| {
                    if c.st.borrow().list_key == key {
                        if let Some(ui) = weak.upgrade() {
                            ui.global::<App>().set_list_cover(img.clone());
                        }
                    }
                })
            });
        }
    }

    fn list(&self) -> Option<Arc<Data>> {
        self.st.borrow().list_shown.clone()
    }

    fn update_liked_rows(&self, old: &[Track], new: &[Track]) -> bool {
        if old.len().abs_diff(new.len()) != 1 { return false; }
        let added = new.len() > old.len();
        let (long, short) = if added { (new, old) } else { (old, new) };
        let i = long.iter().zip(short).position(|(a, b)| a.id != b.id).unwrap_or(short.len());
        if !long[i + 1..].iter().zip(&short[i..]).all(|(a, b)| a.id == b.id) { return false; }
        let mut st = self.st.borrow_mut();
        let pos = st.view.partition_point(|&index| index < i);
        if added {
            for index in &mut st.view[pos..] { *index += 1; }
            let q = self.ui().global::<App>().get_list_filter().to_lowercase();
            if matches_track_filter(&long[i], &q) {
                st.view.insert(pos, i);
                drop(st);
                self.tracks.insert(pos, self.track_item(&long[i]));
            }
        } else {
            let visible = st.view.get(pos) == Some(&i);
            if visible { st.view.remove(pos); }
            for index in &mut st.view[pos..] { *index -= 1; }
            drop(st);
            if visible { self.tracks.remove(pos); }
        }
        true
    }

    fn apply_filter(self: &Rc<Self>) {
        let Some(data) = self.list() else { return };
        let Data::List(l) = &*data else { return };
        let q = self.ui().global::<App>().get_list_filter().to_lowercase();
        let view: Vec<usize> = l
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| matches_track_filter(t, &q))
            .map(|(i, _)| i)
            .collect();
        let mut items: Vec<TrackItem> = view
            .iter()
            .map(|&i| self.track_item(&l.tracks[i]))
            .collect();
        let mut heads: Vec<DiskRow> = Vec::new();
        if l.kind == ListKind::Album && view.len() == l.tracks.len() {
            let season = l.album.as_ref().is_some_and(|a| matches!(a.kind.as_str(), "podcast" | "audiobook" | "fairy-tale"));
            let word = crate::i18n::tr(if season { "Сезон {number}" } else { "Диск {number}" });
            let mut start = 0;
            for (row, (item, t)) in items.iter_mut().zip(&l.tracks).enumerate() {
                if let Some(n) = t.disk {
                    heads.push(DiskRow { slot: (row + heads.len()) as i32, text: word.replace("{number}", &n.to_string()).into() });
                    start = row;
                }
                if !heads.is_empty() {
                    item.shift = heads.len() as i32;
                    item.num = (row - start + 1) as i32;
                }
            }
        }
        album_about::set_episode_dates(l, &view, &mut items);
        self.ui().global::<App>().set_list_disks(ModelRc::from(Rc::new(VecModel::from(heads))));
        self.st.borrow_mut().view = view;
        self.tracks.set_vec(items);
        self.update_list_current();
    }

    fn view_track(&self, i: usize) -> Option<Track> {
        let data = self.list()?;
        let Data::List(l) = &*data else { return None };
        let idx = *self.st.borrow().view.get(i)?;
        l.tracks.get(idx).cloned()
    }

    fn list_id(l: &ListData, page: &str) -> String {
        match (&l.playlist, &l.album, &l.artist) {
            (Some(p), _, _) => format!("{}:{}", p.uid, p.kind),
            (_, Some(a), _) => a.id.clone(),
            (_, _, Some(a)) => a.id.clone(),
            _ if l.kind == ListKind::Likes => "likes".into(),
            _ => page.to_owned(),
        }
    }

    fn shown_list_id(&self, list: &ListData) -> String {
        Self::list_id(list, self.st.borrow().list_key.as_deref().unwrap_or_default())
    }

    fn update_source(&self, source: &Source) {
        let playing = |expected: ListKind, id: &str| {
            matches!(source, Source::List { kind, id: current, .. } if *kind == expected && current == id)
        };
        let list = self.list().is_some_and(|data| match &*data {
            Data::List(l) => playing(l.kind, &self.shown_list_id(l)),
            _ => false,
        });
        let artist = self.current_artist().is_some_and(|(id, _)| playing(ListKind::Artist, &id));
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_list_source(list);
        app.set_ar_source(artist);
    }

    fn update_list_current(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let s = self.player.state();
        let cur = (|| {
            let data = self.list()?;
            let Data::List(l) = &*data else { return None };
            let same_list = matches!(&s.source, Source::List { kind, id, .. } if *kind == l.kind && *id == self.shown_list_id(l));
            if !same_list && l.kind != ListKind::Album {
                return None;
            }
            let tid = &s.track.as_ref()?.id;
            let st = self.st.borrow();
            st.view.iter().position(|&i| l.tracks[i].id == *tid)
        })();
        app.set_list_current(cur.map(|i| i as i32).unwrap_or(-1));
        self.update_source(&s.source);
    }

    fn play_header(self: &Rc<Self>) {
        if self.ui().global::<App>().get_list_source() {
            self.player.send(Cmd::PlayPause);
        } else {
            self.play_list(0);
        }
    }

    fn request_cover(self: &Rc<Self>, i: usize) {
        let Some(row) = self.tracks.row_data(i) else { return };
        let far = self.list_covers.borrow_mut().touch(i);
        if let Some((far, mut row)) = far.and_then(|far| Some((far, self.tracks.row_data(far)?))) {
            row.cover = Image::default();
            self.tracks.set_row_data(far, row);
        }
        if row.cover.size().width > 0 {
            return;
        }
        let Some(t) = self.view_track(i) else { return };
        let size = self.size_for(40.0);
        let Some(url) = t.cover_url(size) else { return };
        let model = self.tracks.clone();
        self.images.get_shown(&url, size, move |img| {
            with_ctx(|c| {
                if c.view_track(i).is_some_and(|x| x.id == t.id) {
                    if let Some(mut row) = model.row_data(i) {
                        row.cover = img.clone();
                        model.set_row_data(i, row);
                    }
                }
            })
        });
    }

    fn play_list(self: &Rc<Self>, i: usize) {
        let Some(data) = self.list() else { return };
        let Data::List(l) = &*data else { return };
        if l.tracks.is_empty() {
            return;
        }
        if self.ui().global::<App>().get_list_current() == i as i32 {
            self.player.send(Cmd::PlayPause);
            return;
        }
        let start = self.st.borrow().view.get(i).copied().unwrap_or(0);
        let wave = match (&l.playlist, &l.album, &l.artist) {
            (Some(p), _, _) => Source::Seed { station: p.seed(), header: "Моя волна по плейлисту".into(), title: p.title.clone() },
            (_, Some(a), _) => Source::Seed { station: format!("album:{}", a.id), header: "Моя волна по альбому".into(), title: a.title.clone() },
            (_, _, Some(a)) => Source::Seed { station: format!("artist:{}", a.id), header: "Моя волна по исполнителю".into(), title: a.name.clone() },
            _ => Source::Wave,
        };
        self.player.send(Cmd::PlayList {
            source: Source::List { kind: l.kind, id: self.shown_list_id(l), title: l.title.clone() },
            tracks: l.tracks.clone(),
            start,
            after: After::Wave(wave),
        });
        self.start();
    }

    fn open_wave_settings(self: &Rc<Self>) {
        let Some(net) = self.st.borrow().net.clone() else { return };
        let Some(ui) = self.ui.upgrade() else { return };
        let app = ui.global::<App>();
        if app.get_wave_settings_open() { return; }
        let (epoch, revision) = {
            let mut st = self.st.borrow_mut();
            st.wave_settings_epoch = st.wave_settings_epoch.wrapping_add(1);
            (st.wave_settings_epoch, st.wave_selection_revision)
        };
        wheel::cancel();
        app.set_tip(SharedString::new());
        let snapshot = app.get_motion().then(|| ui.window().take_snapshot().ok()).flatten();
        app.set_wave_settings_open(true);
        if let Some(snapshot) = snapshot {
            let weak = self.ui.clone();
            std::thread::spawn(move || {
                let Some(blurred) = appearance::wave_backdrop(snapshot) else { return };
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    with_ctx(|c| {
                        let app = ui.global::<App>();
                        if app.get_wave_settings_open() && c.st.borrow().wave_settings_epoch == epoch {
                            app.set_wave_settings_backdrop(Image::from_rgba8(blurred));
                        }
                    });
                });
            });
        }
        std::thread::spawn(move || {
            let groups = net.api.wave_setting_groups();
            let current = net.api.wave_settings();
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    if !c.ui().global::<App>().get_wave_settings_open() {
                        return;
                    }
                    let st = c.st.borrow();
                    if (st.wave_settings_epoch, st.wave_selection_revision) != (epoch, revision) {
                        return;
                    }
                    drop(st);
                    match groups {
                        Ok(groups) => c.set_wave_settings(groups, &current),
                        Err(e) => log(format!("rotor/wave/settings: {e}")),
                    }
                })
            });
        });
    }

    fn close_wave_settings(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_wave_settings_open() {
            wheel::cancel();
            app.set_wave_settings_open(false);
            app.set_wave_settings_backdrop(Image::default());
        }
    }

    fn set_wave_settings(self: &Rc<Self>, groups: Vec<crate::api::WaveSettingGroup>, current: &[String]) {
        let source = self.player.state().source;
        let tune: Vec<_> = groups
            .into_iter()
            .map(|g| {
                let chosen = selected_wave_option(&g, source.station(), current);
                (g, chosen)
            })
            .collect();
        self.st.borrow_mut().wave_tune = tune;
        self.show_wave_settings();
    }

    fn show_wave_settings(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let icons = ui.global::<MaterialIcons>();
        let groups: Vec<WaveSettingGroup> = self
            .st
            .borrow()
            .wave_tune
            .iter()
            .map(|(g, chosen)| WaveSettingGroup {
                name: g.name.as_str().into(),
                options: ModelRc::new(VecModel::from(
                    g.options
                        .iter()
                        .enumerate()
                        .map(|(i, o)| WaveOption { name: o.name.as_str().into(), image: wave_option_icon(&icons, g.kind, o), selected: i == *chosen })
                        .collect::<Vec<_>>(),
                )),
            })
            .collect();
        ui.global::<App>().set_wave_settings(ModelRc::new(VecModel::from(groups)));
    }

    fn start(self: &Rc<Self>) {
        self.st.borrow_mut().started = true;
        self.player.send(Cmd::Resume);
        self.st.borrow_mut().track_id = None;
        self.sync_player();
    }

    fn set_wheel(self: &Rc<Self>, items: Vec<crate::api::WheelItem>) {
        let model = Rc::new(VecModel::from(
            items
                .iter()
                .map(|w| WheelEntry {
                    name: w.name.clone().into(),
                    description: w.description.clone().into(),
                    cover: Image::default(),
                    round: w.round,
                    control_accent: w.control_accent,
                })
                .collect::<Vec<_>>(),
        ));
        self.ui().global::<App>().set_wheel(ModelRc::from(model.clone()));
        for (i, w) in items.iter().enumerate() {
            self.load_cover(&model, i, w.cover.as_deref(), 80.0, |r, img| r.cover = img);
        }
        self.st.borrow_mut().wheel = items;
    }

    fn sync_wheel(self: &Rc<Self>, source: &Source) {
        let seeds = match source {
            Source::Wave => std::iter::once(crate::api::WAVE.to_string()).chain(self.st.borrow().tune_seeds.iter().cloned()).collect(),
            Source::Seed { station, .. } => vec![station.clone()],
            Source::List { .. } => Vec::new(),
        };
        let Some(net) = self.st.borrow().net.clone() else { return };
        if self.st.borrow().wheel_seeds.as_ref() == Some(&seeds) {
            return;
        }
        self.st.borrow_mut().wheel_seeds = Some(seeds.clone());
        std::thread::spawn(move || {
            let wheel = net.api.wheel(&seeds);
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| match wheel {
                    Ok(w) if c.st.borrow().wheel_seeds.as_ref() == Some(&seeds) => c.set_wheel(w),
                    Ok(_) => {}
                    Err(e) => log(format!("wheel: {e}")),
                })
            });
        });
    }

    fn play_wheel(self: &Rc<Self>, i: usize) {
        let Some(w) = self.st.borrow().wheel.get(i).cloned() else { return };
        self.st.borrow_mut().tune_seeds.clear();
        let source = match w.station() {
            Some(station) => Source::Seed { station, header: "Моя волна".into(), title: w.name.clone() },
            None => Source::Wave,
        };
        self.player.send(Cmd::Wave(source));
        self.start();
    }

    fn open_pin(self: &Rc<Self>, i: usize) {
        let Some(pin) = self.st.borrow().pins.get(i).cloned() else { return };
        let (kind, arg) = pin.target.split_once(':').unwrap_or(("", ""));
        match kind {
            "album" | "playlist" => self.navigate(Page::List, Some(pin.target.clone()), true),
            "station" => {
                self.player.send(Cmd::Wave(Source::Seed { station: arg.to_string(), header: pin.subtitle.clone(), title: pin.title.clone() }));
                self.start();
                self.navigate(Page::Wave, None, true);
            }
            "artist" => self.navigate(Page::Artist, Some(pin.target.clone()), true),
            _ => {}
        }
    }
}

fn apply_ui_scale(ui: &AppWindow) {
    rescale(ui, false);
}

fn rescale(ui: &AppWindow, force: bool) {
    let w = ui.window();
    #[cfg(windows)]
    let phys = w.with_winit_window(|ww| {
        let size = ww.inner_size();
        slint::PhysicalSize::new(size.width, size.height)
    }).unwrap_or_else(|| w.size());
    if phys.width == 0 || phys.height == 0 {
        return;
    }
    let base = std::env::var("SLINT_SCALE_FACTOR").ok().and_then(|s| s.parse::<f32>().ok()).unwrap_or_else(|| sys::scale(ui.window()));
    let css_w = phys.width as f32 / base;
    let app = ui.global::<App>();
    let dragging = sys::in_size_move();
    let k = if dragging {
        app.get_ui_scale()
    } else if css_w >= 1920.0 {
        (12.0 + 0.003 * css_w) / 16.0
    } else {
        1.0
    };
    let target = base * k;
    app.set_ui_scale(k);
    app.set_dpr(target);
    if (!force || dragging) && (w.scale_factor() - target).abs() < 0.001 {
        return;
    }
    #[cfg(windows)]
    {
        w.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: target });
        w.dispatch_event(slint::platform::WindowEvent::Resized { size: phys.to_logical(target) });
    }
    if force {
        full_repaint(ui);
    }
}

fn full_repaint(ui: &AppWindow) {
    if sys::in_size_move() {
        return;
    }
    ui.global::<App>().set_repaint(true);
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_millis(50), move || {
        if let Some(ui) = weak.upgrade() {
            ui.global::<App>().set_repaint(false);
        }
    });
}

thread_local! {
    static LAST_CURSOR: std::cell::Cell<slint::LogicalPosition> = const { std::cell::Cell::new(slint::LogicalPosition::new(0.0, 0.0)) };
}

fn release_after_system_drag(ui: &AppWindow) {
    let weak = ui.as_weak();
    Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            let position = slint::LogicalPosition::new(-1.0, -1.0);
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased {
                position,
                button: slint::platform::PointerEventButton::Left,
            });
        }
    });
}

fn after_window_mode_change(ui: &AppWindow) {
    #[cfg(windows)]
    for ms in [0, 150] {
        let weak = ui.as_weak();
        Timer::single_shot(Duration::from_millis(ms), move || {
            let Some(ui) = weak.upgrade() else { return };
            sys::set_mini_mode(ui.window(), ui.global::<App>().get_mini());
            rescale(&ui, true);
            ui.global::<App>().set_maximized(sys::is_maximized(ui.window()));
            release_after_system_drag(&ui);
        });
    }
}

fn window_maximized(w: &slint::Window) -> bool {
    #[cfg(windows)]
    { sys::is_maximized(w) }
}

thread_local! {
    static MOVED: Timer = Timer::default();
    static RESIZED: Timer = Timer::default();
    static VOLUME_SAVE: Timer = Timer::default();
}

fn after_move() {
    if sys::in_size_move() || RESIZED.with(Timer::running) {
        return;
    }
    MOVED.with(|t| {
        t.start(TimerMode::SingleShot, Duration::from_millis(150), || with_ctx(|c| full_repaint(&c.ui())));
    });
}

fn after_dpi_change() {
    for ms in [0, 300] {
        Timer::single_shot(Duration::from_millis(ms), || with_ctx(|c| {
            let ui = c.ui();
            rescale(&ui, true);
            let app = ui.global::<App>();
            if app.get_has_track() && (app.get_fullscreen() || (app.get_page() == Page::Wave && !app.get_mini())) {
                c.load_cover_big();
            }
        }));
    }
}


const FAMILIAR_COVER: &str = "avatars.mds.yandex.net/get-music-misc/2419084/img.65faec7dd0866004f49a38bc/%%";

const SUPPORT_CHAT: &str =
    "https://yandex.ru/chat?context=%7B%22entrypoint%22%3A%22web_desktop%22%7D#/user/ee219503-b69b-9484-405b-6877a510e13c";

fn quit() {
    #[cfg(windows)]
    crate::tray::remove();
    let _ = slint::quit_event_loop();
}

#[derive(Default)]
struct Places {
    normal: Cell<Option<(Option<slint::PhysicalPosition>, slint::PhysicalSize, bool)>>,
    mini: Cell<Option<slint::PhysicalPosition>>,
    restored: Cell<Option<slint::PhysicalSize>>,
}

fn window_pos(w: &slint::Window) -> Option<slint::PhysicalPosition> {
    w.with_winit_window(|ww| ww.outer_position().ok()).flatten().map(|p| slint::PhysicalPosition::new(p.x, p.y))
}

fn save_places(ui: &AppWindow, places: &Places) {
    let w = ui.window();
    if !sys::created(w) || w.is_minimized() {
        return;
    }
    let mini = ui.global::<App>().get_mini();
    if mini {
        places.mini.set(window_pos(w).or(places.mini.get()));
    }
    let normal = if mini { places.normal.get() } else { Some((window_pos(w), w.size(), window_maximized(w))) };
    with_ctx(|c| {
        let mut st = c.st.borrow_mut();
        let cfg = &mut st.cfg;
        if let Some((pos, size, max)) = normal {
            if let Some(p) = pos {
                cfg.window_pos = Some([p.x, p.y]);
            }
            if let Some(s) = if max { places.restored.get() } else { Some(size) } {
                cfg.window_size = Some([s.width, s.height]);
            }
            cfg.window_maximized = max;
        }
        cfg.mini_pos = places.mini.get().map(|p| [p.x, p.y]);
        cfg.save();
    });
}

fn keep_on_screen(w: &slint::Window) {
    let fix = w
        .with_winit_window(|ww| {
            let p = ww.outer_position().ok()?;
            let seen = ww.available_monitors().any(|m| {
                let (mp, ms) = (m.position(), m.size());
                (mp.x..mp.x + ms.width as i32).contains(&(p.x + 100)) && (mp.y..mp.y + ms.height as i32).contains(&(p.y + 20))
            });
            if seen {
                return None;
            }
            let m = ww.primary_monitor().or_else(|| ww.available_monitors().next())?;
            let (mp, ms, s) = (m.position(), m.size(), ww.outer_size());
            let x = mp.x + (ms.width as i32 - s.width as i32).max(0) / 2;
            let y = mp.y + (ms.height as i32 - s.height as i32).max(0) / 2;
            Some(slint::PhysicalPosition::new(x, y))
        })
        .flatten();
    if let Some(p) = fix {
        w.set_position(p);
    }
}

fn reveal(ui: &AppWindow) {
    let first = !sys::created(ui.window());
    if let Err(e) = ui.show() {
        log(format!("окно не показалось: {e}"));
        return;
    }
    finish_reveal(ui.as_weak(), first, 0);
}

fn apply_mode(ui: &AppWindow, lite: bool) {
    ui.global::<App>().set_motion(!lite);
    skia_safe::graphics::set_font_cache_limit(if lite { 2 << 20 } else { 16 << 20 });
}

fn finish_reveal(weak: slint::Weak<AppWindow>, first: bool, tries: u32) {
    let Some(ui) = weak.upgrade() else { return };
    if !sys::created(ui.window()) {
        if tries < 100 {
            Timer::single_shot(Duration::from_millis(20), move || finish_reveal(weak, first, tries + 1));
        }
        return;
    }
    if first {
        apply_ui_scale(&ui);
        #[cfg(windows)]
        sys::prepare(ui.window());
        keep_on_screen(ui.window());
    }
    sys::raise(ui.window());
    Timer::single_shot(Duration::from_millis(150), || with_ctx(|c| full_repaint(&c.ui())));
}

fn notifier() -> Arc<dyn Fn() + Send + Sync> {
    let pending = Arc::new(AtomicBool::new(false));
    Arc::new(move || {
        if pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let pending = pending.clone();
        let _ = slint::invoke_from_event_loop(move || {
            pending.store(false, Ordering::Release);
            with_ctx(|c| {
                c.sync_player();
                c.refresh();
            });
        });
    })
}

fn load_assets() -> Option<Sprite> {
    let mut src = crate::assets::Source::open();
    if matches!(src, crate::assets::Source::Web(_)) {
        log("официальное приложение не найдено — дополнительные иконки из веб-версии");
    }
    Sprite::load(&mut src)
}

fn retry_assets(ui: &AppWindow) {
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_secs(20));
            let Some(sprite) = load_assets() else { continue };
            log("дополнительные иконки догрузились");
            let _ = weak.upgrade_in_event_loop(move |ui| set_icons(&ui, &sprite));
            return;
        }
    });
}

thread_local! {
    static UPDATE: RefCell<Option<crate::update::Release>> = const { RefCell::new(None) };
}

fn check_updates(weak: &slint::Weak<AppWindow>) {
    let res = crate::update::check();
    if let Err(e) = &res {
        log(format!("обновления: {e}"));
    }
    let _ = weak.upgrade_in_event_loop(move |ui| {
        let app = ui.global::<App>();
        let time = chrono::Local::now().format("%H:%M");
        app.set_update_failed(res.is_err());
        let status = match res {
            Ok(Some(r)) => {
                app.set_update_can_install(cfg!(windows) && r.exe.is_some());
                app.set_update_version(r.version.clone().into());
                let status = format!("Проверено в {time}: доступна версия {}", r.version);
                UPDATE.with(|u| *u.borrow_mut() = Some(r));
                status
            }
            Ok(None) => format!("Проверено в {time}: новых версий нет"),
            Err(e) => format!("Ошибка в {time}: {e}"),
        };
        app.set_update_status(status.into());
    });
}

fn check_updates_now(ui: &AppWindow) {
    if !crate::update::available() {
        with_ctx(|c| c.toast("Источник обновлений не настроен"));
        return;
    }
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::Relaxed) {
        return;
    }
    ui.global::<App>().set_update_status("Проверяем…".into());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        check_updates(&weak);
        BUSY.store(false, Ordering::Relaxed);
    });
}

fn start_updates(ui: &AppWindow) {
    if !crate::update::available() {
        return;
    }
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(10));
        loop {
            if !crate::update::ENABLED.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(60));
                continue;
            }
            check_updates(&weak);
            std::thread::sleep(crate::update::next_check());
        }
    });
    ui.global::<App>().on_update_changes(|| {
        if let Some(r) = UPDATE.with(|u| u.borrow().clone()) {
            sys::open_url(&crate::update::changes_url(&r.version));
        }
    });
    ui.global::<App>().on_update_install(|| {
        let Some(r) = UPDATE.with(|u| u.borrow().clone()) else { return };
        let notify_only = CTX.with(|c| {
            c.borrow().as_ref().is_some_and(|c| c.st.borrow().cfg.update_notify_only)
        });
        if notify_only || !cfg!(windows) || r.exe.is_none() {
            sys::open_url(&r.page);
            return;
        }
        with_ctx(|c| c.ui().global::<App>().set_update_busy(true));
        std::thread::spawn(move || {
            let res = crate::update::install(&r).and_then(|exe| crate::update::relaunch(&exe));
            let _ = slint::invoke_from_event_loop(move || match res {
                Ok(()) => quit(),
                Err(e) => {
                    log(format!("обновление: {e}"));
                    with_ctx(|c| {
                        c.ui().global::<App>().set_update_busy(false);
                        c.toast(format!("Не удалось обновить: {e}"));
                    });
                    sys::open_url(&r.page);
                }
            });
        });
    });
}

fn set_icons(ui: &AppWindow, sprite: &Sprite) {
    let icons = ui.global::<Icons>();
    let none = HashMap::new();
    let get = |id: &str| sprite.image(id, &none);
    let light_vars = HashMap::from([("--ym-logo-color-primary-back", "#000"), ("--ym-logo-text-color", "#000"), ("currentColor", "#fe0")]);
    let dark_vars = HashMap::from([("--ym-logo-color-primary-back", "transparent"), ("--ym-logo-text-color", "#ff0"), ("currentColor", "#ff0")]);
    icons.set_logo(sprite.image("musicLogoLeftRu", &light_vars));
    icons.set_logo_dark(sprite.image("musicLogoLeftRu", &dark_vars));
    icons.set_logo_mark(sprite.image("musicLogo", &light_vars));
    icons.set_logo_mark_dark(sprite.image("musicLogo", &dark_vars));
    icons.set_nav_search(get("navigationSearch_xs"));
    icons.set_nav_wave(get("navigationMyVibe_xs"));
    icons.set_nav_trends(get("navigationForYouAndTrends_xs"));
    icons.set_nav_trends_selected(get("navigationForYouAndTrends_selected_xs"));
    icons.set_nav_concerts(get("navigationConcerts_xs"));
    icons.set_nav_concerts_selected(get("navigationConcerts_selected_xs"));
    icons.set_nav_nonmusic(get("navigationNonMusic_xs"));
    icons.set_nav_nonmusic_selected(get("navigationNonMusic_selected_xs"));
    icons.set_nav_collection(get("navigationCollection_xs"));
    icons.set_nav_collection_selected(get("navigationCollection_selected_xs"));
    icons.set_play(get("play_xs"));
    icons.set_pause(get("pause_xs"));
    icons.set_next(get("next_xs"));
    icons.set_prev(get("previous_xs"));
    icons.set_like(get("like_xs"));
    icons.set_liked(get("liked_xs"));
    icons.set_dislike(get("dislike_xs"));
    icons.set_disliked(get("disliked_xs"));
    icons.set_shuffle(get("shuffle_xs"));
    icons.set_repeat(get("repeat_xs"));
    icons.set_repeat_one(get("repeat_one_xs"));
    icons.set_lyrics(get("syncLyrics_xs"));
    icons.set_queue(get("playQueue_xs"));
    icons.set_settings(get("settings_xs"));
    icons.set_volume(get("volume_xs"));
    icons.set_volume_off(get("volumeOff_xs"));
    icons.set_more(get("more_xs"));
    icons.set_search(get("search_xs"));
    icons.set_arrow_left(get("arrowLeft_xs"));
    icons.set_arrow_right(get("arrowRight_xs"));
    icons.set_pin(get("pin_xs"));
    icons.set_trailer(get("trailer_xs"));
    icons.set_explicit(get("explicit_xs"));
    icons.set_plus_badge(get("plus"));
    icons.set_add(get("add_xxs"));
    icons.set_note(get("note_xs"));
    icons.set_more_small(get("more_xxs"));
    icons.set_prev_small(get("previous_xxs"));
    icons.set_next_small(get("next_xxs"));
    icons.set_play_filled(get("play_filled_l"));
    icons.set_pause_filled(get("pause_filled_l"));
    icons.set_play_small(get("play_xxs"));
    icons.set_pause_small(get("pause_xxs"));
    icons.set_trailer_small(get("trailer_xxs"));
    icons.set_like_small(get("like_xxs"));
    icons.set_best(get("lightning_xxs"));
    icons.set_liked_small(get("liked_xxs"));
    icons.set_pin_small(get("pin_xxs"));
    icons.set_pin_filled_small(get("pin_filled_xxs"));
    icons.set_arrow_left_small(get("arrowLeft_xxs"));
    icons.set_arrow_right_small(get("arrowRight_xxs"));
    icons.set_exclamation(get("exclamation_xxxs"));
    icons.set_close_small(get("close_xxs"));
    icons.set_bucket_small(get("bucket_xxs"));
    icons.set_more_xs(get("more_xs"));
    icons.set_play_big(get("play"));
    icons.set_pause_big(get("pause"));
    icons.set_pause_filled_xs(get("pause_filled_xs"));
    icons.set_play_filled_xs(get("play_filled_xs"));
    icons.set_crown(get("crown_xxs"));
    icons.set_chart_up(get("chartUp_xxs"));
    icons.set_chart_down(get("chartDown_xxs"));
    icons.set_chart_new(get("chartNew_xxs"));
    icons.set_chart_same(get("chartSame_xxs"));
    icons.set_add_large(get("add_l"));
    icons.set_pencil(get("pencil_xxs"));
    icons.set_download_small(get("download_xxs"));
    icons.set_fullscreen(get("fullscreen_xs"));
    icons.set_arrow_down(get("arrowDown_xs"));
    icons.set_queue_m(get("playQueue_m"));
    icons.set_lyrics_m(get("syncLyrics_m"));
    icons.set_more_m(get("more_m"));
    icons.set_like_m(get("like_m"));
    icons.set_liked_m(get("liked_m"));
    icons.set_play_m(get("play_m"));
    icons.set_pause_m(get("pause_m"));
    icons.set_shuffle_small(get("shuffle_xxs"));
    icons.set_repeat_small(get("repeat_xxs"));
    icons.set_repeat_one_small(get("repeat_one_xxs"));
    icons.set_users(get("users_xxxs"));
    icons.set_m_like(get("like_xxs"));
    icons.set_m_liked(get("liked_xxs"));
    icons.set_m_trailer(get("trailer_xxs"));
    icons.set_m_vibe(get("vibe_xxs"));
    icons.set_m_download(get("download_xxs"));
    icons.set_m_play_next(get("playNext_xxs"));
    icons.set_m_play_last(get("playLast_xxs"));
    icons.set_m_dislike(get("dislike_xxs"));
    icons.set_m_disliked(get("disliked_xxs"));
    icons.set_m_add_playlist(get("addToPlaylist_xxs"));
    icons.set_m_lyrics(get("lyrics_xxs"));
    icons.set_m_queue(get("playQueue_xxs"));
    icons.set_m_share(get("share_xxs"));
    icons.set_m_pin(get("pin_xxs"));
    icons.set_m_unpin(get("unpin_xxs"));
    icons.set_m_link(get("link_xxs"));
    icons.set_m_code(get("code_xxs"));
    icons.set_m_album(get("album_xxs"));
    icons.set_m_artist(get("artist_xxs"));
    icons.set_m_info(get("info_xxs"));
    icons.set_m_complain(get("complain_xxs"));
    icons.set_link(get("link_rounded_xxs"));
    icons.set_check(get("check_xxs"));
    icons.set_history_m(get("history_m"));
    icons.set_ruble(get("ruble_xxxs"));
    icons.set_arrow_down_tiny(get("arrowDown_xxxs"));
    icons.set_play_xxs(get("play_xxs"));
    icons.set_play_filled_m(get("play_filled_m"));
    icons.set_like_variant(get("likeVariant_xxs"));
    icons.set_play_filled_xl(get("play_filled_xl"));
    icons.set_edit(get("edit_xxs"));
    icons.set_close_xs(get("close_xs"));
    icons.set_upload(get("upload_xxs"));
}

pub fn run(start_hidden: bool) -> Result<(), slint::PlatformError> {
    let first_run = !crate::config::dir().join("config.json").exists();
    let mut cfg = Config::load();
    if first_run {
        let preferred = sys::preferred_languages();
        cfg.lang = crate::i18n::system_lang(&preferred, crate::i18n::available()).into();
        log(format!("язык интерфейса по языкам системы {preferred:?}: {}", cfg.lang));
    }
    crate::api::set_lang(&cfg.lang);
    crate::i18n::set_lang(&cfg.lang);
    let dark = match cfg.theme.as_str() {
        "dark" => true,
        "light" => false,
        _ => !sys::system_light_theme(),
    };
    let assets = load_assets();
    if assets.is_none() {
        log("дополнительные иконки недоступны — нет ни оригинала, ни сети, пробуем ещё в фоне");
    }

    let ui = AppWindow::new()?;
    ui.global::<Theme>().set_dark(dark);
    let _ = appearance::apply_accent(&ui.global::<Theme>(), &cfg.accent_color);
    let lite = cfg.mode == "lite";
    apply_mode(&ui, lite);
    match &assets {
        Some(sprite) => set_icons(&ui, sprite),
        None => retry_assets(&ui),
    }
    crate::update::ENABLED.store(cfg.check_updates, Ordering::Relaxed);
    start_updates(&ui);

    crate::api::ALLOW_EXPLICIT.store(cfg.allow_explicit, Ordering::Relaxed);
    let player = Player::spawn(notifier());
    player.send(Cmd::Volume(cfg.volume));
    if cfg.log_volume {
        player.send(Cmd::Loudness(Loudness::Decibels));
    }
    player.send(Cmd::Crossfade(cfg.crossfade()));
    if let Some(t) = cfg.token.clone() {
        player.send(Cmd::Login(t));
    }

    let tracks = Rc::new(VecModel::<TrackItem>::default());
    let queue_model = Rc::new(VecModel::<TrackItem>::default());
    let app = ui.global::<App>();
    app.set_startup_loading(cfg.token.is_some());
    app.set_tracks(ModelRc::from(tracks.clone()));
    app.set_queue(ModelRc::from(queue_model.clone()));
    app.set_version(env!("CARGO_PKG_VERSION").into());
    app.set_app_name(env!("APP_NAME").into());
    app.set_repository(env!("CARGO_PKG_REPOSITORY").into());
    app.set_theme_mode(cfg.theme.clone().into());
    app.set_lang(cfg.lang.clone().into());
    ui.global::<T>().set_lang(cfg.lang.clone().into());
    ui.global::<T>().on_tr(|s: SharedString| SharedString::from(crate::i18n::tr(s.as_str())));
    app.set_nav_collapsed(cfg.navbar_collapsed);
    app.set_hide_nav_trends(cfg.hide_nav_trends);
    app.set_hide_nav_concerts(cfg.hide_nav_concerts);
    app.set_hide_nav_nonmusic(cfg.hide_nav_nonmusic);

    let discord = crate::discord::Discord::spawn(
        player.clone(),
        crate::discord::DiscordCfg { enabled: cfg.discord_enabled, app_id: cfg.discord_app_id.clone() },
    );
    app.set_discord_on(cfg.discord_enabled);
    app.set_autostart(sys::autostart_enabled());
    app.set_updates_available(crate::update::available());
    app.set_check_updates(cfg.check_updates && crate::update::available());
    app.set_update_install_supported(cfg!(windows));
    app.set_update_notify_only(cfg.update_notify_only);
    app.set_allow_explicit(cfg.allow_explicit);
    app.set_translations(crate::i18n::available());
    app.set_download_dir(music_dir(&cfg).display().to_string().into());
    app.set_download_flac(cfg.download_flac);
    keys::init(&app, &cfg.hotkeys);
    app.set_log_volume(cfg.log_volume);
    app.set_wave_motion(cfg.wave_motion);
    app.set_crossfade(cfg.crossfade_secs > 0);
    app.set_hidden_blocks(landing_ui::hidden_titles(&cfg).into());
    let places = Rc::new(Places::default());
    places.mini.set(cfg.mini_pos.map(|[x, y]| slint::PhysicalPosition::new(x, y)));
    if let Some([w, h]) = cfg.window_size {
        let size = slint::PhysicalSize::new(w, h);
        places.restored.set(Some(size));
        ui.window().set_size(size);
    }
    if let Some([x, y]) = cfg.window_pos {
        ui.window().set_position(slint::PhysicalPosition::new(x, y));
    }
    if cfg.window_maximized {
        ui.window().set_maximized(true);
        app.set_maximized(true);
    }
    let ctx = Rc::new(Ctx {
        ui: ui.as_weak(),
        lite: Cell::new(lite),
        player: player.clone(),
        discord,
        images: Images::new(lite),
        tracks,
        list_covers: Default::default(),
        lyric_tick: Timer::default(),
        st: RefCell::new(State {
            cfg,
            dark,
            uid: String::new(),
            started: false,
            wheel: Vec::new(),
            wheel_seeds: None,
            tune_seeds: Vec::new(),
            liked_albums: Default::default(),
            liked_playlists: Default::default(),
            liked_waves: Default::default(),
            experiments: Default::default(),
            wave_busy: Default::default(),
            pending_playlist_likes: HashMap::new(),
            playlist_card_menu: None,
            play_target_request: 0,
            grid_key: None,
            landing_key: None,
            grid_titles: HashMap::new(),
            grid: Vec::new(),
            grid_tab: 0,
            net: None,
            pins: Vec::new(),
            pins_checked: None,
            playlists: Vec::new(),
            albums: Vec::new(),
            coll_shown: None,
            pl_tab: 0,
            album_tab: 0,
            list_key: None,
            list_shown: None,
            view: Vec::new(),
            history: Vec::new(),
            forward: Vec::new(),
            track_id: None,
            track_cover: None,
            cover_view_request: 0,
            cover_hold: Timer::default(),
            cover_big_current: false,
            cutout_raw: None,
            cutout_gen: 0,
            cutout_from: None,
            cutout_busy: false,
            toast_timer: None,
            cards: HashMap::new(),
            search_shown: None,
            results_key: None,
            results_shown: None,
            results: Vec::new(),
            search_timer: None,
            chart: Vec::new(),
            artist_key: None,
            artist_shown: None,
            artist_tracks: Vec::new(),
            liked_artists: Default::default(),
            disliked_artists: None,
            menu_track: None,
            rename_key: None,
            menu_playlists: Vec::new(),
            lyrics_for: None,
            lyrics_track: None,
            lyrics: Vec::new(),
            lyrics_static: false,
            lyric_target: -1,
            lyrics_wheel_timer: None,
            lyrics_mouse_timer: None,
            queue_ids: Vec::new(),
            queue_model,
            blob_src: None,
            blob_requested: false,
            vibe_key: None,
            vibe: VibeAnim::default(),
            trailer: None,
            wave_tune: Vec::new(),
            wave_settings_epoch: 0,
            wave_selection_revision: 0,
            download: None,
        }),
    });
    CTX.with(|c| *c.borrow_mut() = Some(ctx.clone()));
    if ctx.st.borrow().cfg.token.is_none() {
        ctx.login_start();
    } else {
        ctx.refresh_token_if_needed();
    }

    let p = player.clone();
    app.on_play_pause(move || {
        let started = CTX.with(|c| c.borrow().as_ref().map(|c| c.st.borrow().started)).unwrap_or(true);
        if started {
            p.send(Cmd::PlayPause);
        } else {
            with_ctx(|c| c.start());
        }
    });
    let p = player.clone();
    app.on_next(move || p.send(Cmd::Next));
    let p = player.clone();
    app.on_prev(move || p.send(Cmd::Prev));
    app.on_seek(|seconds| with_ctx(|c| {
        if let Some(position) = c.player.seek(seconds) {
            c.ui().global::<App>().set_position(position);
        }
    }));
    let p = player.clone();
    app.on_track_liked(move |id, _revision| p.is_liked(id.as_str()));
    let p = player.clone();
    app.on_like(move || {
        if let Some(t) = p.state().track {
            with_ctx(|c| c.like(t));
        }
    });
    app.on_dislike(|| with_ctx(|c| c.dislike()));
    let p = player.clone();
    app.on_cycle_repeat(move || {
        let s = p.state();
        let next = match (s.repeat, s.source.station().is_some()) {
            (Repeat::Off, true) => Repeat::One,
            (_, true) => Repeat::Off,
            (Repeat::Off, false) => Repeat::All,
            (Repeat::All, false) => Repeat::One,
            (Repeat::One, false) => Repeat::Off,
        };
        p.send(Cmd::Repeat(next));
        with_ctx(|c| {
            let ui = c.ui();
            let icons = ui.global::<Icons>();
            match next {
                Repeat::All => c.toast_icon("Повтор списка воспроизведения включен", icons.get_repeat(), false),
                Repeat::One => c.toast_icon("Повтор трека включен", icons.get_repeat_one(), false),
                Repeat::Off => c.toast_icon("Повтор выключен", icons.get_repeat(), true),
            }
        });
    });
    let p = player.clone();
    app.on_toggle_shuffle(move || {
        let on = !p.state().shuffle;
        p.send(Cmd::Shuffle(on));
        with_ctx(|c| {
            let text = if on { "Случайный порядок" } else { "Воспроизведение подряд" };
            let icon = c.ui().global::<Icons>().get_shuffle();
            c.toast_icon(text, icon, !on);
        });
    });
    let p = player.clone();
    app.on_set_volume(move |v| {
        p.send(Cmd::Volume(v));
        with_ctx(|c| {
            c.ui().global::<App>().set_volume(v);
            c.st.borrow_mut().cfg.volume = v;
        });
        VOLUME_SAVE.with(|t| t.start(TimerMode::SingleShot, Duration::from_millis(500), || with_ctx(|c| c.st.borrow().cfg.save())));
    });
    app.on_format_time(|s| mmss(s).into());

    app.on_navigate(|page| with_ctx(|c| c.navigate(page, None, true)));
    app.on_open_pin(|i| with_ctx(|c| c.open_pin(i as usize)));
    app.on_open_pin_menu(|i, x, y| with_ctx(|c| {
        if let Some(pin) = c.st.borrow().pins.get(i as usize) {
            let item = c.menu_entry(&format!("unpin:{}", pin.target), "Открепить", c.ui().global::<Icons>().get_m_unpin(), false);
            c.show_menu(vec![item], x, y, true);
        }
    }));
    app.on_open_likes(|| with_ctx(|c| c.navigate(Page::List, Some("likes".into()), true)));
    app.on_open_playlist(|i| {
        with_ctx(|c| {
            let p = c.st.borrow().playlists.get(i as usize).cloned();
            if let Some(p) = p {
                c.navigate(Page::List, Some(format!("playlist:{}:{}", p.uid, p.kind)), true);
            }
        })
    });
    app.on_open_album(|i| {
        with_ctx(|c| {
            let a = c.st.borrow().albums.get(i as usize).cloned();
            if let Some(a) = a {
                c.navigate(Page::List, Some(format!("album:{}", a.id)), true);
            }
        })
    });
    app.on_open_top_artist(|i| {
        with_ctx(|c| {
            let Some(data) = c.collection() else { return };
            let Data::Collection(col) = &*data else { return };
            let Some(a) = col.top_artists.get(i as usize) else { return };
            c.navigate(Page::Artist, Some(format!("artist:{}", a.artist.id)), true);
        })
    });
    app.on_select_playlist_tab(|i| {
        with_ctx(|c| {
            c.st.borrow_mut().pl_tab = i.max(0) as usize;
            c.show_playlist_tab();
        })
    });
    app.on_select_album_tab(|i| {
        with_ctx(|c| {
            c.st.borrow_mut().album_tab = i.max(0) as usize;
            c.show_album_tab();
        })
    });
    app.on_create_playlist(|| {
        with_ctx(|c| {
            let Some(net) = c.st.borrow().net.clone() else { return };
            let title = crate::i18n::tr("Новый плейлист");
            std::thread::spawn(move || match net.api.create_playlist(&net.uid, &title) {
                Ok(pl) => {
                    net.refresh("playlists");
                    net.refresh("collection");
                    let key = format!("playlist:{}:{}", pl.uid, pl.kind);
                    let _ = slint::invoke_from_event_loop(move || {
                        with_ctx(|c| {
                            c.st.borrow_mut().rename_key = Some(key.clone());
                            c.navigate(Page::List, Some(key), true);
                        })
                    });
                }
                Err(e) => net.say(format!("{}: {e}", crate::i18n::tr("Не удалось создать плейлист"))),
            });
        })
    });
    app.on_play_likes_preview(|i| {
        with_ctx(|c| {
            let Some(data) = c.collection() else { return };
            let Data::Collection(col) = &*data else { return };
            let Some(t) = col.likes_preview.get(i as usize).cloned() else { return };
            let full = c.st.borrow().net.as_ref().and_then(|n| n.get("likes")).and_then(|r| r.ok());
            let tracks = match full.as_deref() {
                Some(Data::List(l)) => l.tracks.clone(),
                _ => col.likes_preview.clone(),
            };
            let start = tracks.iter().position(|x| x.id == t.id).unwrap_or(0);
            c.player.send(Cmd::PlayList {
                source: Source::List { kind: ListKind::Likes, id: "likes".into(), title: "Мне нравится".into() },
                tracks,
                start,
                after: After::Wave(Source::Wave),
            });
            c.start();
        })
    });
    app.on_like_preview(|i| {
        with_ctx(|c| {
            let Some(data) = c.collection() else { return };
            let Data::Collection(col) = &*data else { return };
            if let Some(t) = col.likes_preview.get(i as usize).cloned() {
                c.like(t);
            }
        })
    });
    app.on_play_wheel(|i| with_ctx(|c| c.play_wheel(i as usize)));
    app.on_go_back(|| with_ctx(|c| c.go_back()));
    app.on_go_forward(|| with_ctx(|c| c.go_forward()));
    app.on_play_header(|| with_ctx(|c| c.play_header()));
    app.on_play_list(|i| with_ctx(|c| c.play_list(i as usize)));
    app.on_like_track(|i| {
        with_ctx(|c| {
            let Some(t) = c.view_track(i as usize) else { return };
            c.like(t);
        })
    });
    app.on_request_cover(|i| with_ctx(|c| c.request_cover(i as usize)));
    app.on_filter_changed(|_| with_ctx(|c| c.apply_filter()));

    register_extra(&app);
    landing_ui::register(&app);
    playlist_cards::register(&app);
    history_ui::register(&app);
    scroll_memory::register(&app);
    track_about::register(&app);
    landing_ui::load_concert_assets(&app);

    let weak = ui.as_weak();
    app.on_drag_window(move || {
        if let Some(ui) = weak.upgrade() {
            #[cfg(windows)]
            sys::start_move(ui.window());
            release_after_system_drag(&ui);
        }
    });
    let weak = ui.as_weak();
    let pl = places.clone();
    app.on_toggle_mini(move || {
        use winit::dpi::LogicalSize;
        let Some(ui) = weak.upgrade() else { return };
        let app = ui.global::<App>();
        let w = ui.window();
        if !app.get_mini() {
            let was_max = window_maximized(w);
            pl.normal.set(Some((window_pos(w), w.size(), was_max)));
            app.set_mini(true);
            app.set_maximized(false);
            w.set_maximized(false);
            #[cfg(windows)]
            sys::set_mini_mode(w, true);
            w.with_winit_window(|ww| {
                if was_max {
                    ww.set_maximized(false);
                }
                ww.set_min_inner_size(Some(LogicalSize::new(320.0, 88.0)));
            });
            w.set_size(slint::LogicalSize::new(400.0, 88.0));
            let k = w.scale_factor();
            let (mw, mh, gap) = ((400.0 * k) as i32, (88.0 * k) as i32, (16.0 * k) as i32);
            let (l, t, r, b) = sys::work_area(w);
            let p = pl.mini.get().unwrap_or(slint::PhysicalPosition::new(r - mw - gap, b - mh - gap));
            w.set_position(slint::PhysicalPosition::new(p.x.min(r - mw).max(l), p.y.min(b - mh).max(t)));
        } else {
            pl.mini.set(window_pos(w).or(pl.mini.get()));
            app.set_mini(false);
            if window_maximized(w) {
                w.set_maximized(false);
            }
            #[cfg(windows)]
            sys::set_mini_mode(w, false);
            w.with_winit_window(|ww| ww.set_min_inner_size(Some(LogicalSize::new(960.0, 640.0))));
            match pl.normal.take() {
                Some((pos, size, max)) => {
                    w.set_size(if max { pl.restored.get().unwrap_or(size) } else { size });
                    if let Some(pos) = pos {
                        w.set_position(pos);
                    }
                    if max {
                        w.set_maximized(true);
                        app.set_maximized(true);
                    }
                }
                None => w.set_size(slint::LogicalSize::new(1280.0, 800.0)),
            }
        }
        after_window_mode_change(&ui);
    });
    let weak = ui.as_weak();
    app.on_resize_window(move |dir| {
        if let Some(ui) = weak.upgrade() {
            #[cfg(windows)]
            sys::start_resize(ui.window(), dir);
            release_after_system_drag(&ui);
        }
    });
    let weak = ui.as_weak();
    app.on_toggle_maximize(move || {
        if let Some(ui) = weak.upgrade() {
            #[cfg(windows)]
            let m = !sys::is_maximized(ui.window());
            ui.window().set_maximized(m);
            ui.global::<App>().set_maximized(m);
        }
    });
    let weak = ui.as_weak();
    app.on_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            sys::minimize(ui.window());
        }
    });
    #[cfg(windows)]
    {
        let weak = ui.as_weak();
        let p = player.clone();
        app.on_close(move || {
            if p.state().playing {
                if let Some(ui) = weak.upgrade() {
                    if sys::created(ui.window()) {
                        sys::hide(ui.window());
                        sys::trim_memory();
                        return;
                    }
                }
            }
            quit();
        });
        install_tray(&ui, &player);
        install_smtc(&ui, &player);
    }
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(ui) = weak.upgrade() {
            ui.global::<App>().invoke_close();
        }
        slint::CloseRequestResponse::KeepWindowShown
    });

    let resize_places = places.clone();
    ui.window().on_winit_window_event(move |_w, ev| {
        use slint::winit_030::EventResult;
        use winit::event::{ElementState, MouseButton, WindowEvent};
        match ev {
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(_w.scale_factor() as f64);
                let p = slint::LogicalPosition::new(p.x, p.y);
                keys::set_cursor(p);
                LAST_CURSOR.set(p);
                EventResult::Propagate
            }
            WindowEvent::ModifiersChanged(m) => {
                keys::set_modifiers(m.state());
                EventResult::Propagate
            }
            WindowEvent::RedrawRequested => {
                wheel::redraw();
                EventResult::Propagate
            }
            WindowEvent::Occluded(true) | WindowEvent::Focused(false) => {
                wheel::cancel();
                EventResult::Propagate
            }
            WindowEvent::MouseWheel { delta: winit::event::MouseScrollDelta::LineDelta(lx, ly), .. } => {
                if wheel::notch(*lx, *ly) {
                    return EventResult::PreventDefault;
                }
                wheel::cancel();
                let Some(k) = sys::wheel_px(*lx != 0.0) else {
                    return EventResult::Propagate;
                };
                _w.dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                    position: LAST_CURSOR.get(),
                    delta_x: lx * k,
                    delta_y: ly * k,
                });
                EventResult::PreventDefault
            }
            WindowEvent::MouseWheel { delta: winit::event::MouseScrollDelta::PixelDelta(_), .. } => {
                wheel::cancel();
                EventResult::Propagate
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                if let winit::keyboard::PhysicalKey::Code(code) = event.physical_key {
                    if keys::on_key(code, event.state == ElementState::Pressed, event.repeat) {
                        return EventResult::PreventDefault;
                    }
                }
                EventResult::Propagate
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => {
                wheel::cancel();
                keys::on_mouse_down();
                EventResult::Propagate
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Back, .. } => {
                with_ctx(|c| c.go_back());
                EventResult::PreventDefault
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Forward, .. } => {
                with_ctx(|c| c.go_forward());
                EventResult::PreventDefault
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                after_dpi_change();
                EventResult::Propagate
            }
            WindowEvent::Resized(size) => {
                let dragging = sys::in_size_move();
                if dragging && size.width != 0 && size.height != 0 {
                    with_ctx(|c| c.suspend_vibe_for_resize());
                    _w.request_redraw();
                    if RESIZED.with(Timer::running) {
                        return EventResult::Propagate;
                    }
                }
                MOVED.with(Timer::stop);
                let places = resize_places.clone();
                RESIZED.with(|timer| timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
                    if sys::in_size_move() {
                        return;
                    }
                    RESIZED.with(Timer::stop);
                    with_ctx(|c| {
                        let ui = c.ui();
                        apply_ui_scale(&ui);
                        let window = ui.window();
                        let size = window.size();
                        if size.width == 0 || size.height == 0 {
                            return;
                        }
                        c.images.set_screen(size.width, size.height);
                        let maximized = window_maximized(window);
                        let app = ui.global::<App>();
                        app.set_maximized(maximized);
                        if !maximized && !window.is_minimized() && !app.get_mini() {
                            places.restored.set(Some(size));
                        }
                    });
                }));
                EventResult::Propagate
            }
            WindowEvent::Moved(_) => {
                after_move();
                EventResult::Propagate
            }
            WindowEvent::Occluded(false) | WindowEvent::Focused(true) => {
                Timer::single_shot(Duration::from_millis(150), || with_ctx(|c| full_repaint(&c.ui())));
                EventResult::Propagate
            }
            _ => EventResult::Propagate,
        }
    });

    let tick = Timer::default();
    tick.start(TimerMode::Repeated, Duration::from_millis(250), || with_ctx(|c| c.sync_player()));

    #[cfg(windows)]
    let theme_tick = Timer::default();
    #[cfg(windows)]
    theme_tick.start(TimerMode::Repeated, Duration::from_secs(2), || {
        with_ctx(|c| {
            if c.st.borrow().cfg.theme != "system" {
                return;
            }
            let dark = !sys::system_light_theme();
            if c.st.borrow().dark == dark {
                return;
            }
            c.st.borrow_mut().dark = dark;
            let ui = c.ui();
            let theme = ui.global::<Theme>();
            theme.set_dark(dark);
            appearance::sync_tray(&theme);
        })
    });

    if !start_hidden {
        reveal(&ui);
    }
    slint::run_event_loop_until_quit()?;
    player.leave();
    save_places(&ui, &places);
    sys::cleanup();
    std::process::exit(0)
}


#[cfg(windows)]
fn install_smtc(ui: &AppWindow, player: &Player) {
    let weak = ui.as_weak();
    let p = player.clone();
    crate::smtc::spawn(player.clone(), move |e| {
        let p = p.clone();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            use crate::smtc::Event;
            let app = ui.global::<App>();
            let s = p.state();
            match e {
                Event::Play if !s.playing => app.invoke_play_pause(),
                Event::Pause if s.playing => app.invoke_play_pause(),
                Event::Play | Event::Pause => {}
                Event::Next => p.send(Cmd::Next),
                Event::Prev => p.send(Cmd::Prev),
                Event::Seek(sec) => p.send(Cmd::Seek(sec)),
            }
        });
    });
}

#[cfg(windows)]
fn install_tray(ui: &AppWindow, player: &Player) {
    let weak = ui.as_weak();
    let p = player.clone();
    crate::tray::install(
        move |e| {
            use crate::tray::Event;
            let Some(ui) = weak.upgrade() else { return };
            match e {
                Event::Toggle => {
                    if !sys::is_shown(ui.window()) {
                        reveal(&ui);
                    } else if sys::is_minimized(ui.window()) {
                        sys::raise(ui.window());
                    } else {
                        ui.window().set_minimized(true);
                    }
                }
                Event::Show => reveal(&ui),
                Event::PlayPause => ui.global::<App>().invoke_play_pause(),
                Event::Prev => p.send(Cmd::Prev),
                Event::Next => p.send(Cmd::Next),
                Event::Updates => check_updates_now(&ui),
                Event::Terms => sys::open_url("https://yandex.ru/legal/music_mobile_agreement/"),
                Event::Recommendations => sys::open_url("https://music.yandex.ru/legal/recommendations/ru/#music"),
                Event::Support => sys::open_url(SUPPORT_CHAT),
                Event::Quit => quit(),
            }
        },
        {
            let weak = ui.as_weak();
            let p = player.clone();
            move || {
                let minimized = weak.upgrade().is_none_or(|ui| !sys::is_shown(ui.window()) || sys::is_minimized(ui.window()));
                let s = p.state();
                crate::tray::MenuState {
                    minimized,
                    playing: s.playing,
                    can_prev: s.track.is_some(),
                    can_next: s.track.is_some(),
                }
            }
        },
    );
    appearance::sync_tray(&ui.global::<Theme>());
}


fn hsl(c: [u8; 3]) -> (f32, f32, f32) {
    let (r, g, b) = (c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l * 100.0);
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } * 60.0;
    (h.round(), (s * 100.0).round(), (l * 100.0).round())
}

fn from_hsl(h: f32, s: f32, l: f32) -> Color {
    let (s, l) = (s / 100.0, l / 100.0);
    let k = |n: f32| (n + h / 30.0) % 12.0;
    let a = s * l.min(1.0 - l);
    let f = |n: f32| l - a * (-1.0f32).max((k(n) - 3.0).min(9.0 - k(n)).min(1.0));
    Color::from_rgb_u8((f(0.0) * 255.0).round() as u8, (f(8.0) * 255.0).round() as u8, (f(4.0) * 255.0).round() as u8)
}

fn player_tint(c: [u8; 3]) -> Color {
    let (h, s, _) = hsl(c);
    from_hsl(h, s, 20.0)
}

fn vibe_bucket(c: Option<[u8; 3]>) -> &'static (&'static str, u16, u16, [u8; 3], [[u8; 3]; 16]) {
    use crate::palette::{BUCKETS, LIGHTNESS};
    let by_name = |n: &str| BUCKETS.iter().find(|b| b.0 == n);
    let fallback = by_name("slate").expect("slate");
    let Some(c) = c else { return fallback };
    let (h, s, l) = hsl(c);
    let found = if s > 0.0 {
        let h = h as u16;
        BUCKETS.iter().find(|b| if b.1 > b.2 { h >= b.1 || h <= b.2 } else { h >= b.1 && h <= b.2 })
    } else {
        let l = l as u8;
        let last = LIGHTNESS.len() - 1;
        LIGHTNESS
            .iter()
            .enumerate()
            .find(|(i, b)| if *i == last { l >= b.1 && l <= b.2 } else { l >= b.1 && l < b.2 })
            .and_then(|(_, b)| by_name(b.0))
    };
    found.unwrap_or(fallback)
}

fn fade_cutout(mut buf: SharedPixelBuffer<Rgba8Pixel>, from: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let from = from.clamp(0.0, 0.999);
    let (w, h) = (buf.width() as usize, buf.height() as usize);
    let pixels = buf.make_mut_slice();
    for y in ((h as f32 * from) as usize).min(h)..h {
        let v = (y as f32 + 0.5) / h as f32;
        let k = ((1.0 - v) / (1.0 - from)).clamp(0.0, 1.0);
        for p in &mut pixels[y * w..(y + 1) * w] {
            p.a = (p.a as f32 * k).round() as u8;
        }
    }
    buf
}

fn recolor(src: &SharedPixelBuffer<Rgba8Pixel>, c: [u8; 3]) -> Image {
    let lum = |r: f32, g: f32, b: f32| 0.3 * r + 0.59 * g + 0.11 * b;
    let (cr, cg, cb) = (c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
    let cl = lum(cr, cg, cb);
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(src.width(), src.height());
    for (o, p) in out.make_mut_slice().iter_mut().zip(src.as_slice()) {
        let l = lum(p.r as f32 / 255.0, p.g as f32 / 255.0, p.b as f32 / 255.0);
        let d = l - cl;
        let (mut r, mut g, mut b) = (cr + d, cg + d, cb + d);
        let ll = lum(r, g, b);
        let n = r.min(g).min(b);
        let x = r.max(g).max(b);
        if n < 0.0 {
            r = ll + (r - ll) * ll / (ll - n);
            g = ll + (g - ll) * ll / (ll - n);
            b = ll + (b - ll) * ll / (ll - n);
        }
        if x > 1.0 {
            r = ll + (r - ll) * (1.0 - ll) / (x - ll);
            g = ll + (g - ll) * (1.0 - ll) / (x - ll);
            b = ll + (b - ll) * (1.0 - ll) / (x - ll);
        }
        *o = Rgba8Pixel { r: (r * 255.0) as u8, g: (g * 255.0) as u8, b: (b * 255.0) as u8, a: p.a };
    }
    Image::from_rgba8(out)
}

const BLOB_URL: &str = "https://avatars.mds.yandex.net/get-music-misc/2419084/img.69c4e2a11982013a65e2121b/400x400";

fn card_from_artist(a: &crate::api::Artist) -> Card {
    Card {
        title: a.name.clone(),
        subtitle: String::new(),
        year: String::new(),
        likes: None,
        covers: a.cover.iter().cloned().collect(),
        round: true,
        explicit: false,
        target: format!("artist:{}", a.id),
        kind: String::new(),
    }
}

fn card_from_album(a: &Album) -> Card {
    Card {
        title: a.title.clone(),
        subtitle: a.artists.clone(),
        year: a.year.map(|y| y.to_string()).unwrap_or_default(),
        likes: None,
        covers: a.cover.iter().cloned().collect(),
        round: false,
        explicit: false,
        target: format!("album:{}", a.id),
        kind: a.kind.clone(),
    }
}

fn card_from_playlist(p: &Playlist) -> Card {
    Card {
        title: p.title.clone(),
        subtitle: p.owner.clone(),
        year: String::new(),
        likes: None,
        covers: p.covers.clone(),
        round: false,
        explicit: false,
        target: format!("playlist:{}:{}", p.uid, p.kind),
        kind: String::new(),
    }
}

fn menu_artists(t: &Track) -> Vec<&Named> {
    fn push<'a>(list: &'a [Named], out: &mut Vec<&'a Named>) {
        for a in list {
            out.push(a);
            push(&a.decomposed, out);
        }
    }
    let mut out = Vec::new();
    push(&t.artist_list, &mut out);
    out
}

fn track_link(t: &Track) -> String {
    match &t.album_id {
        Some(a) => format!("https://music.yandex.ru/album/{a}/track/{}", t.id),
        None => format!("https://music.yandex.ru/track/{}", t.id),
    }
}

fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn embed_link(url: &str, title: &str) -> String {
    format!("<a href=\"{}\">{}</a>", escape_html(url), escape_html(title))
}

fn owner_link(link: &str, name: &str, login: &str) -> String {
    if name.is_empty() || login.is_empty() {
        return String::new();
    }
    let owner = embed_link(&format!("https://music.yandex.ru/users/{login}"), name);
    format!("{link} — {owner}")
}

fn queue_toast(what: &str, title: &str, next: bool) -> String {
    let made = if what == "Глава" { "добавлена" } else { "добавлен" };
    let place = if next { "в начало" } else { "в конец" };
    format!("{what} {title} {made} {place} очереди")
}

fn iframe_code(path: &str, w: u32, h: u32, link: &str) -> String {
    let path = escape_html(path);
    format!(
        "<iframe frameborder=\"0\" allow=\"clipboard-write\" style=\"border:none;width:{w}px;height:{h}px;\" width=\"{w}\" height=\"{h}\" src=\"https://music.yandex.ru/iframe/{path}\">Слушайте {link} на Яндекс Музыке</iframe>"
    )
}


fn file_name(s: &str) -> String {
    file_name_max(s, 100)
}

impl Ctx {

    fn login_start(self: &Rc<Self>) {
        static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_startup_loading(false);
        app.set_logged_out(true);
        app.set_login_code(SharedString::new());
        app.set_login_error(SharedString::new());
        let account_login = login::account_client().is_some();
        app.set_login_account_mode(account_login);
        if account_login {
            return;
        }
        if app.get_login_qr().size().width == 0 {
            app.set_login_qr(device_verification_qr());
        }
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            let alive = || GEN.load(Ordering::SeqCst) == gen;
            let set = move |code: String, err: String| {
                let w = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if GEN.load(Ordering::SeqCst) != gen {
                        return;
                    }
                    if let Some(ui) = w.upgrade() {
                        let app = ui.global::<App>();
                        app.set_login_code(code.into());
                        app.set_login_error(err.into());
                    }
                });
            };
            let dc = match crate::auth::device_code() {
                Ok(dc) => dc,
                Err(e) => return set(String::new(), format!("Не удалось получить код: {e}")),
            };
            set(dc.user_code.clone(), String::new());
            let deadline = Instant::now() + Duration::from_secs(dc.expires_in);
            while alive() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_secs(dc.interval).min(deadline.saturating_duration_since(Instant::now())));
                if !alive() || Instant::now() >= deadline {
                    break;
                }
                match crate::auth::poll(&dc.device_code) {
                    crate::auth::Poll::Pending => continue,
                    crate::auth::Poll::Failed(e) => return set(String::new(), format!("Вход не удался: {e}")),
                    crate::auth::Poll::Done(t) => {
                        let _ = slint::invoke_from_event_loop(move || {
                            if GEN.load(Ordering::SeqCst) == gen {
                                with_ctx(|c| c.login_done(t, None));
                            }
                        });
                        return;
                    }
                }
            }
            if alive() {
                set(String::new(), "Код устарел".into());
            }
        });
    }

    fn login_account(self: &Rc<Self>) {
        let Some(client) = login::account_client() else { return };
        let ui = self.ui();
        let app = ui.global::<App>();
        if !app.get_logged_out() || app.get_login_account_pending() { return; }
        app.set_login_account_pending(true);
        app.set_login_error(SharedString::new());
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            let result = login::authorize_account(&client);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let app = ui.global::<App>();
                app.set_login_account_pending(false);
                match result {
                    Ok(t) => with_ctx(|c| c.login_done(t, Some(client))),
                    Err(e) => app.set_login_error(e.into()),
                }
            });
        });
    }

    fn login_done(self: &Rc<Self>, t: crate::auth::Token, account_client: Option<String>) {
        {
            let mut st = self.st.borrow_mut();
            st.cfg.token = Some(t.access.clone());
            st.cfg.forget_refresh();
            st.cfg.refresh_token = t.refresh;
            st.cfg.account_oauth_client = account_client;
            st.cfg.token_expires = t.expires_in.map(|s| crate::config::now_secs() + s);
            st.cfg.save();
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_logged_out(false);
        app.set_startup_loading(true);
        app.set_login_code(SharedString::new());
        self.player.send(Cmd::Login(t.access));
    }

    fn refresh_token_if_needed(self: &Rc<Self>) {
        let (refresh, expires, account_client) = {
            let st = self.st.borrow();
            (st.cfg.refresh_token.clone(), st.cfg.token_expires, st.cfg.account_oauth_client.clone())
        };
        let (Some(refresh), Some(expires)) = (refresh, expires) else { return };
        if expires > crate::config::now_secs() + 30 * 86400 {
            return;
        }
        std::thread::spawn(move || match crate::auth::refresh(&refresh, account_client.as_deref()) {
            Ok(t) => {
                let _ = slint::invoke_from_event_loop(move || {
                    with_ctx(|c| {
                        let mut st = c.st.borrow_mut();
                        if st.cfg.refresh_token.as_deref() != Some(refresh.as_str()) {
                            return;
                        }
                        st.cfg.token = Some(t.access);
                        if t.refresh.is_some() {
                            st.cfg.refresh_token = t.refresh;
                        }
                        st.cfg.token_expires = t.expires_in.map(|s| crate::config::now_secs() + s);
                        st.cfg.save();
                    })
                });
            }
            Err(e) => log(format!("продление токена: {e}")),
        });
    }

    fn logout(self: &Rc<Self>) {
        self.images.cancel_warm();
        self.player.send(Cmd::Logout);
        {
            let mut st = self.st.borrow_mut();
            if let Some(token) = st.cfg.token.clone().filter(|_| st.cfg.account_oauth_client.is_none()) {
                std::thread::spawn(move || match crate::auth::revoke(&token) {
                    Ok(()) => log("выход: токен отозван"),
                    Err(e) => log(format!("выход: токен не отозван: {e}")),
                });
            }
            st.cfg.forget_token();
            st.cfg.forget_refresh();
            st.cfg.token_expires = None;
            st.cfg.save();
            st.net = None;
            st.wave_tune.clear();
            st.tune_seeds.clear();
            st.started = false;
            st.uid.clear();
            st.pins.clear();
            st.liked_playlists.clear();
            st.pending_playlist_likes.clear();
            st.playlist_card_menu = None;
            st.play_target_request = st.play_target_request.wrapping_add(1);
            st.history.clear();
            st.forward.clear();
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_login(SharedString::new());
        app.set_avatar(Image::default());
        app.set_startup_loading(false);
        app.set_wave_settings(ModelRc::default());
        self.close_wave_settings();
        app.set_pins(ModelRc::default());
        app.set_fullscreen(false);
        self.navigate(Page::Wave, None, false);
        self.login_start();
    }

    fn menu_entry(&self, id: &str, text: &str, icon: Image, submenu: bool) -> MenuEntry {
        MenuEntry { id: id.into(), text: crate::i18n::tr(text).into(), icon, submenu, checked: false }
    }


    fn card_model(self: &Rc<Self>, block: &str, cards: &[Card], css: f32) -> ModelRc<CardItem> {
        let rows = cards
            .iter()
            .map(|c| {
                let item = CardItem {
                    title: c.title.clone().into(),
                    playlist_target: playlist_cards::card_target(&c.target, &c.kind),
                    subtitle: c.subtitle.clone().into(),
                    round: c.round,
                    year: c.year.clone().into(),
                    likes: c.likes.map(group_digits).unwrap_or_default().into(),
                    explicit: c.explicit,
                    ..Default::default()
                };
                let uri = |i: usize| c.covers.get(i).map(|s| s.as_str());
                let pics = [
                    self.cover(uri(0), css, |r: &mut CardItem, img| r.cover = img),
                    self.cover(uri(1), css * 0.6, |r: &mut CardItem, img| r.cover2 = img),
                    self.cover(uri(2), css * 0.6, |r: &mut CardItem, img| r.cover3 = img),
                ];
                (item, pics.into_iter().flatten().collect())
            })
            .collect();
        self.st.borrow_mut().cards.insert(block.to_string(), cards.to_vec());
        ModelRc::from(CoverModel::new(&self.images, rows))
    }

    fn track_model(self: &Rc<Self>, tracks: &[Track]) -> ModelRc<TrackItem> {
        let model = Rc::new(VecModel::from(tracks.iter().map(|t| self.track_item(t)).collect::<Vec<_>>()));
        for (i, t) in tracks.iter().enumerate() {
            self.load_cover(&model, i, t.cover.as_deref(), 40.0, |r, img| r.cover = img);
        }
        ModelRc::from(model)
    }

    fn open_target(self: &Rc<Self>, target: &str, title: &str) {
        let (kind, arg) = target.split_once(':').unwrap_or((target, ""));
        match kind {
            "album" | "playlist" | "new-episodes" => self.navigate(Page::List, Some(target.to_string()), true),
            "shelf" | "nm-category" => {
                self.st.borrow_mut().grid_titles.entry(target.to_string()).or_insert_with(|| title.to_string());
                self.navigate(Page::Grid, Some(target.to_string()), true);
            }
            "artist" => self.navigate(Page::Artist, Some(target.to_string()), true),
            "tag" => {
                self.st.borrow_mut().grid_titles.insert(target.to_string(), title.to_string());
                self.navigate(Page::Grid, Some(target.to_string()), true);
            }
            "landing" => self.navigate(Page::Landing, Some(arg.to_string()), true),
            _ => {}
        }
    }

    fn open_card(self: &Rc<Self>, block: &str, i: usize) {
        match block {
            "chart" => return self.navigate(Page::Chart, None, true),
            "dislikes" => return self.navigate(Page::List, Some("dislikes".into()), true),
            "artist-tracks" => {
                if let Some((id, _)) = self.current_artist() {
                    self.navigate(Page::List, Some(format!("artist-tracks:{id}")), true);
                }
                return;
            }
            "artist-more" => {
                let (x, y) = (self.ui().window().size().width as f32 / self.ui().window().scale_factor() / 2.0, 300.0);
                return self.open_artist_menu(x, y);
            }
            _ => {}
        }
        let card = self.st.borrow().cards.get(block).and_then(|c| c.get(i).cloned());
        if let Some(c) = card {
            self.open_target(&c.target, &c.title);
        }
    }


    fn refresh_search(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let Some(net) = self.st.borrow().net.clone() else { return };
        match net.get("search-landing") {
            None => app.set_search_loading(true),
            Some(Err(e)) => {
                app.set_search_loading(false);
                self.toast(format!("Не удалось загрузить поиск: {e}"));
            }
            Some(Ok(data)) => {
                app.set_search_loading(false);
                if self.st.borrow().search_shown.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data)) {
                    return;
                }
                self.st.borrow_mut().search_shown = Some(data.clone());
                let Data::SearchLanding(l) = &*data else { return };
                app.set_search_suggest(ModelRc::from(Rc::new(VecModel::from(l.suggestions.iter().map(|s| SharedString::from(s.as_str())).collect::<Vec<_>>()))));
                app.set_search_mixes(self.card_model("search-mixes", &l.mixes, 112.0));
                app.set_search_missed(self.card_model("search-missed", &l.missed, 186.0));
                app.set_search_newpl(self.card_model("search-newpl", &l.new_playlists, 186.0));
                app.set_search_history(self.card_model("search-history", &l.history, 186.0));
                let tracks: Vec<Track> = l.chart.iter().map(|c| c.track.clone()).collect();
                let rows = Rc::new(VecModel::from(
                    l.chart
                        .iter()
                        .map(|c| ChartRow {
                            item: self.track_item(&c.track),
                            pos: c.position.to_string().into(),
                            trend: match c.progress.as_str() {
                                "up" => 2,
                                "down" => 3,
                                "new" => 4,
                                _ => 1,
                            },
                        })
                        .collect::<Vec<_>>(),
                ));
                for (i, t) in tracks.iter().enumerate() {
                    let Some(uri) = t.cover.as_deref() else { continue };
                    self.load_cover(&rows, i, Some(uri), 40.0, |row, img| {
                        row.item.cover = img;
                    });
                }
                app.set_search_chart(ModelRc::from(rows));
                self.st.borrow_mut().chart = tracks;
            }
        }
    }

    fn search_now(self: &Rc<Self>, text: String) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let text = text.trim().to_string();
        app.set_searching(!text.is_empty());
        if text.is_empty() {
            app.set_search_tracks_only(false);
        }
        let kind = if app.get_search_tracks_only() { SEARCH_TRACK_KIND } else { "all" };
        let key = (!text.is_empty()).then(|| format!("search:{kind}:{text}"));
        {
            let mut st = self.st.borrow_mut();
            if st.results_key == key {
                return;
            }
            st.results_key = key;
            st.results_shown = None;
            st.results.clear();
            for block in ["sr-artists", "sr-albums", "sr-playlists"] {
                st.cards.remove(block);
            }
        }
        app.set_sr_tracks(ModelRc::default());
        for set_cards in [App::set_sr_artists, App::set_sr_albums, App::set_sr_playlists] {
            set_cards(&app, ModelRc::default());
        }
        app.set_results_loading(false);
        app.set_results_error(false);
        if !text.is_empty() {
            self.refresh_results();
        }
    }

    fn refresh_results(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let (net, key) = {
            let st = self.st.borrow();
            (st.net.clone(), st.results_key.clone())
        };
        let (Some(net), Some(key)) = (net, key) else { return };
        match net.get(&key) {
            None => {
                app.set_results_error(false);
                app.set_results_loading(true);
            }
            Some(Err(e)) => {
                if !app.get_results_error() {
                    log(format!("поиск: {e}"));
                }
                app.set_results_loading(false);
                app.set_results_error(true);
            }
            Some(Ok(data)) => {
                app.set_results_error(false);
                app.set_results_loading(false);
                if self.st.borrow().results_shown.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data)) {
                    return;
                }
                self.st.borrow_mut().results_shown = Some(data.clone());
                let Data::Search(s) = &*data else { return };
                app.set_sr_tracks(self.track_model(&s.tracks));
                let artists: Vec<Card> = s.artists.iter().map(card_from_artist).collect();
                let albums: Vec<Card> = s.albums.iter().map(card_from_album).collect();
                let pls: Vec<Card> = s.playlists.iter().map(card_from_playlist).collect();
                app.set_sr_artists(self.card_model("sr-artists", &artists, 186.0));
                app.set_sr_albums(self.card_model("sr-albums", &albums, 186.0));
                app.set_sr_playlists(self.card_model("sr-playlists", &pls, 186.0));
                self.st.borrow_mut().results = s.tracks.clone();
            }
        }
    }


    fn refresh_artist(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let (net, key) = {
            let st = self.st.borrow();
            (st.net.clone(), st.artist_key.clone())
        };
        let (Some(net), Some(key)) = (net, key) else { return };
        match net.get(&key) {
            None => app.set_ar_loading(true),
            Some(Err(e)) => {
                app.set_ar_loading(false);
                self.toast(format!("Не удалось загрузить исполнителя: {e}"));
            }
            Some(Ok(data)) => {
                app.set_ar_loading(false);
                if self.st.borrow().artist_shown.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data)) {
                    return;
                }
                self.st.borrow_mut().artist_shown = Some(data.clone());
                let Data::Artist(a) = &*data else { return };
                app.set_ar_name(a.name.clone().into());
                app.set_ar_listeners(a.listeners.map(crate::net::listeners_word).unwrap_or_default().into());
                app.set_ar_tint(a.color.map(|c| Color::from_argb_u8(178, c[0], c[1], c[2])).unwrap_or(Color::from_argb_u8(0, 0, 0, 0)));
                app.set_ar_liked(self.st.borrow().liked_artists.contains(&a.id));
                self.load_disliked_artists();
                app.set_ar_pinned(self.st.borrow().pins.iter().any(|p| p.target == key));
                app.set_ar_popular(self.track_model(&a.popular));
                let fam = if a.familiar_tracks > 0 {
                    let mut s = tracks_word(a.familiar_tracks);
                    if a.familiar_albums > 0 {
                        s.push_str(&format!(" • {} {}", a.familiar_albums, plural(a.familiar_albums, "альбом", "альбома", "альбомов")));
                    }
                    s
                } else {
                    String::new()
                };
                if !fam.is_empty() && app.get_ar_familiar_cover().size().width == 0 {
                    let size = self.size_for(58.0);
                    let weak = self.ui.clone();
                    self.images.get(&crate::api::pic(FAMILIAR_COVER, size), size, move |img| {
                        if let Some(ui) = weak.upgrade() {
                            ui.global::<App>().set_ar_familiar_cover(img.clone());
                        }
                    });
                }
                app.set_ar_familiar(fam.into());
                app.set_ar_release(self.card_model("ar-release", a.release.as_slice(), 204.0));
                app.set_ar_studio(self.card_model("ar-studio", &a.studio, 191.0));
                app.set_ar_albums(self.card_model("ar-albums", &a.albums, 191.0));
                app.set_ar_playlists(self.card_model("ar-playlists", &a.playlists, 191.0));
                app.set_ar_compilations(self.card_model("ar-compilations", &a.compilations, 191.0));
                app.set_ar_similar(self.card_model("ar-similar", &a.similar, 191.0));
                if let Some(uri) = &a.cover {
                    let size = self.size_for(204.0);
                    let w = self.ui.clone();
                    let k = key.clone();
                    self.images.get(&crate::api::pic(uri, size), size, move |img| {
                        with_ctx(|c| {
                            if c.st.borrow().artist_key.as_deref() == Some(k.as_str()) {
                                if let Some(ui) = w.upgrade() {
                                    ui.global::<App>().set_ar_cover(img.clone());
                                }
                            }
                        })
                    });
                }
                self.st.borrow_mut().artist_tracks = a.popular.clone();
                self.update_artist_current();
            }
        }
    }

    fn current_artist(&self) -> Option<(String, String)> {
        let data = self.st.borrow().artist_shown.clone()?;
        let Data::Artist(a) = &*data else { return None };
        Some((a.id.clone(), a.name.clone()))
    }

    fn update_artist_current(&self) {
        let s = self.player.state();
        let cur = s.track.as_ref().and_then(|t| self.st.borrow().artist_tracks.iter().position(|x| x.id == t.id));
        self.ui().global::<App>().set_ar_current(cur.map(|i| i as i32).unwrap_or(-1));
        self.update_source(&s.source);
    }

    fn play_tracks(self: &Rc<Self>, tracks: Vec<Track>, start: usize, kind: ListKind, id: &str, title: &str) {
        if tracks.is_empty() {
            return;
        }
        let playing = self.player.state();
        let same_playlist = matches!(&playing.source, Source::List { kind: ListKind::Playlist, id: current, .. } if current == id);
        if playing.track.as_ref().map(|t| t.id.as_str()) == tracks.get(start).map(|t| t.id.as_str())
            && (kind != ListKind::Playlist || same_playlist) {
            self.player.send(Cmd::PlayPause);
            return;
        }
        self.player.send(Cmd::PlayList {
            source: Source::List { kind, id: id.to_string(), title: title.to_string() },
            tracks,
            start,
            after: After::Wave(Source::Wave),
        });
        self.start();
    }


    fn open_track_menu(self: &Rc<Self>, x: f32, y: f32) {
        let Some(t) = self.player.state().track else { return };
        self.open_menu_for(t, x, y, false);
    }

    fn open_menu_for(self: &Rc<Self>, t: Track, x: f32, y: f32, below: bool) {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let liked = self.player.is_liked(&t.id);
        let current = self.player.state().track.is_some_and(|c| c.id == t.id);
        let mut items = vec![
            self.menu_entry("like", if liked { "Удалить из «Мне нравится»" } else { "Нравится" }, if liked { icons.get_m_liked() } else { icons.get_m_like() }, false),
            self.menu_entry("trailer", "Трейлер", icons.get_m_trailer(), false),
            self.menu_entry("vibe", "Моя волна по треку", icons.get_m_vibe(), false),
            self.menu_entry("download", "Скачать", icons.get_m_download(), false),
            self.menu_entry("next", "Играть следующим", icons.get_m_play_next(), false),
            self.menu_entry("last", "Добавить в конец очереди", icons.get_m_play_last(), false),
        ];
        let disliked = if current { self.player.state().disliked } else { self.player.is_disliked(&t.id) };
        items.push(if disliked {
            self.menu_entry("dislike", "Убрать из «Не нравится»", icons.get_m_disliked(), false)
        } else {
            self.menu_entry("dislike", "Не нравится", icons.get_m_dislike(), false)
        });
        if current {
            items.push(self.menu_entry("queue", "Открыть очередь", icons.get_m_queue(), false));
        }
        items.push(self.menu_entry("playlist", "Добавить в плейлист", icons.get_m_add_playlist(), true));
        if t.lyrics && current {
            items.push(self.menu_entry("lyrics", "Показать текст песни", icons.get_m_lyrics(), false));
        }
        items.push(self.menu_entry("share", "Поделиться", icons.get_m_share(), true));
        if t.album_id.is_some() {
            items.push(self.menu_entry("album", "Перейти к альбому", icons.get_m_album(), false));
        }
        let artists = menu_artists(&t);
        if artists.len() > 1 {
            self.set_menu_artists(&artists);
            items.push(self.menu_entry("artists", "Перейти к исполнителям", icons.get_m_artist(), true));
        } else if !artists.is_empty() {
            items.push(self.menu_entry("artist", "Перейти к исполнителю", icons.get_m_artist(), false));
        }
        let about = if t.is_chapter() { "О главе" } else if t.is_episode() { "О выпуске" } else { "О треке" };
        items.push(self.menu_entry("info", about, icons.get_m_info(), false));
        items.push(self.menu_entry("complain", "Сообщить о проблеме", icons.get_m_complain(), false));
        self.st.borrow_mut().menu_track = Some(t);
        self.show_menu(items, x, y, below);
        self.load_menu_playlists();
    }

    fn set_menu_artists(self: &Rc<Self>, artists: &[&Named]) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let names: Vec<SharedString> = artists.iter().map(|a| a.name.as_str().into()).collect();
        app.set_menu_artists(ModelRc::from(Rc::new(VecModel::from(names))));
        let covers = Rc::new(VecModel::from(vec![Image::default(); artists.len()]));
        app.set_menu_artist_covers(ModelRc::from(covers.clone()));
        let size = self.size_for(24.0);
        for (i, a) in artists.iter().enumerate() {
            if let Some(cover) = &a.cover {
                let covers = covers.clone();
                self.images.get(&crate::api::pic(cover, size), size, move |img| covers.set_row_data(i, img.clone()));
            }
        }
    }

    fn account_action(self: &Rc<Self>, id: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if let Some(l) = id.strip_prefix("lang:") {
            crate::api::set_lang(l);
            crate::i18n::set_lang(l);
            app.set_lang(l.into());
            ui.global::<T>().set_lang(l.into());
            keys::show(&app);
            let mut st = self.st.borrow_mut();
            st.cfg.lang = l.to_string();
            st.cfg.save();
            return;
        }
        if let Some(mode) = id.strip_prefix("theme:") {
            let dark = match mode {
                "dark" => true,
                "light" => false,
                _ => !sys::system_light_theme(),
            };
            app.set_theme_mode(mode.into());
            {
                let mut st = self.st.borrow_mut();
                st.dark = dark;
                st.cfg.theme = mode.to_string();
                st.cfg.save();
            }
            let theme = ui.global::<Theme>();
            theme.set_dark(dark);
            #[cfg(windows)]
            appearance::sync_tray(&theme);
            return;
        }
        if id == "explicit" {
            let allow = !app.get_allow_explicit();
            app.set_allow_explicit(allow);
            self.player.send(Cmd::AllowExplicit(allow));
            let mut st = self.st.borrow_mut();
            st.cfg.allow_explicit = allow;
            st.cfg.save();
            return;
        }
        app.set_account_open(false);
        match id {
            "account" => sys::open_url("https://id.yandex.ru"),
            "settings" => self.navigate(Page::Settings, None, true),
            "support" => sys::open_url(SUPPORT_CHAT),
            _ => {}
        }
    }

    fn setting(self: &Rc<Self>, id: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        match id {
            "clear" => {
                self.images.clear();
                sys::release_memory();
                self.toast("Память очищена");
            }
            "mode:smooth" | "mode:lite" => {
                let lite = id == "mode:lite";
                apply_mode(&ui, lite);
                self.lite.set(lite);
                self.images.set_lite(lite);
                if lite {
                    sys::release_memory();
                }
                let mut st = self.st.borrow_mut();
                st.cfg.mode = if lite { "lite" } else { "smooth" }.to_string();
                st.cfg.save();
            }
            "less-ai" => {
                let on = !app.get_less_ai();
                app.set_less_ai(on);
                crate::api::LESS_AI.store(on, std::sync::atomic::Ordering::Relaxed);
                let Some(net) = self.st.borrow().net.clone() else { return };
                std::thread::spawn(move || {
                    if let Err(e) = net.api.set_account_setting("aiContentReductionEnabled", if on { "true" } else { "false" }) {
                        net.say(format!("Не удалось сохранить настройку: {e}"));
                    }
                });
            }
            "download-dir" => {
                if app.get_download_picker_open() { return; }
                app.set_download_picker_open(true);
                let cur = music_dir(&self.st.borrow().cfg).display().to_string();
                let pick = sys::folder_picker(ui.window(), crate::i18n::tr("Папка для скачивания"), cur);
                let weak = self.ui.clone();
                std::thread::spawn(move || {
                    let result = pick();
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        let app = ui.global::<App>();
                        app.set_download_picker_open(false);
                        with_ctx(|c| match result {
                            Ok(Some(dir)) => {
                                app.set_download_dir(dir.clone().into());
                                let mut st = c.st.borrow_mut();
                                st.cfg.download_dir = dir;
                                st.cfg.save();
                            }
                            Ok(None) => {}
                            Err(e) => c.toast(format!("Не удалось открыть выбор папки: {e}")),
                        });
                    });
                });
            }
            "log-volume" => {
                let on = !app.get_log_volume();
                app.set_log_volume(on);
                self.player.send(Cmd::Loudness(if on { Loudness::Decibels } else { Loudness::Square }));
                let mut st = self.st.borrow_mut();
                st.cfg.log_volume = on;
                st.cfg.save();
            }
            "crossfade" => {
                let on = !app.get_crossfade();
                app.set_crossfade(on);
                let mut st = self.st.borrow_mut();
                st.cfg.crossfade_secs = if on { crate::config::CROSSFADE_SECS } else { 0 };
                self.player.send(Cmd::Crossfade(st.cfg.crossfade()));
                st.cfg.save();
            }
            "wave-motion" => {
                let on = !app.get_wave_motion();
                app.set_wave_motion(on);
                let mut st = self.st.borrow_mut();
                st.cfg.wave_motion = on;
                st.cfg.save();
            }
            "nav-trends" | "nav-concerts" | "nav-nonmusic" => {
                let mut st = self.st.borrow_mut();
                let cfg = &mut st.cfg;
                match id {
                    "nav-trends" => {
                        cfg.hide_nav_trends = !cfg.hide_nav_trends;
                        app.set_hide_nav_trends(cfg.hide_nav_trends);
                    }
                    "nav-concerts" => {
                        cfg.hide_nav_concerts = !cfg.hide_nav_concerts;
                        app.set_hide_nav_concerts(cfg.hide_nav_concerts);
                    }
                    _ => {
                        cfg.hide_nav_nonmusic = !cfg.hide_nav_nonmusic;
                        app.set_hide_nav_nonmusic(cfg.hide_nav_nonmusic);
                    }
                }
                cfg.save();
            }
            "download-flac" => {
                let on = !app.get_download_flac();
                app.set_download_flac(on);
                let mut st = self.st.borrow_mut();
                st.cfg.download_flac = on;
                st.cfg.save();
            }
            "hidden-blocks" => {
                {
                    let mut st = self.st.borrow_mut();
                    st.cfg.hidden_blocks.clear();
                    st.cfg.save();
                }
                app.set_hidden_blocks(SharedString::new());
                self.toast("Скрытые блоки снова на главной");
            }
            "update-check" => check_updates_now(&ui),
            "releases" => sys::open_url(concat!(env!("CARGO_PKG_REPOSITORY"), "/releases")),
            "discord" => {
                let on = !app.get_discord_on();
                app.set_discord_on(on);
                self.discord.cfg.lock().unwrap().enabled = on;
                let mut st = self.st.borrow_mut();
                st.cfg.discord_enabled = on;
                st.cfg.save();
            }
            "autostart" => {
                let on = !app.get_autostart();
                if sys::set_autostart(on) {
                    app.set_autostart(on);
                } else {
                    self.toast("Не удалось изменить автозапуск");
                }
            }
            "update-notify-only" => {
                let on = !app.get_update_notify_only();
                app.set_update_notify_only(on);
                let mut st = self.st.borrow_mut();
                st.cfg.update_notify_only = on;
                st.cfg.save();
            }
            "check-updates" => {
                let on = !app.get_check_updates();
                app.set_check_updates(on);
                crate::update::ENABLED.store(on, Ordering::Relaxed);
                if !on {
                    app.set_update_version(SharedString::new());
                    UPDATE.with(|u| *u.borrow_mut() = None);
                }
                let mut st = self.st.borrow_mut();
                st.cfg.check_updates = on;
                st.cfg.save();
            }
            "logout" => self.logout(),
            _ => {}
        }
    }

    fn open_list_menu(self: &Rc<Self>, x: f32, y: f32) {
        let Some(data) = self.list() else { return };
        let Data::List(l) = &*data else { return };
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let app = ui.global::<App>();
        let pinned = self.list_target().is_some_and(|t| self.is_pinned(&t));
        let liked = app.get_list_liked();
        let likes = l.kind == ListKind::Likes;
        let mut items = vec![self.menu_entry(
            "list-pin",
            if pinned { "Открепить" } else { "Закрепить" },
            if pinned { icons.get_m_unpin() } else { icons.get_m_pin() },
            false,
        )];
        if !likes && !app.get_list_own() {
            items.push(self.menu_entry(
                "list-like",
                playlist_cards::like_label(l.album.as_ref().map(|a| a.kind.as_str()), liked),
                if liked { icons.get_m_liked() } else { icons.get_m_like() },
                false,
            ));
        }
        if !likes {
            items.push(self.menu_entry("list-trailer", "Трейлер", icons.get_m_trailer(), false));
            let vibe = if l.album.is_some() { "Моя волна по альбому" } else { "Моя волна по плейлисту" };
            items.push(self.menu_entry("list-vibe", vibe, icons.get_m_vibe(), false));
        }
        let s = self.player.state();
        if !l.tracks.is_empty() && s.track.is_some() && s.source.station().is_none() {
            items.push(self.menu_entry("list-next", "Играть следующим", icons.get_m_play_next(), false));
            items.push(self.menu_entry("list-last", "Добавить в конец очереди", icons.get_m_play_last(), false));
        }
        if !l.tracks.is_empty() {
            items.push(self.menu_entry("list-playlist", "Добавить в плейлист", icons.get_m_add_playlist(), true));
        }
        if self.st.borrow().download_stop().is_some() {
            items.push(self.menu_entry("list-download-stop", "Отменить скачивание", icons.get_m_download(), false));
        } else if !l.tracks.is_empty() && !likes {
            items.push(self.menu_entry("list-download", "Скачать", icons.get_m_download(), false));
        }
        items.push(self.menu_entry("list-share", "Поделиться", icons.get_m_share(), true));
        if app.get_list_own() {
            items.push(self.menu_entry("list-rename", "Изменить название", icons.get_pencil(), false));
            let desc = if app.get_list_desc_raw().is_empty() { "Добавить описание" } else { "Изменить описание" };
            items.push(self.menu_entry("list-describe", desc, icons.get_edit(), false));
            let poster = if app.get_list_cover().size().width > 0 { "Изменить обложку" } else { "Добавить обложку" };
            items.push(self.menu_entry("list-cover", poster, icons.get_upload(), false));
            items.push(self.menu_entry("list-delete", "Удалить плейлист", icons.get_bucket_small(), false));
        }
        self.st.borrow_mut().menu_track = None;
        self.show_menu(items, x, y, true);
        self.load_menu_playlists();
    }

    fn list_target(&self) -> Option<String> {
        let st = self.st.borrow();
        match st.list_key.as_deref()? {
            "likes" => Some(format!("playlist:{}:3", st.uid)),
            k => Some(
                k.strip_prefix("artist-tracks:")
                    .or_else(|| k.strip_prefix("familiar:"))
                    .map_or_else(|| k.to_string(), |id| format!("artist:{id}")),
            ),
        }
    }

    fn wave_likes(&self) -> bool {
        self.st.borrow().experiments.contains("WebNextWaveLikesAndShares")
    }

    fn sync_wave_menu(&self, source: &Source) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let station = match source {
            Source::Seed { station, .. } => Some(station.as_str()),
            _ => None,
        };
        let menu = self.wave_likes() && station.is_some_and(wave_menu_enabled);
        app.set_wave_tunable(station.is_some_and(|station| {
            station.starts_with("activity:") || self.st.borrow().wave_tune.iter().any(|(group, _)| {
                group.kind == "activity" && group.options.iter().any(|option| option.seed == station)
            })
        }));
        app.set_wave_menu(menu);
        if !menu || app.get_page() != Page::Wave {
            app.set_wave_menu_open(false);
        }
        let Some(station) = station.filter(|_| menu) else { return };
        app.set_wave_share(wave_share_enabled(station));
        let pinned = self.st.borrow().pins.iter().any(|p| p.target.strip_prefix("station:") == Some(station));
        app.set_wave_pinned(pinned);
        let liked = self.st.borrow().liked_waves.contains(station);
        app.set_wave_liked(liked);
    }

    fn wave_menu_action(self: &Rc<Self>, action: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_wave_menu_open(false);
        let key: &'static str = match action {
            "pin" => "pin",
            "like" => "like",
            "share" => "share",
            _ => return,
        };
        let s = self.player.state();
        let Source::Seed { station, header, title } = &s.source else { return };
        if !self.wave_likes() || !wave_menu_enabled(station) {
            return;
        }
        let Some(net) = self.st.borrow().net.clone() else { return };
        let liked = self.st.borrow().liked_waves.contains(station);
        if !s.has_plus && (key == "share" || key == "like" && !liked) {
            self.toast("У вас пока нет мультиподписки Плюс");
            return;
        }
        if !self.st.borrow_mut().wave_busy.insert(key) {
            return;
        }
        let seeds = vec![station.clone()];
        let name = if title.is_empty() { header.clone() } else { title.clone() };
        let header = header.clone();
        match key {
            "pin" => {
                let target = format!("station:{station}");
                let pin = !self.is_pinned(&target);
                let old = self.st.borrow().pins.iter().find(|p| p.target == target).cloned();
                let described = self.st.borrow().experiments.contains("WebNextVibeDescription");
                std::thread::spawn(move || {
                    let r = net.api.pin(&target, pin);
                    let pins = r.as_ref().ok().and_then(|_| net.api.pins().ok());
                    let _ = slint::invoke_from_event_loop(move || {
                        with_ctx(|c| {
                            c.st.borrow_mut().wave_busy.remove("pin");
                            if let Err(e) = r {
                                log(format!("закреп волны: {e}"));
                                c.toast("При выполнении действия произошла ошибка");
                                return;
                            }
                            let entry = if pin { pins.as_ref().and_then(|p| p.iter().find(|p| p.target == target).cloned()) } else { old };
                            if let Some(pins) = pins {
                                c.set_pins(pins);
                            }
                            let title = entry.as_ref().map_or(name, |p| p.title.clone());
                            let about = entry.map_or(header, |p| p.subtitle);
                            c.toast(wave_pin_toast(pin, described, &title, &about));
                        })
                    });
                });
            }
            "like" => {
                let wave = crate::api::wave_key(&seeds);
                self.set_wave_liked(&wave, !liked);
                std::thread::spawn(move || {
                    let r = net.api.like_wave(&seeds, !liked);
                    let fresh = r.as_ref().ok().and_then(|_| net.api.liked_waves().ok());
                    let _ = slint::invoke_from_event_loop(move || {
                        with_ctx(|c| {
                            c.st.borrow_mut().wave_busy.remove("like");
                            match r {
                                Ok(()) => {
                                    if let Some(keys) = fresh {
                                        c.st.borrow_mut().liked_waves = keys;
                                    }
                                    c.toast(if liked { "Моя волна удалена из Коллекции" } else { "Моя волна добавлена в Коллекцию" });
                                }
                                Err(e) => {
                                    log(format!("лайк волны: {e}"));
                                    c.set_wave_liked(&wave, liked);
                                    c.toast("При выполнении действия произошла ошибка");
                                }
                            }
                        })
                    });
                });
            }
            _ => {
                std::thread::spawn(move || {
                    let r = net.api.share_wave(&seeds);
                    let _ = slint::invoke_from_event_loop(move || {
                        with_ctx(|c| {
                            c.st.borrow_mut().wave_busy.remove("share");
                            match r {
                                Ok(url) => c.copy_with_feedback(&url, "Ссылка на Мою волну скопирована"),
                                Err(e) => {
                                    log(format!("ссылка на волну: {e}"));
                                    c.toast("При выполнении действия произошла ошибка");
                                }
                            }
                        })
                    });
                });
            }
        }
    }

    fn set_wave_liked(&self, wave: &str, liked: bool) {
        let mut st = self.st.borrow_mut();
        if liked {
            st.liked_waves.insert(wave.to_string());
        } else {
            st.liked_waves.remove(wave);
        }
    }

    fn is_pinned(&self, target: &str) -> bool {
        self.st.borrow().pins.iter().any(|p| p.target == target)
    }

    fn toggle_pin(self: &Rc<Self>, target: String) {
        let Some(net) = self.st.borrow().net.clone() else { return };
        let pin = !self.is_pinned(&target);
        let ui = self.ui();
        let app = ui.global::<App>();
        if self.current_artist().is_some_and(|(id, _)| target.strip_prefix("artist:") == Some(id.as_str())) {
            app.set_ar_pinned(pin);
        }
        if self.list_target().as_deref() == Some(target.as_str()) {
            app.set_pinned(pin);
        }
        std::thread::spawn(move || {
            if let Err(e) = net.api.pin(&target, pin) {
                net.say(format!("Не удалось закрепить: {e}"));
            }
            Self::reload_pins(&net);
        });
    }

    fn own_playlist(&self) -> Option<(String, String, String)> {
        let data = self.list()?;
        let Data::List(l) = &*data else { return None };
        let p = l.playlist.as_ref()?;
        (p.uid == self.st.borrow().uid).then(|| (p.uid.clone(), p.kind.clone(), p.title.clone()))
    }

    fn refresh_playlist(net: &Net, uid: &str, kind: &str) {
        net.refresh(&format!("playlist:{uid}:{kind}"));
        net.refresh("playlists");
        net.refresh("collection");
    }

    fn list_save(self: &Rc<Self>, field: &'static str, text: String) {
        let Some((uid, kind, _)) = self.own_playlist() else { return };
        let Some(net) = self.st.borrow().net.clone() else { return };
        let ui = self.ui();
        let app = ui.global::<App>();
        let text = text.trim().to_string();
        if field == "name" {
            if text.is_empty() || text == app.get_list_title().as_str() {
                return;
            }
            app.set_list_title(text.clone().into());
            let target = format!("playlist:{uid}:{kind}");
            let mut pins = self.st.borrow().pins.clone();
            if let Some(p) = pins.iter_mut().find(|p| p.target == target) {
                p.title = text.clone();
                self.set_pins(pins);
            }
        } else {
            if text == app.get_list_desc_raw().as_str() {
                return;
            }
            app.set_list_desc_raw(text.clone().into());
            let shown = if text.is_empty() { format!("{} ...", crate::i18n::tr("Добавить описание")) } else { text.clone() };
            app.set_list_desc(shown.into());
        }
        std::thread::spawn(move || {
            match net.api.set_playlist_field(&uid, &kind, field, &text) {
                Ok(()) => {}
                Err(e) => {
                    let what = if field == "name" { "Не удалось изменить название плейлиста" } else { "Не удалось изменить описание плейлиста" };
                    net.say(format!("{}: {e}", crate::i18n::tr(what)));
                }
            }
            Self::refresh_playlist(&net, &uid, &kind);
            Self::reload_pins(&net);
        });
    }

    fn check_pins(&self) {
        let Some(net) = self.st.borrow().net.clone() else { return };
        let now = Instant::now();
        let due = self.st.borrow().pins_checked.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(60));
        if !due {
            return;
        }
        self.st.borrow_mut().pins_checked = Some(now);
        std::thread::spawn(move || Self::reload_pins(&net));
    }

    fn reload_pins(net: &Net) {
        if let Ok(p) = net.api.pins() {
            let _ = slint::invoke_from_event_loop(move || with_ctx(|c| c.set_pins(p)));
        }
    }

    fn list_change_cover(self: &Rc<Self>) {
        let Some((uid, kind, _)) = self.own_playlist() else { return };
        let Some(net) = self.st.borrow().net.clone() else { return };
        let ui = self.ui();
        let Some(path) = sys::pick_image(ui.window(), &crate::i18n::tr("Изменить обложку")) else { return };
        std::thread::spawn(move || {
            let res = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|bytes| {
                if bytes.len() > 20_000_000 {
                    return Err("файл больше 20 МБ".to_string());
                }
                net.api.upload_playlist_cover(&uid, &kind, &path, bytes)
            });
            if let Err(e) = res {
                net.say(format!("{}: {e}", crate::i18n::tr("Не удалось изменить обложку плейлиста")));
            }
            Self::refresh_playlist(&net, &uid, &kind);
            Self::reload_pins(&net);
        });
    }

    fn list_remove_track(self: &Rc<Self>, row: usize) {
        let Some((uid, kind, title)) = self.own_playlist() else { return };
        let Some(net) = self.st.borrow().net.clone() else { return };
        let Some(at) = self.st.borrow().view.get(row).copied() else { return };
        let Some(t) = self.list().and_then(|d| match &*d {
            Data::List(l) => l.tracks.get(at).cloned(),
            _ => None,
        }) else {
            return;
        };
        std::thread::spawn(move || {
            match net.api.remove_from_playlist(&uid, &kind, &t) {
                Ok(()) => net.say(format!("Трек «{}» удален из плейлиста «{title}»", t.title)),
                Err(e) => net.say(format!("{}: {e}", crate::i18n::tr("Не удалось удалить трек из плейлиста"))),
            }
            Self::refresh_playlist(&net, &uid, &kind);
        });
    }

    fn list_delete(self: &Rc<Self>) {
        let Some((uid, kind, _)) = self.own_playlist() else { return };
        let Some(net) = self.st.borrow().net.clone() else { return };
        let target = format!("playlist:{uid}:{kind}");
        if self.is_pinned(&target) {
            let p: Vec<_> = self.st.borrow().pins.iter().filter(|p| p.target != target).cloned().collect();
            self.set_pins(p);
        }
        self.close_track_card();
        self.go_back();
        std::thread::spawn(move || {
            if let Err(e) = net.api.delete_playlist(&uid, &kind) {
                net.say(format!("{}: {e}", crate::i18n::tr("Не удалось удалить плейлист")));
            }
            net.refresh("playlists");
            net.refresh("collection");
            if let Ok(p) = net.api.pins() {
                let _ = slint::invoke_from_event_loop(move || with_ctx(|c| c.set_pins(p)));
            }
        });
    }

    fn list_like(self: &Rc<Self>) {
        let Some(data) = self.list() else { return };
        let Data::List(l) = &*data else { return };
        if let Some(p) = &l.playlist {
            let key = format!("playlist:{}:{}", p.uid, p.kind);
            self.toggle_playlist_like(&key, &l.title);
            return;
        }
        let Some(a) = &l.album else { return };
        self.toggle_album_like(&a.id, &a.kind, &l.title, a.cover.as_deref());
    }

    fn subscribe_toast(self: &Rc<Self>, kind: &str, title: &str, id: &str, cover: Option<&str>, liked: bool) {
        let (pre, mid) = match (kind, liked) {
            ("audiobook", true) => ("Аудиокнига", "добавлена в"),
            ("audiobook", false) => ("Аудиокнига", "удалена из"),
            ("fairy-tale", true) => ("Сказка", "добавлена в"),
            ("fairy-tale", false) => ("Сказка", "удалена из"),
            (_, true) => ("Подкаст", "добавлен в"),
            (_, false) => ("Подкаст", "удален из"),
        };
        self.toast(pre);
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_toast_title(title.into());
        app.set_toast_mid(crate::i18n::tr(mid).into());
        app.set_toast_link(crate::i18n::tr(if liked { "Коллекцию" } else { "Коллекции" }).into());
        app.set_toast_target(format!("album:{id}").into());
        app.set_toast_cover(Image::default());
        app.set_toast_has_cover(true);
        let size = self.size_for(40.0);
        if let Some(url) = cover.map(|c| crate::api::pic(c, size)) {
            let w = self.ui.clone();
            self.images.get(&url, size, move |img| {
                if let Some(ui) = w.upgrade() {
                    ui.global::<App>().set_toast_cover(img.clone());
                }
            });
        }
    }

    fn list_link(&self, html: bool) -> Option<String> {
        let data = self.list()?;
        let Data::List(l) = &*data else { return None };
        let uid = self.st.borrow().uid.clone();
        let (page, frame) = match (&l.playlist, &l.album) {
            (Some(p), _) => {
                let owner = if p.login.is_empty() { &p.uid } else { &p.login };
                (format!("users/{owner}/playlists/{}", p.kind), format!("playlist/{owner}/{}", p.kind))
            }
            (_, Some(a)) => (format!("album/{}", a.id), format!("album/{}", a.id)),
            _ => (format!("users/{uid}/playlists/3"), format!("playlist/{uid}/3")),
        };
        let url = format!("https://music.yandex.ru/{page}");
        if !html {
            return Some(url);
        }
        let link = embed_link(&url, &l.title);
        let msg = match (&l.playlist, &l.album) {
            (Some(p), _) => owner_link(&link, &p.owner, &p.login),
            (_, Some(a)) => match a.artist_list.first().filter(|n| !n.various) {
                Some(n) => format!("{link} — {}", embed_link(&format!("https://music.yandex.ru/artist/{}", n.id), &n.name)),
                None => link,
            },
            _ => {
                let ui = self.ui();
                owner_link(&link, &ui.global::<App>().get_login(), &self.player.state().login)
            }
        };
        Some(iframe_code(&frame, 614, 556, &msg))
    }

    fn open_artist_menu(self: &Rc<Self>, x: f32, y: f32) {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let disliked = self.current_artist().is_some_and(|(id, _)| self.st.borrow().disliked_artists.as_ref().is_some_and(|d| d.contains(&id)));
        let items = vec![
            self.menu_entry("artist-vibe", "Моя волна по исполнителю", icons.get_m_vibe(), false),
            if disliked {
                self.menu_entry("artist-dislike", "Убрать из «Не нравится»", icons.get_m_disliked(), false)
            } else {
                self.menu_entry("artist-dislike", "Не нравится", icons.get_m_dislike(), false)
            },
            self.menu_entry("artist-share", "Поделиться", icons.get_m_share(), false),
        ];
        self.show_menu(items, x, y, false);
    }

    fn load_disliked_artists(self: &Rc<Self>) {
        if self.st.borrow().disliked_artists.is_some() {
            return;
        }
        let Some(net) = self.st.borrow().net.clone() else { return };
        let uid = self.st.borrow().uid.clone();
        std::thread::spawn(move || {
            let Ok(list) = net.api.disliked_artists(&uid) else { return };
            let ids = list.into_iter().map(|a| a.id).collect();
            let _ = slint::invoke_from_event_loop(move || with_ctx(|c| c.st.borrow_mut().disliked_artists = Some(ids)));
        });
    }

    fn toggle_artist_dislike(self: &Rc<Self>, id: String, name: String) {
        let disliked = {
            let mut st = self.st.borrow_mut();
            let set = st.disliked_artists.get_or_insert_default();
            let disliked = !set.remove(&id);
            if disliked {
                set.insert(id.clone());
            }
            disliked
        };
        if disliked && self.st.borrow_mut().liked_artists.remove(&id) {
            self.ui().global::<App>().set_ar_liked(false);
        }
        let Some(net) = self.st.borrow().net.clone() else { return };
        let uid = self.st.borrow().uid.clone();
        std::thread::spawn(move || match net.api.dislike_artist(&uid, &id, !disliked) {
            Ok(()) if disliked => net.say(format!("{name}: не нравится")),
            Ok(()) => net.say(format!("{name} убран из «Не нравится»")),
            Err(e) => net.say(format!("Не удалось сохранить: {e}")),
        });
    }

    fn show_menu(&self, items: Vec<MenuEntry>, x: f32, y: f32, below: bool) {
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_menu_themed(app.get_page() != Page::Wave && !app.get_fullscreen());
        app.set_menu_below(below);
        app.set_menu_items(ModelRc::from(Rc::new(VecModel::from(items))));
        app.set_menu_x(x);
        app.set_menu_y(y);
        app.set_submenu_open(-1);
        app.set_menu_open(true);
    }

    fn load_menu_playlists(self: &Rc<Self>) {
        let Some(net) = self.st.borrow().net.clone() else { return };
        let uid = self.st.borrow().uid.clone();
        if let Some(Ok(data)) = net.get("playlists") {
            if let Data::Playlists(pls) = &*data {
                let own: Vec<Playlist> = pls.iter().filter(|p| p.uid == uid).cloned().collect();
                let names: Vec<SharedString> = own.iter().map(|p| SharedString::from(p.title.as_str())).collect();
                let ui = self.ui();
                let app = ui.global::<App>();
                app.set_menu_playlist_has(ModelRc::from(Rc::new(VecModel::from(vec![false; own.len()]))));
                app.set_menu_playlists(ModelRc::from(Rc::new(VecModel::from(names))));
                let kinds: Vec<String> = own.iter().map(|p| p.kind.clone()).collect();
                self.st.borrow_mut().menu_playlists = own;
                if let Some(t) = self.st.borrow().menu_track.clone() {
                    Self::mark_menu_playlists(net, uid, kinds, t.id);
                }
            }
        }
    }

    fn mark_menu_playlists(net: Net, uid: String, kinds: Vec<String>, track_id: String) {
        std::thread::spawn(move || {
            let has = match net.api.playlists_with_track(&uid, &kinds, &track_id) {
                Ok(has) => has,
                Err(e) => return log(format!("плейлисты с треком {track_id}: {e}")),
            };
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    let st = c.st.borrow();
                    if st.menu_track.as_ref().is_none_or(|t| t.id != track_id) {
                        return;
                    }
                    let marks: Vec<bool> = st.menu_playlists.iter().map(|p| has.contains(&p.kind)).collect();
                    c.ui().global::<App>().set_menu_playlist_has(ModelRc::from(Rc::new(VecModel::from(marks))));
                });
            });
        });
    }

    fn menu_action(self: &Rc<Self>, id: &str) {
        if let Some(action) = id.strip_prefix("playlist-card-") {
            self.playlist_card_menu_action(action);
            return;
        }
        if matches!(id, "label-sort-popular" | "label-sort-date") {
            let ui = self.ui();
            let app = ui.global::<App>();
            let by_popularity = id == "label-sort-popular";
            if app.get_page() == Page::Grid && app.get_grid_label_sortable()
                && app.get_grid_label_popular() != by_popularity {
                app.set_grid_label_popular(by_popularity);
                self.refresh_grid();
            }
            return;
        }
        if let Some(target) = id.strip_prefix("unpin:") {
            if self.is_pinned(target) { self.toggle_pin(target.to_owned()); }
            return;
        }
        if let Some(rest) = id.strip_prefix("artist-") {
            let Some((aid, name)) = self.current_artist() else { return };
            match rest {
                "vibe" => {
                    self.player.send(Cmd::Wave(Source::Seed { station: format!("artist:{aid}"), header: "Моя волна по исполнителю".into(), title: name }));
                    self.start();
                }
                "dislike" => self.toggle_artist_dislike(aid, name),
                "share" => self.copy_with_feedback(&format!("https://music.yandex.ru/artist/{aid}"), "Ссылка скопирована"),
                _ => {}
            }
            return;
        }
        if let Some(rest) = id.strip_prefix("list-") {
            match rest {
                "pin" => {
                    if let Some(t) = self.list_target() {
                        self.toggle_pin(t);
                    }
                }
                "like" => self.list_like(),
                "next" | "last" => {
                    let Some(data) = self.list() else { return };
                    let Data::List(l) = &*data else { return };
                    if l.tracks.is_empty() {
                        return;
                    }
                    let next = rest == "next";
                    let what = if l.album.is_some() { "Альбом" } else { "Плейлист" };
                    self.player.send(Cmd::Enqueue { tracks: l.tracks.clone(), next });
                    self.toast_with_cover(queue_toast(what, &l.title, next), l.covers.first().map(|c| c.as_str()));
                }
                "trailer" => self.ui().global::<App>().invoke_list_trailer(),
                "download" => self.ui().global::<App>().invoke_list_download(),
                "download-stop" => {
                    if let Some(stop) = self.st.borrow().download_stop() {
                        stop.store(true, Ordering::Relaxed);
                    }
                }
                "vibe" => {
                    let Some(data) = self.list() else { return };
                    let Data::List(l) = &*data else { return };
                    let (station, header) = match (&l.playlist, &l.album) {
                        (Some(p), _) => (format!("playlist:{}_{}", p.uid, p.kind), "Моя волна по плейлисту"),
                        (_, Some(a)) => (format!("album:{}", a.id), "Моя волна по альбому"),
                        _ => return,
                    };
                    self.player.send(Cmd::Wave(Source::Seed { station, header: header.into(), title: l.title.clone() }));
                    self.start();
                }
                "rename" => self.ui().global::<App>().set_list_edit_request(1),
                "describe" => self.ui().global::<App>().set_list_edit_request(2),
                "cover" => self.list_change_cover(),
                "delete" => self.list_delete(),
                "share-link" | "share-html" => {
                    if let Some(s) = self.list_link(rest == "share-html") {
                        self.copy_with_feedback(&s, if rest == "share-html" { "HTML-код скопирован" } else { "Ссылка скопирована" });
                    }
                }
                _ => {}
            }
            return;
        }
        let Some(t) = self.st.borrow().menu_track.clone() else { return };
        let net = self.st.borrow().net.clone();
        match id {
            "like" => self.like(t),
            "trailer" => self.play_trailer(format!("tracks/{}", t.id)),
            "vibe" => {
                self.player.send(Cmd::Wave(Source::Seed { station: format!("track:{}", t.id), header: "Моя волна по треку".into(), title: t.title.clone() }));
                self.start();
            }
            "download" => {
                let Some(net) = net else { return };
                let api = net.api.clone();
                let dir = music_dir(&self.st.borrow().cfg);
                let flac = self.st.borrow().cfg.download_flac;
                self.toast(format!("Скачиваем «{}»", t.title));
                std::thread::spawn(move || {
                    let res = save_track(&api, &dir, &t, flac, &AtomicBool::new(false));
                    net.say(match res {
                        Ok(p) => format!("Сохранено: {}", p.display()),
                        Err(e) => format!("Не удалось скачать: {e}"),
                    });
                });
            }
            "next" | "last" => {
                let next = id == "next";
                let what = if t.is_episode() { "Выпуск" } else if t.is_chapter() { "Глава" } else { "Трек" };
                let msg = queue_toast(what, &t.title, next);
                let cover = t.cover.clone();
                self.player.send(Cmd::Enqueue { tracks: vec![t], next });
                self.toast_with_cover(msg, cover.as_deref());
            }
            "dislike" if self.player.state().track.is_some_and(|c| c.id == t.id) => self.dislike(),
            "dislike" => {
                self.player.send(Cmd::DislikeTrack(t, Some(Box::new(move |track, added, result| {
                    let Some(net) = net.filter(|_| result.is_ok()) else { return };
                    if added { net.dislike_saved(track) } else { net.forget("dislikes") }
                }))));
            }
            "lyrics" => self.open_fullscreen(2),
            "queue" => self.open_fullscreen(1),
            "share-link" => self.copy_with_feedback(&track_link(&t), "Ссылка скопирована"),
            "share-html" => {
                let frame = match &t.album_id {
                    Some(a) => format!("album/{a}/track/{}", t.id),
                    None => format!("track/{}", t.id),
                };
                let mut msg = embed_link(&track_link(&t), &t.title);
                if let Some(a) = t.artist_list.first() {
                    msg += " — ";
                    msg += &embed_link(&format!("https://music.yandex.ru/artist/{}", a.id), &a.name);
                }
                self.copy_with_feedback(&iframe_code(&frame, 614, 244, &msg), "HTML-код скопирован");
            }
            "album" => {
                if let Some(a) = &t.album_id {
                    self.ui().global::<App>().set_fullscreen(false);
                    self.navigate(Page::List, Some(format!("album:{a}")), true);
                }
            }
            "artist" => {
                if let Some(a) = t.artist_list.first() {
                    self.ui().global::<App>().set_fullscreen(false);
                    self.navigate(Page::Artist, Some(format!("artist:{}", a.id)), true);
                }
            }
            _ if id.starts_with("go-artist:") => {
                let i: usize = id["go-artist:".len()..].parse().unwrap_or(usize::MAX);
                if let Some(a) = menu_artists(&t).get(i) {
                    self.ui().global::<App>().set_fullscreen(false);
                    self.navigate(Page::Artist, Some(format!("artist:{}", a.id)), true);
                }
            }
            "info" => self.open_track_about(t),
            "complain" => sys::open_url("https://yandex.ru/support/music/"),
            _ => {}
        }
    }

    fn menu_playlist(self: &Rc<Self>, i: usize) {
        let (t, pl, net) = {
            let st = self.st.borrow();
            (st.menu_track.clone(), st.menu_playlists.get(i).cloned(), st.net.clone())
        };
        let (Some(pl), Some(net)) = (pl, net) else { return };
        if let Some(t) = t {
            let has = self.ui().global::<App>().get_menu_playlist_has().row_data(i).unwrap_or(false);
            if !has {
                let title = t.title.clone();
                net.add_to_playlist(&pl, vec![t], title);
                return;
            }
            let t = t.detached();
            std::thread::spawn(move || {
                match net.api.remove_from_playlist(&pl.uid, &pl.kind, &t) {
                    Ok(()) => net.say(format!("Трек «{}» удален из плейлиста «{}»", t.title, pl.title)),
                    Err(e) => net.say(format!("{}: {e}", crate::i18n::tr("Не удалось удалить трек из плейлиста"))),
                }
                Self::refresh_playlist(&net, &pl.uid, &pl.kind);
            });
            return;
        }
        let Some(data) = self.list() else { return };
        let Data::List(l) = &*data else { return };
        if !l.tracks.is_empty() {
            net.add_to_playlist(&pl, l.tracks.clone(), l.title.clone());
        }
    }


    fn open_fullscreen(self: &Rc<Self>, mode: i32) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if self.player.state().track.is_none() {
            return;
        }
        app.set_fs_mode(mode);
        app.set_fullscreen(true);
        app.set_menu_open(false);
        app.set_eq_open(false);
        self.load_cover_big();
        self.sync_lyrics();
    }

    fn load_cover_big(self: &Rc<Self>) {
        let (Some(id), Some(cover)) = ({
            let st = self.st.borrow();
            (st.track_id.clone(), st.track_cover.clone())
        }) else { return };
        let size = self.size_for(400.0);
        let existing = self.ui().global::<App>().get_cover_big().size();
        if self.st.borrow().cover_big_current && existing.width.max(existing.height) >= size {
            return;
        }
        self.try_cover_size(cover, size, move |cover, img| {
            with_ctx(|c| {
                let current = {
                    let st = c.st.borrow();
                    st.track_id.as_deref() == Some(&id) && st.track_cover.as_deref() == Some(&cover)
                };
                if !current {
                    return;
                }
                let ui = c.ui();
                let app = ui.global::<App>();
                let image = img.cloned().unwrap_or_else(|| app.get_cover());
                let existing = app.get_cover_big().size();
                let incoming = image.size();
                if !c.st.borrow().cover_big_current || incoming.width.max(incoming.height) > existing.width.max(existing.height) {
                    c.publish_large_cover(&app, image);
                }
            })
        });
    }

    fn publish_large_cover(&self, app: &App, image: Image) {
        self.st.borrow_mut().cover_big_current = true;
        app.set_cover_big(image.clone());
        if !app.get_has_cutout() {
            self.publish_wave_cover(app, image);
        }
    }

    fn publish_wave_cover(&self, app: &App, image: Image) {
        app.set_wave_cover(image);
        app.set_cutout(Image::default());
    }

    fn load_current_cover(self: &Rc<Self>, id: String, mut candidates: VecDeque<String>, recover: bool) {
        let Some(cover) = candidates.pop_front() else {
            if recover {
                self.recover_current_cover(id);
            } else {
                self.st.borrow_mut().cover_hold.stop();
                let ui = self.ui();
                let app = ui.global::<App>();
                app.set_cover(Image::default());
                app.set_player_cover_blur(Image::default());
                self.publish_large_cover(&app, Image::default());
            }
            return;
        };
        let px = self.size_for(96.0);
        self.try_cover_size(cover, px, move |cover, img| {
            with_ctx(|c| {
                if c.st.borrow().track_id.as_deref() != Some(id.as_str()) {
                    return;
                }
                if let Some(img) = img {
                    let ui = c.ui();
                    let app = ui.global::<App>();
                    let size = c.size_for(400.0);
                    let big = c.images.cached(&crate::api::pic(&cover, size), size);
                    {
                        let mut st = c.st.borrow_mut();
                        st.track_cover = Some(cover);
                        st.cover_hold.stop();
                    }
                    app.set_cover(img.clone());
                    app.set_player_cover_blur(appearance::player_cover_blur(img));
                    if let Some(big) = big {
                        c.publish_large_cover(&app, big);
                    } else if app.get_fullscreen() || (app.get_page() == Page::Wave && !app.get_mini()) {
                        c.load_cover_big();
                    }
                } else {
                    c.load_current_cover(id, candidates, recover);
                }
            });
        });
    }

    fn try_cover_size(&self, cover: String, px: u32, done: impl FnOnce(String, Option<&Image>) + 'static) {
        let preferred = crate::api::pic(&cover, px);
        let alternative = crate::api::pic(&cover, if px <= 200 { 400 } else { 200 });
        let alternative = (alternative != preferred).then_some(alternative);
        let images = self.images.clone();
        self.images.get_result(&preferred, px, move |image| {
            if let Some(alternative) = alternative.filter(|_| image.is_none()) {
                images.get_result(&alternative, px, move |image| done(cover, image));
            } else {
                done(cover, image);
            }
        });
    }

    fn recover_current_cover(&self, id: String) {
        let net = self.st.borrow().net.clone();
        let artist_cover = self.player.state().track.filter(|t| t.id == id)
            .and_then(|t| t.artist_list.into_iter().find_map(|artist| artist.cover));
        std::thread::spawn(move || {
            let mut candidates = net.and_then(|net| net.api.track_artwork(&id).ok()).unwrap_or_default();
            candidates.extend(artist_cover);
            let mut seen = std::collections::HashSet::new();
            candidates.retain(|uri| !uri.is_empty() && seen.insert(uri.clone()));
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    if c.st.borrow().track_id.as_deref() != Some(id.as_str()) {
                        return;
                    }
                    c.load_current_cover(id, candidates.into(), false);
                });
            });
        });
    }

    fn sync_lyrics(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if !app.get_fullscreen() || app.get_fs_mode() != 2 {
            return;
        }
        let Some(t) = self.player.state().track else { return };
        let Some(net) = self.st.borrow().net.clone() else { return };
        let key = format!("lyrics:{}", t.id);
        match net.get(&key) {
            None => app.set_lyrics_loading(true),
            Some(res) => {
                app.set_lyrics_loading(false);
                if self.st.borrow().lyrics_for.as_deref() == Some(key.as_str()) {
                    return;
                }
                self.st.borrow_mut().lyrics_for = Some(key);
                let (lines, writers, source, synced) = match res.as_deref() {
                    Ok(Data::Lyrics(l)) if !l.synced.is_empty() => (l.synced.clone(), l.writers.clone(), l.source.clone(), true),
                    Ok(Data::Lyrics(l)) => (
                        l.text.iter().map(|s| crate::api::SyncLine { from: -1.0, to: None, text: s.clone() }).collect(),
                        l.writers.clone(),
                        l.source.clone(),
                        false,
                    ),
                    _ => (Vec::new(), String::new(), String::new(), false),
                };
                app.set_lyrics_writers(writers.into());
                app.set_lyrics_source(source.into());
                app.set_lyrics(ModelRc::from(Rc::new(VecModel::from(
                    lines.iter().map(|l| LyricLine { text: l.text.clone().into(), time: l.from }).collect::<Vec<_>>(),
                ))));
                {
                    let mut st = self.st.borrow_mut();
                    st.lyrics = lines;
                    st.lyrics_static = !synced;
                    st.lyric_target = -1;
                }
                app.set_lyrics_scrolled(!synced);
                app.set_lyrics_epoch(app.get_lyrics_epoch() + 1);
                self.update_lyric_current(self.player.state().position);
            }
        }
    }

    fn reset_lyrics(&self) {
        {
            let mut st = self.st.borrow_mut();
            st.lyrics_for = None;
            st.lyrics.clear();
            st.lyrics_static = false;
            st.lyric_target = -1;
            st.lyrics_wheel_timer = None;
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_lyrics(ModelRc::default());
        app.set_lyric_current(-1);
        app.set_lyric_target(-1);
        app.set_lyrics_scrolled(false);
        app.set_lyrics_epoch(app.get_lyrics_epoch() + 1);
    }

    fn update_lyric_current(&self, pos: f32) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let mut st = self.st.borrow_mut();
        if st.lyrics_static || st.lyrics.is_empty() {
            app.set_lyric_state(2);
            app.set_lyric_current(-1);
            return;
        }
        let start = st.lyrics[0].from;
        let end = st.lyrics.last().and_then(|l| l.to);
        let state = if start >= 3.0 && start - pos > 0.0 && start - pos <= 3.0 {
            1
        } else if start > 0.0 && start > pos {
            0
        } else if end.is_some_and(|e| pos > e) {
            3
        } else {
            2
        };
        let active = if (start > 0.0 && pos < start) || end.is_some_and(|e| pos > e) {
            None
        } else {
            st.lyrics.iter().position(|l| pos >= l.from && l.to.is_none_or(|to| to >= pos))
        };
        if let Some(i) = active {
            st.lyric_target = i as i32;
        }
        if state != 2 {
            st.lyric_target = -1;
        }
        app.set_lyric_state(state);
        app.set_lyric_counter(if state == 1 { (start - pos).ceil() as i32 } else { 0 });
        app.set_lyric_current(active.map(|i| i as i32).unwrap_or(-1));
        app.set_lyric_target(st.lyric_target);
    }

    fn lyrics_wheel(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_lyrics_upper(false);
        app.set_lyrics_scrolled(true);
        if self.st.borrow().lyrics_static {
            return;
        }
        let w = self.ui.clone();
        let t = Timer::default();
        t.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<App>().set_lyrics_scrolled(false);
            }
        });
        self.st.borrow_mut().lyrics_wheel_timer = Some(t);
    }

    fn lyrics_mouse(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_lyrics_scrolled() {
            return;
        }
        app.set_lyrics_upper(true);
        if let Some(t) = &self.st.borrow().lyrics_mouse_timer {
            t.restart();
            return;
        }
        let w = self.ui.clone();
        let t = Timer::default();
        t.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<App>().set_lyrics_upper(false);
            }
        });
        self.st.borrow_mut().lyrics_mouse_timer = Some(t);
    }

    fn sync_queue(self: &Rc<Self>, s: &crate::player::Shared) {
        self.ui().global::<App>().set_queue_loading(s.queue_loading);
        let ids: Vec<String> = s.upcoming.iter().map(|t| t.id.clone()).collect();
        let (old_ids, model) = {
            let mut st = self.st.borrow_mut();
            if st.queue_ids == ids {
                return;
            }
            (std::mem::replace(&mut st.queue_ids, ids.clone()), st.queue_model.clone())
        };
        let next_changed = old_ids.first() != ids.first();
        if let Some(cover) = s.upcoming.first().filter(|_| next_changed).and_then(|track| track.cover.as_deref()) {
            let size = self.size_for(96.0);
            self.images.get_cancellable(&crate::api::pic(cover, size), size, |_| {});
        }

        let covers: HashMap<_, _> = model.iter()
            .filter(|row| row.cover.size().width > 0)
            .map(|row| (row.id, row.cover))
            .collect();
        let consumed = (0..old_ids.len()).find(|&start| {
            let common = (old_ids.len() - start).min(ids.len());
            common > 0 && old_ids[start..start + common] == ids[..common]
        }).unwrap_or(0);
        let ui = self.ui();
        let app = ui.global::<App>();
        let advanced_one = (consumed == 1 || ids.is_empty())
            && s.track.as_ref().is_some_and(|track| old_ids.first() == Some(&track.id));
        let departing = if advanced_one && app.get_fullscreen() && app.get_fs_mode() == 1 && app.get_motion() {
            model.row_data(0)
        } else {
            None
        };
        for _ in 0..consumed {
            model.remove(0);
        }
        let size = self.size_for(40.0);
        for (i, track) in s.upcoming.iter().enumerate() {
            if model.row_data(i).is_some_and(|row| row.id.as_str() == track.id.as_str()) {
                continue;
            }
            let mut row = self.track_item(track);
            let url = track.cover.as_deref().map(|cover| crate::api::pic(cover, size));
            row.cover = covers.get(&row.id).cloned()
                .or_else(|| url.as_deref().and_then(|url| self.images.cached(url, size)))
                .unwrap_or_default();
            let needs_cover = row.cover.size().width == 0;
            let id = row.id.clone();
            if i < model.row_count() {
                model.set_row_data(i, row);
            } else {
                model.push(row);
            }
            if let Some(url) = url.filter(|_| needs_cover) {
                let model = Rc::downgrade(&model);
                self.images.get(&url, size, move |img| {
                    if let Some(model) = model.upgrade() {
                        for (i, mut row) in model.iter().enumerate().filter(|(_, row)| row.id == id) {
                            row.cover = img.clone();
                            model.set_row_data(i, row);
                        }
                    }
                });
            }
        }
        while model.row_count() > ids.len() {
            model.remove(model.row_count() - 1);
        }
        if let Some(row) = departing {
            app.set_queue_departing(row);
            app.set_queue_motion_revision(app.get_queue_motion_revision().wrapping_add(1));
        }
        let (header, title) = match &s.source {
            Source::Wave => (String::new(), "Моя волна".to_string()),
            Source::Seed { header, title, .. } => (header.clone(), title.clone()),
            Source::List { kind, title, .. } => (
                match kind {
                    ListKind::Album => "альбом",
                    ListKind::Artist => "исполнитель",
                    _ => "плейлист",
                }
                .to_string(),
                title.clone(),
            ),
        };
        app.set_queue_header(header.into());
        app.set_queue_title(title.into());
    }

    fn sync_vibe(self: &Rc<Self>, has_track: bool, color: Option<[u8; 3]>) {
        let key = (has_track, color);
        if self.st.borrow().vibe_key == Some(key) && self.st.borrow().blob_src.is_some() {
            return;
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        let bucket = vibe_bucket(color);
        let stops: Vec<Color> = if has_track {
            bucket.4.iter().map(|c| rgb(*c)).collect()
        } else {
            vec![Color::from_rgb_u8(0, 0, 0); 16]
        };
        app.set_vibe_edge(stops[11]);
        app.set_vibe_stops(ModelRc::from(Rc::new(VecModel::from(stops))));
        let Some(src) = self.st.borrow().blob_src.clone() else {
            if std::mem::replace(&mut self.st.borrow_mut().blob_requested, true) {
                return;
            }
            let w = self.ui.clone();
            self.images.get(BLOB_URL, 400, move |img| {
                with_ctx(|c| {
                    c.st.borrow_mut().blob_src = img.to_rgba8();
                    c.st.borrow_mut().vibe_key = None;
                    if let Some(ui) = w.upgrade() {
                        ui.global::<App>().set_blob(img.clone());
                    }
                    let s = c.player.state();
                    let track = s.track.as_ref().filter(|_| c.st.borrow().started);
                    c.sync_vibe(track.is_some(), track.and_then(|t| t.color));
                })
            });
            return;
        };
        self.st.borrow_mut().vibe_key = Some(key);
        if has_track {
            app.set_blob(recolor(&src, bucket.4[2]));
        } else {
            app.set_blob(Image::from_rgba8(src));
        }
    }

    fn sync_vibe_anim(self: &Rc<Self>, playing: bool, has_track: bool, color: Option<[u8; 3]>) {
        use crate::vibe::{Msg, Palette};
        let ui = self.ui();
        let app = ui.global::<App>();
        let w = ui.window();
        let on = app.get_wave_motion() && !self.lite.get() && !self.st.borrow().vibe.failed;
        let mounted = on && app.get_page() == Page::Wave && !app.get_logged_out();
        #[cfg(windows)]
        let shown = sys::is_shown(w) && !sys::is_minimized(w);
        let visible = sys::created(w) && shown && !sys::in_size_move()
            && !app.get_fullscreen() && !app.get_mini() && !app.get_wave_settings_open();
        app.set_vibe_anim(on);
        if !mounted && self.st.borrow().vibe.handle.is_none() {
            return;
        }
        let existing = self.st.borrow().vibe.handle.clone();
        let handle = existing.unwrap_or_else(|| {
            let weak = self.ui.clone();
            let handle = crate::vibe::Vibe::spawn(move |event| {
                let _ = weak.upgrade_in_event_loop(move |ui| with_ctx(|c| c.on_vibe_event(&ui, event)));
            });
            let crop = self.st.borrow().vibe.crop;
            if crop[2] > crop[0] {
                handle.send(Msg::Crop(crop));
            }
            self.st.borrow_mut().vibe.handle = Some(handle.clone());
            handle
        });
        let mut st = self.st.borrow_mut();
        let v = &mut st.vibe;
        let palette = if has_track { Palette::from_rgb(vibe_bucket(color).3) } else { Palette::DEFAULT };
        if v.palette != Some(palette) {
            v.palette = Some(palette);
            handle.send(Msg::Palette(palette));
        }
        let theme = ui.global::<Theme>();
        let primary = theme.get_primary();
        let ink = if theme.get_personalized() || !has_track {
            primary
        } else {
            app.get_vibe_edge().mix(&primary, 0.28)
        };
        let opacity = if theme.get_dark() { 0.18 } else { 0.12 };
        let tint = [ink.red(), ink.green(), ink.blue(), (f32::from(ink.alpha()) * opacity).round() as u8];
        if v.tint != Some(tint) {
            v.tint = Some(tint);
            handle.send(Msg::Tint(tint));
        }
        if v.playing != Some(playing) {
            v.playing = Some(playing);
            handle.send(Msg::Playing(playing));
        }
        if v.visible != Some(visible) {
            v.visible = Some(visible);
            handle.send(Msg::Visible(visible));
        }
        if v.mounted != mounted {
            v.mounted = mounted;
            handle.send(Msg::Mount(mounted));
            if !mounted {
                app.set_vibe_frame(Image::default());
            }
        }
    }

    fn suspend_vibe_for_resize(&self) {
        let mut st = self.st.borrow_mut();
        if st.vibe.visible == Some(true) {
            st.vibe.visible = Some(false);
            if let Some(handle) = &st.vibe.handle {
                handle.send(crate::vibe::Msg::Visible(false));
            }
        }
    }

    fn on_vibe_event(&self, ui: &AppWindow, event: crate::vibe::Event) {
        use crate::vibe::Event;
        let app = ui.global::<App>();
        let mut st = self.st.borrow_mut();
        let v = &mut st.vibe;
        match event {
            Event::Frame(_) if !v.mounted || v.visible != Some(true) || sys::in_size_move() => {}
            Event::Frame(frame) => {
                let side = crate::vibe::RES as f32;
                let [x, y, w, h] = frame.rect.map(|v| v as f32 / side);
                app.set_vibe_x(x);
                app.set_vibe_y(y);
                app.set_vibe_w(w);
                app.set_vibe_h(h);
                app.set_vibe_frame(Image::from_rgba8_premultiplied(frame.pixels));
            }
            Event::Fallback => {
                v.failed = true;
                v.mounted = false;
                app.set_vibe_anim(false);
                app.set_vibe_frame(Image::default());
                return;
            }
        }
        if let Some(h) = &v.handle {
            h.frame_shown();
        }
    }

    fn vibe_like(&self, id: &str, liked: bool) {
        let mut st = self.st.borrow_mut();
        let was = st.vibe.like.replace((id.to_string(), liked));
        if liked && was.is_some_and(|(prev, prev_liked)| prev == id && !prev_liked) {
            if let Some(h) = &st.vibe.handle {
                h.send(crate::vibe::Msg::Like);
            }
        }
    }


    fn apply_eq(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let st = self.st.borrow();
        let c = &st.cfg;
        self.player.eq.set(c.eq_on, c.eq_preamp, &c.eq_gains);
        app.set_eq_on(c.eq_on);
        app.set_eq_preamp(c.eq_preamp);
        app.set_eq_preset(c.eq_preset.min(crate::eq::PRESETS.len() - 1) as i32);
        let gains = app.get_eq_gains();
        if gains.row_count() == c.eq_gains.len() {
            for (i, &gain) in c.eq_gains.iter().enumerate() {
                if gains.row_data(i) != Some(gain) {
                    gains.set_row_data(i, gain);
                }
            }
        } else {
            app.set_eq_gains(ModelRc::from(Rc::new(VecModel::from(c.eq_gains.to_vec()))));
        }
        app.set_quality(c.quality as i32);
        crate::api::QUALITY.store(c.quality, std::sync::atomic::Ordering::Relaxed);
        c.save();
    }
}

impl Ctx {
    fn here(&self) -> (Page, Option<String>) {
        let st = self.st.borrow();
        let ui = self.ui();
        let app = ui.global::<App>();
        match app.get_page() {
            Page::Artist => (Page::Artist, st.artist_key.clone()),
            Page::List => (Page::List, st.list_key.clone()),
            Page::Grid => (Page::Grid, st.grid_key.clone()),
            Page::Landing => (Page::Landing, st.landing_key.clone()),
            Page::Search if app.get_search_tracks_only() => (Page::Search, Some(SEARCH_TRACK_KIND.into())),
            p => (p, None),
        }
    }

    fn go_back(self: &Rc<Self>) {
        if self.close_track_card() {
            return;
        }
        let Some((prev, spot)) = self.st.borrow_mut().history.pop() else { return };
        let cur = (self.here(), scroll_memory::take(&self.ui().global::<App>()));
        self.st.borrow_mut().forward.push(cur);
        self.open_page(prev.0, prev.1, false, Some(spot));
    }

    fn go_forward(self: &Rc<Self>) {
        let Some((next, spot)) = self.st.borrow_mut().forward.pop() else { return };
        let cur = (self.here(), scroll_memory::take(&self.ui().global::<App>()));
        self.st.borrow_mut().history.push(cur);
        self.open_page(next.0, next.1, false, Some(spot));
    }

    fn release_page(&self, page: Page) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let mut st = self.st.borrow_mut();
        match page {
            Page::List => {
                st.list_shown = None;
                st.view.clear();
                drop(st);
                self.tracks.set_vec(Vec::new());
                app.set_list_disks(ModelRc::default());
                app.set_list_cover(Image::default());
                app.set_list_artist_cover(Image::default());
            }
            Page::Artist => {
                st.artist_shown = None;
                drop(st);
                app.set_ar_cover(Image::default());
                app.set_ar_popular(ModelRc::default());
                for f in [App::set_ar_release, App::set_ar_studio, App::set_ar_albums, App::set_ar_playlists, App::set_ar_compilations, App::set_ar_similar] {
                    f(&app, ModelRc::default());
                }
            }
            Page::Search => {
                st.search_shown = None;
                st.results_shown = None;
                st.chart.clear();
                for block in ["search-mixes", "search-missed", "search-newpl", "search-history"] {
                    st.cards.remove(block);
                }
                drop(st);
                for f in [App::set_search_mixes, App::set_search_missed, App::set_search_newpl, App::set_search_history, App::set_sr_artists, App::set_sr_albums, App::set_sr_playlists] {
                    f(&app, ModelRc::default());
                }
                app.set_search_chart(ModelRc::default());
                app.set_sr_tracks(ModelRc::default());
            }
            Page::Collection => {
                st.coll_shown = None;
                drop(st);
                app.set_likes_cover(Image::default());
                app.set_likes_preview(ModelRc::default());
                app.set_top_artists(ModelRc::default());
                app.set_playlists(ModelRc::default());
                app.set_albums(ModelRc::default());
            }
            Page::Trends | Page::Concerts | Page::Nonmusic | Page::Landing => {
                drop(st);
                self.release_landing();
            }
            Page::Chart => {
                drop(st);
                self.release_chart();
            }
            Page::History => {
                drop(st);
                self.release_history();
            }
            Page::Artists => {
                drop(st);
                app.set_top_artists(ModelRc::default());
                app.set_my_artists(ModelRc::default());
            }
            Page::Grid => {
                st.cards.remove("label-releases");
                st.cards.remove("label-artists");
                st.cards.remove("grid");
                st.grid.clear();
                drop(st);
                app.set_grid_cards(ModelRc::default());
                app.set_grid_label_releases(ModelRc::default());
                app.set_grid_label_artists(ModelRc::default());
            }
            _ => {}
        }
        if self.lite.get() {
            sys::release_memory();
        }
    }

    fn like(self: &Rc<Self>, t: Track) {
        let Some(net) = self.st.borrow().net.clone() else { return };
        self.player.send(Cmd::LikeTrack(t, Some(Box::new(move |track, liked, result| {
            if let Err(e) = result {
                net.say(format!("Лайк не сохранился: {e}"));
                return;
            }
            net.like_saved(track, liked);
            let (track, uid) = (track.clone(), net.uid.clone());
            let _ = slint::invoke_from_event_loop(move || with_ctx(|c| {
                if c.st.borrow().uid == uid { c.like_toast(&track, liked); }
            }));
        }))));
    }

    fn dislike(self: &Rc<Self>) {
        let net = self.st.borrow().net.clone();
        self.player.send(Cmd::Dislike(Some(Box::new(move |track, added, result| {
            let Some(net) = net.filter(|_| result.is_ok()) else { return };
            if added { net.dislike_saved(track) } else { net.forget("dislikes") }
        }))));
    }

    fn like_toast(self: &Rc<Self>, t: &Track, liked: bool) {
        let msg = if liked {
            format!("Трек «{}» добавлен в плейлист «Мне нравится»", t.title)
        } else {
            format!("Трек «{}» удален из плейлиста «Мне нравится»", t.title)
        };
        self.toast_with_cover(msg, t.cover.as_deref());
    }

    fn toast_with_cover(self: &Rc<Self>, msg: impl Into<String>, cover: Option<&str>) {
        self.toast(msg);
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_toast_cover(Image::default());
        app.set_toast_has_cover(true);
        let size = self.size_for(40.0);
        if let Some(url) = cover.map(|c| crate::api::pic(c, size)) {
            let w = self.ui.clone();
            self.images.get(&url, size, move |img| {
                if let Some(ui) = w.upgrade() {
                    ui.global::<App>().set_toast_cover(img.clone());
                }
            });
        }
    }

    fn row_track(&self, block: &str, i: usize) -> Option<Track> {
        match block {
            "list" => self.view_track(i),
            "ar-popular" => self.st.borrow().artist_tracks.get(i).cloned(),
            "chart" => self.st.borrow().chart.get(i).cloned(),
            "results" => self.st.borrow().results.get(i).cloned(),
            "history" => self.history_track(i),
            "track-card" => self.track_card_similar(i),
            "likes-preview" => {
                let data = self.collection()?;
                let Data::Collection(c) = &*data else { return None };
                c.likes_preview.get(i).cloned()
            }
            _ => self.landing_track(block, i),
        }
    }

    fn play_trailer(self: &Rc<Self>, path: String) {
        let Some(net) = self.st.borrow().net.clone() else { return };
        let api = net.api.clone();
        std::thread::spawn(move || {
            let res = api.trailer(&path);
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| match res {
                    Ok((title, tracks)) => {
                        c.st.borrow_mut().trailer = Some(Trailer {
                            ids: tracks.iter().map(|t| t.id.clone()).collect(),
                            seeked: None,
                            start: 0.0,
                            seek_at: None,
                            done: None,
                            began: false,
                        });
                        c.player.send(Cmd::PlayList {
                            source: Source::List { kind: ListKind::Tracks, id: format!("trailer:{path}"), title },
                            tracks,
                            start: 0,
                            after: After::Wave(Source::Wave),
                        });
                        c.start();
                    }
                    Err(e) => c.toast(format!("Трейлер недоступен: {e}")),
                })
            });
        });
    }

    fn sync_trailer(self: &Rc<Self>, s: &crate::player::Shared) {
        let Some((ids, seeked, start, seek_at, done, began)) =
            self.st.borrow().trailer.as_ref().map(|t| (t.ids.clone(), t.seeked.clone(), t.start, t.seek_at, t.done.clone(), t.began))
        else {
            return;
        };
        let Some(t) = &s.track else { return };
        let Some(at) = ids.iter().position(|i| *i == t.id) else {
            if began {
                self.st.borrow_mut().trailer = None;
            }
            return;
        };
        if !began {
            if let Some(tr) = self.st.borrow_mut().trailer.as_mut() {
                tr.began = true;
            }
        }
        if s.loading || s.duration <= 0.0 || s.position <= 0.0 || done.as_deref() == Some(t.id.as_str()) {
            return;
        }
        if seeked.as_deref() != Some(t.id.as_str()) {
            let from = (s.duration * 0.33).min((s.duration - TRAILER_PART - 1.0).max(0.0));
            self.player.send(Cmd::Seek(from));
            if let Some(tr) = self.st.borrow_mut().trailer.as_mut() {
                tr.seeked = Some(t.id.clone());
                tr.start = from;
                tr.seek_at = Some(Instant::now());
            }
            return;
        }
        if s.position + 3.0 < start && seek_at.is_some_and(|a| a.elapsed() > Duration::from_millis(1500)) {
            if let Some(tr) = self.st.borrow_mut().trailer.as_mut() {
                tr.start = s.position;
            }
            return;
        }
        if s.position + 3.0 < start {
            return;
        }
        if s.position >= start + TRAILER_PART {
            if let Some(tr) = self.st.borrow_mut().trailer.as_mut() {
                tr.done = Some(t.id.clone());
            }
            if at + 1 >= ids.len() {
                self.st.borrow_mut().trailer = None;
                if s.playing {
                    self.player.send(Cmd::PlayPause);
                }
            } else {
                self.player.send(Cmd::Next);
            }
        }
    }

    fn download_tracks(self: &Rc<Self>, folder: String, tracks: Vec<Track>) {
        if tracks.is_empty() {
            return;
        }
        if self.st.borrow().download.is_some() {
            self.toast("Скачивание уже идёт");
            return;
        }
        let Some(net) = self.st.borrow().net.clone() else { return };
        let stop = Arc::new(AtomicBool::new(false));
        let Some(list_key) = self.st.borrow().list_key.clone() else { return };
        self.st.borrow_mut().download = Some(ListDownload { list_key: ListDownload::key(&net.uid, &list_key), uid: net.uid.clone(), stop: stop.clone() });
        self.toast(format!("Скачиваем {}", tracks_word(tracks.len() as u64)));
        let api = net.api.clone();
        let dir = music_dir(&self.st.borrow().cfg).join(file_name(&folder));
        let flac = self.st.borrow().cfg.download_flac;
        std::thread::spawn(move || {
            let total = tracks.len();
            let (mut ok, mut failed) = (0, 0);
            for (i, t) in tracks.iter().enumerate() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                if saved_already(&dir, t) {
                    ok += 1;
                    continue;
                }
                match save_track(&api, &dir, t, flac, &stop) {
                    Ok(_) => ok += 1,
                    Err(_) if stop.load(Ordering::Relaxed) => break,
                    Err(e) => {
                        failed += 1;
                        log(format!("скачивание {}: {e}", t.id));
                    }
                }
                if (i + 1) % 10 == 0 && i + 1 < total {
                    net.say(format!("Скачано {} из {total}", i + 1));
                }
            }
            net.say(if stop.load(Ordering::Relaxed) {
                format!("Скачивание отменено, скачано {ok} из {total}: {}", dir.display())
            } else if failed == 0 {
                format!("Скачано {ok} из {total}: {}", dir.display())
            } else {
                format!("Скачано {ok} из {total}, не удалось {failed}: {}", dir.display())
            });
            let _ = slint::invoke_from_event_loop(|| with_ctx(|c| c.st.borrow_mut().download = None));
        });
    }
}

fn music_dir(cfg: &Config) -> std::path::PathBuf {
    if !cfg.download_dir.is_empty() {
        return cfg.download_dir.clone().into();
    }
    sys::music_dir().join("Яндекс Музыка")
}

fn register_extra(app: &App) {
    app.on_open_fullscreen(|m| with_ctx(|c| c.open_fullscreen(m)));
    app.on_open_track_menu(|x, y| with_ctx(|c| c.open_track_menu(x, y)));
    app.on_open_list_menu(|x, y| with_ctx(|c| c.open_list_menu(x, y)));
    app.on_row_menu(|block, i, x, y| {
        with_ctx(|c| {
            if let Some(t) = c.row_track(&block, i.max(0) as usize) {
                c.open_menu_for(t, x, y, true);
            }
        })
    });
    app.on_list_pin(|| {
        with_ctx(|c| {
            if let Some(t) = c.list_target() {
                c.toggle_pin(t);
            }
        })
    });
    app.on_list_like(|| with_ctx(|c| c.list_like()));
    app.on_list_save_title(|t| with_ctx(|c| c.list_save("name", t.to_string())));
    app.on_list_save_desc(|t| with_ctx(|c| c.list_save("description", t.to_string())));
    app.on_list_change_cover(|| with_ctx(|c| c.list_change_cover()));
    app.on_list_remove_track(|i| with_ctx(|c| c.list_remove_track(i.max(0) as usize)));
    app.on_account_action(|id| with_ctx(|c| c.account_action(&id)));
    app.on_accent_change(|input| {
        let mut applied = false;
        with_ctx(|c| {
            let ui = c.ui();
            let theme = ui.global::<Theme>();
            let Some(hex) = appearance::apply_accent(&theme, &input) else { return };
            let mut state = c.st.borrow_mut();
            if state.cfg.accent_color != hex {
                state.cfg.accent_color = hex;
                state.cfg.save();
                #[cfg(windows)]
                appearance::sync_tray(&theme);
            }
            applied = true;
        });
        applied
    });
    app.on_setting(|id| with_ctx(|c| c.setting(&id)));
    app.on_toast_open(|collection| {
        with_ctx(|c| {
            if collection {
                c.navigate(Page::Collection, None, true);
            } else {
                let target = c.ui().global::<App>().get_toast_target().to_string();
                c.navigate(Page::List, Some(target), true);
            }
        })
    });
    app.on_open_url(|url| sys::open_url(&url));
    app.on_open_grid(|block, title| {
        with_ctx(|c| {
            if matches!(block.as_str(), "label-releases" | "label-artists") {
                let key = {
                    let st = c.st.borrow();
                    let Some(id) = st.grid_key.as_deref().and_then(|key| key.strip_prefix("label:")) else { return };
                    format!("{block}:{id}")
                };
                let label = c.ui().global::<App>().get_grid_title();
                c.st.borrow_mut().grid_titles.insert(key.clone(), format!("{title} {label}"));
                c.navigate(Page::Grid, Some(key), true);
                return;
            }
            let key = match c.current_artist() {
                Some((id, _)) if block.starts_with("ar-") => format!("{block}:{id}"),
                _ => block.to_string(),
            };
            c.st.borrow_mut().grid_titles.insert(key.clone(), title.to_string());
            c.navigate(Page::Grid, Some(key), true);
        })
    });
    app.on_share_label(|| {
        with_ctx(|c| {
            let url = {
                let st = c.st.borrow();
                let Some(id) = st.grid_key.as_deref().and_then(|key| key.strip_prefix("label:")) else { return };
                format!("https://music.yandex.ru/label/{id}")
            };
            c.copy_with_feedback(&url, "Ссылка скопирована");
        });
    });
    app.on_open_label_sort(|x, y| {
        with_ctx(|c| {
            let ui = c.ui();
            let app = ui.global::<App>();
            let by_popularity = app.get_grid_label_popular();
            let mut popular = c.menu_entry("label-sort-popular", "По популярности", Image::default(), false);
            popular.checked = by_popularity;
            let mut date = c.menu_entry("label-sort-date", "По дате выхода", Image::default(), false);
            date.checked = !by_popularity;
            c.show_menu(vec![popular, date], x, y, true);
        });
    });
    app.on_select_grid_tab(|i| {
        with_ctx(|c| {
            c.st.borrow_mut().grid_tab = i.max(0) as usize;
            c.show_grid_tab();
        })
    });
    app.on_open_cover(|what| {
        with_ctx(|c| {
            let uri = match what.as_str() {
                "artist" => c.st.borrow().artist_shown.clone().and_then(|d| match &*d {
                    Data::Artist(a) => a.cover.clone(),
                    _ => None,
                }),
                _ => c.list().and_then(|d| match &*d {
                    Data::List(l) => l.covers.first().cloned(),
                    _ => None,
                }),
            };
            let Some(uri) = uri else { return };
            let request = {
                let mut st = c.st.borrow_mut();
                st.cover_view_request = st.cover_view_request.wrapping_add(1);
                st.cover_view_request
            };
            let ui = c.ui();
            let app = ui.global::<App>();
            app.set_cover_view(Image::default());
            app.set_cover_open(true);
            let size = c.size_for(600.0);
            let weak = Rc::downgrade(c);
            c.images.get(&crate::api::pic(&uri, size), size, move |img| {
                let Some(c) = weak.upgrade() else { return };
                let Some(ui) = c.ui.upgrade() else { return };
                let app = ui.global::<App>();
                if app.get_cover_open() && c.st.borrow().cover_view_request == request {
                    app.set_cover_view(img.clone());
                }
            });
        })
    });
    app.on_toggle_navbar(|| {
        with_ctx(|c| {
            let ui = c.ui();
            let app = ui.global::<App>();
            let v = !app.get_nav_collapsed();
            app.set_nav_collapsed(v);
            let mut st = c.st.borrow_mut();
            st.cfg.navbar_collapsed = v;
            st.cfg.save();
        })
    });
    app.on_menu_action(|id| with_ctx(|c| c.menu_action(&id)));
    app.on_login_start(|| with_ctx(|c| c.login_start()));
    app.on_login_account(|| with_ctx(|c| c.login_account()));
    app.on_list_open_artist(|i| {
        with_ctx(|c| {
            let Some(data) = c.list() else { return };
            let Data::List(l) = &*data else { return };
            let id = l.album.as_ref().and_then(|a| a.artist_list.get(i.max(0) as usize)).map(|a| a.id.clone());
            if let Some(id) = id {
                c.navigate(Page::Artist, Some(format!("artist:{id}")), true);
            }
        })
    });
    app.on_login_open(|| sys::open_url(DEVICE_VERIFICATION_URL));
    app.on_login_copy(|| {
        let mut copied = false;
        with_ctx(|c| {
            let ui = c.ui();
            let code = ui.global::<App>().get_login_code();
            copied = !code.is_empty() && sys::copy_text(ui.window(), &code);
            if !code.is_empty() && !copied {
                c.toast("Не удалось скопировать в буфер обмена");
            }
        });
        copied
    });
    app.on_menu_playlist(|i| with_ctx(|c| c.menu_playlist(i.max(0) as usize)));
    app.on_jump_queue(|i| with_ctx(|c| c.player.send(Cmd::Jump(i.max(0) as usize))));
    app.on_open_current_album(|| with_ctx(|c| c.open_current_release(false)));
    app.on_open_current_track(|| with_ctx(|c| c.open_current_release(true)));
    app.on_close_track_card(|| with_ctx(|c| { c.close_track_card(); }));
    app.on_cutout_fade(|from| {
        with_ctx(|c| {
            let old = c.st.borrow().cutout_from;
            if old.is_none_or(|f| (f - from).abs() > 0.002) {
                c.st.borrow_mut().cutout_from = Some(from);
                c.fade_cutout_soon();
            }
        })
    });
    app.on_open_current_artist(|i| {
        with_ctx(|c| {
            if let Some(a) = c.player.state().track.and_then(|t| t.artist_list.get(i.max(0) as usize).cloned()) {
                c.ui().global::<App>().set_fullscreen(false);
                c.navigate(Page::Artist, Some(format!("artist:{}", a.id)), true);
            }
        })
    });
    app.on_seek_lyric(|i| {
        with_ctx(|c| {
            let t = c.st.borrow().lyrics.get(i.max(0) as usize).map(|l| l.from);
            if let Some(t) = t.filter(|t| *t >= 0.0) {
                c.player.send(Cmd::Seek(t + 0.01));
                c.st.borrow_mut().lyrics_wheel_timer = None;
                c.ui().global::<App>().set_lyrics_scrolled(false);
                c.update_lyric_current(t + 0.01);
            }
        })
    });
    app.on_lyrics_wheel(|| with_ctx(|c| c.lyrics_wheel()));
    app.on_lyrics_mouse(|| with_ctx(|c| c.lyrics_mouse()));

    app.on_search_edited(|text| {
        with_ctx(|c| {
            let text = text.to_string();
            if text.trim().is_empty() {
                c.st.borrow_mut().search_timer = None;
                c.search_now(String::new());
                return;
            }
            let t = Timer::default();
            t.start(TimerMode::SingleShot, Duration::from_millis(350), move || {
                with_ctx(|c| {
                    if c.ui().global::<App>().get_search_text().as_str() == text {
                        c.search_now(text.clone());
                    }
                });
            });
            c.st.borrow_mut().search_timer = Some(t);
        })
    });
    app.on_search_retry(|| with_ctx(|c| {
        let (net, key) = {
            let st = c.st.borrow();
            (st.net.clone(), st.results_key.clone())
        };
        if let (Some(net), Some(key)) = (net, key) {
            net.forget(&key);
            c.refresh_results();
        }
    }));
    app.on_open_search_tracks(|| with_ctx(|c| c.navigate(Page::Search, Some(SEARCH_TRACK_KIND.into()), true)));
    app.on_open_suggest(|i| {
        with_ctx(|c| {
            let ui = c.ui();
            let app = ui.global::<App>();
            if let Some(s) = app.get_search_suggest().row_data(i.max(0) as usize) {
                app.set_search_text(s.clone());
                c.search_now(s.to_string());
            }
        })
    });
    app.on_open_card(|block, i| with_ctx(|c| c.open_card(&block, i.max(0) as usize)));
    app.on_play_chart(|i| {
        with_ctx(|c| {
            let tracks = c.st.borrow().chart.clone();
            c.play_tracks(tracks, i.max(0) as usize, ListKind::Playlist, "414787002:1076", "Чарт");
        })
    });
    app.on_like_chart(|i| {
        with_ctx(|c| {
            let Some(t) = c.st.borrow().chart.get(i.max(0) as usize).cloned() else { return };
            c.like(t);
        })
    });
    app.on_play_result(|i| {
        with_ctx(|c| {
            let tracks = c.st.borrow().results.clone();
            c.play_tracks(tracks, i.max(0) as usize, ListKind::Tracks, "search", "Поиск");
        })
    });
    app.on_like_result(|i| {
        with_ctx(|c| {
            let Some(t) = c.st.borrow().results.get(i.max(0) as usize).cloned() else { return };
            c.like(t);
        })
    });

    app.on_artist_play(|| {
        with_ctx(|c| {
            let Some((id, name)) = c.current_artist() else { return };
            if c.ui().global::<App>().get_ar_source() {
                return c.player.send(Cmd::PlayPause);
            }
            if let Some(net) = c.st.borrow().net.clone() {
                net.play_artist(&c.player, &id, &name, None);
            }
            c.start();
        })
    });
    app.on_artist_play_track(|i| {
        with_ctx(|c| {
            let Some((id, name)) = c.current_artist() else { return };
            let Ok(i) = usize::try_from(i) else { return };
            let Some(track_id) = c.st.borrow().artist_tracks.get(i).map(|track| track.id.clone()) else { return };
            let state = c.player.state();
            if matches!(&state.source, Source::List { kind: ListKind::Artist, id: current, .. } if current == &id)
                && state.track.as_ref().is_some_and(|track| track.id == track_id) {
                return c.player.send(Cmd::PlayPause);
            }
            if let Some(net) = c.st.borrow().net.clone() {
                net.play_artist(&c.player, &id, &name, Some(track_id));
            }
            c.start();
        })
    });
    app.on_artist_like_track(|i| {
        with_ctx(|c| {
            let Some(t) = c.st.borrow().artist_tracks.get(i.max(0) as usize).cloned() else { return };
            c.like(t);
        })
    });
    app.on_artist_like(|| {
        with_ctx(|c| {
            let Some((id, name)) = c.current_artist() else { return };
            let liked = !c.st.borrow().liked_artists.contains(&id);
            if liked {
                c.st.borrow_mut().liked_artists.insert(id.clone());
                if let Some(d) = c.st.borrow_mut().disliked_artists.as_mut() {
                    d.remove(&id);
                }
            } else {
                c.st.borrow_mut().liked_artists.remove(&id);
            }
            c.ui().global::<App>().set_ar_liked(liked);
            let Some(net) = c.st.borrow().net.clone() else { return };
            std::thread::spawn(move || {
                match net.api.like_entity(&net.uid, "artists", &id, !liked) {
                    Ok(()) if liked => net.say(format!("{name} в коллекции")),
                    Ok(()) => net.say(format!("{name} удалён из коллекции")),
                    Err(e) => net.say(format!("Не удалось сохранить: {e}")),
                }
            });
        })
    });
    app.on_artist_pin(|| {
        with_ctx(|c| {
            if let Some((id, _)) = c.current_artist() {
                c.toggle_pin(format!("artist:{id}"));
            }
        })
    });
    app.on_artist_familiar(|| {
        with_ctx(|c| {
            if let Some((id, _)) = c.current_artist() {
                c.navigate(Page::List, Some(format!("familiar:{id}")), true);
            }
        })
    });

    app.on_set_quality(|q| {
        with_ctx(|c| {
            c.st.borrow_mut().cfg.quality = q.clamp(0, 2) as u8;
            c.apply_eq();
        })
    });
    app.on_eq_toggle(|| {
        with_ctx(|c| {
            let on = !c.st.borrow().cfg.eq_on;
            c.st.borrow_mut().cfg.eq_on = on;
            c.apply_eq();
        })
    });
    app.on_eq_set_band(|i, v| {
        with_ctx(|c| {
            let gain = (v * 2.0).round() / 2.0;
            {
                let mut st = c.st.borrow_mut();
                let Some(g) = st.cfg.eq_gains.get_mut(i.max(0) as usize) else { return };
                if *g == gain {
                    return;
                }
                *g = gain;
                st.cfg.eq_preset = 0;
            }
            c.apply_eq();
        })
    });
    app.on_eq_set_preamp(|v| {
        with_ctx(|c| {
            let gain = (v * 20.0).round() / 20.0;
            if c.st.borrow().cfg.eq_preamp == gain {
                return;
            }
            c.st.borrow_mut().cfg.eq_preamp = gain;
            c.apply_eq();
        })
    });
    app.on_eq_select_preset(|i| {
        with_ctx(|c| {
            let i = (i.max(0) as usize).min(crate::eq::PRESETS.len() - 1);
            {
                let mut st = c.st.borrow_mut();
                st.cfg.eq_preset = i;
                if i > 0 {
                    st.cfg.eq_gains = crate::eq::PRESETS[i].1;
                    st.cfg.eq_preamp = 1.0;
                }
            }
            c.apply_eq();
        })
    });
    app.on_open_wave_settings(|| with_ctx(|c| c.open_wave_settings()));
    app.on_skip_startup(|| with_ctx(|c| {
        c.ui().global::<App>().set_startup_loading(false);
        c.images.cancel_warm();
    }));
    app.on_close_wave_settings(|| with_ctx(|c| c.close_wave_settings()));
    app.on_vibe_mount(|| {
        Timer::single_shot(Duration::ZERO, || with_ctx(|c| {
            c.sync_player();
            if c.ui().global::<App>().get_has_track() {
                c.load_cover_big();
            }
        }));
    });
    app.on_vibe_crop(|x0, y0, x1, y1| {
        with_ctx(|c| {
            let side = crate::vibe::RES as f32;
            let lo = |v: f32| (v * side - 2.0).clamp(0.0, side) as usize;
            let hi = |v: f32| (v * side + 2.0).clamp(0.0, side).ceil() as usize;
            let crop = [lo(x0), lo(y0), hi(x1), hi(y1)];
            let mut st = c.st.borrow_mut();
            st.vibe.crop = crop;
            if let Some(h) = &st.vibe.handle {
                h.send(crate::vibe::Msg::Crop(crop));
            }
        })
    });
    app.on_tune_wave(|group, option| {
        with_ctx(|c| {
            let (Ok(group), Ok(option)) = (usize::try_from(group), usize::try_from(option)) else { return };
            let (settings, activity) = {
                let mut st = c.st.borrow_mut();
                let Some(selection) = select_wave_option(&mut st.wave_tune, group, option) else { return };
                st.wave_selection_revision = st.wave_selection_revision.wrapping_add(1);
                selection
            };
            c.show_wave_settings();
            c.st.borrow_mut().trailer = None;
            match activity {
                Some(a) => c.player.send(Cmd::Wave(Source::Seed { station: a.seed, header: "Моя волна".into(), title: a.name })),
                None => {
                    c.st.borrow_mut().tune_seeds = settings.clone();
                    c.player.send(Cmd::TuneWave(settings));
                }
            }
            c.start();
        })
    });
    app.on_wave_menu_action(|action| with_ctx(|c| c.wave_menu_action(&action)));
    app.on_reset_wave(|| {
        with_ctx(|c| {
            c.st.borrow_mut().trailer = None;
            c.st.borrow_mut().tune_seeds.clear();
            c.player.send(Cmd::Wave(Source::Wave));
            c.start();
        })
    });
    app.on_row_open_track(|block, i| {
        with_ctx(|c| {
            if let Some(t) = c.row_track(&block, i.max(0) as usize) {
                c.open_track_card(t);
            }
        })
    });
    app.on_track_card_action(|action| with_ctx(|c| c.track_card_action(&action)));
    app.on_track_card_row(|i, like| with_ctx(|c| c.track_card_row(i.max(0) as usize, like)));
    app.on_track_card_menu(|x, y| {
        with_ctx(|c| {
            if let Some(t) = c.track_card_track() {
                c.open_menu_for(t, x, y, true);
            }
        })
    });
    app.on_row_open_album(|block, i| {
        with_ctx(|c| {
            let Some(t) = c.row_track(&block, i.max(0) as usize) else { return };
            if let Some(a) = t.album_id {
                c.navigate(Page::List, Some(format!("album:{a}")), true);
            }
        })
    });
    app.on_row_open_artist(|block, i, j| {
        with_ctx(|c| {
            let Some(t) = c.row_track(&block, i.max(0) as usize) else { return };
            if let Some(a) = t.artist_list.get(j.max(0) as usize) {
                c.navigate(Page::Artist, Some(format!("artist:{}", a.id)), true);
            }
        })
    });
    app.on_list_trailer(|| {
        with_ctx(|c| {
            let Some(data) = c.list() else { return };
            let Data::List(l) = &*data else { return };
            let path = match (&l.playlist, &l.album) {
                (Some(p), _) => format!("users/{}/playlists/{}", p.uid, p.kind),
                (_, Some(a)) => format!("albums/{}", a.id),
                _ => return,
            };
            c.play_trailer(path);
        })
    });
    app.on_artist_trailer(|| {
        with_ctx(|c| {
            if let Some((id, _)) = c.current_artist() {
                c.play_trailer(format!("artists/{id}"));
            }
        })
    });
    app.on_list_download(|| {
        with_ctx(|c| {
            let Some(data) = c.list() else { return };
            let Data::List(l) = &*data else { return };
            c.download_tracks(l.title.clone(), l.tracks.clone());
        })
    });
    app.set_eq_presets(ModelRc::from(Rc::new(VecModel::from(
        crate::eq::PRESETS.iter().map(|p| SharedString::from(p.0)).collect::<Vec<_>>(),
    ))));
    with_ctx(|c| c.apply_eq());
}

#[cfg(test)]
#[test]
fn wave_menu_follows_like_and_share_rules_of_original() {
    for station in ["genre:rock", "artist:1", "track:2", "activity:road-trip", "mood:calm"] {
        assert!(wave_menu_enabled(station), "{station}");
        assert!(wave_share_enabled(station), "{station}");
    }
    for station in [crate::api::WAVE, "diversity:reshuffle", "playlist:10_3"] {
        assert!(!wave_menu_enabled(station), "{station}");
        assert!(!wave_share_enabled(station), "{station}");
    }
    assert!(wave_menu_enabled("multivibe:abc") && !wave_share_enabled("multivibe:abc"));
    assert!(wave_menu_enabled("user:other") && !wave_share_enabled("user:other"));
    assert_eq!(wave_pin_toast(true, false, "Рок", "Моя волна по жанру"), "Моя волна Рок закреплена в боковом меню");
    assert_eq!(wave_pin_toast(false, true, "Рок", "Моя волна по жанру"), "Моя волна по жанру Рок больше не в боковом меню");
}

#[cfg(test)]
#[test]
fn download_cancellation_belongs_to_the_selected_list() {
    let job = ListDownload { uid: "10".into(), list_key: "playlist:10:7".into(), stop: Arc::default() };
    assert!(job.stop_for("10", Some("playlist:20:7")).is_none());
    assert!(job.stop_for("10", Some("album:7")).is_none());
    assert!(job.stop_for("10", None).is_none());
    job.stop_for("10", Some("playlist:10:7")).unwrap().store(true, Ordering::Relaxed);
    assert!(job.stop.load(Ordering::Relaxed));

    let likes = ListDownload { list_key: ListDownload::key("10", "likes"), ..job };
    assert!(likes.stop_for("10", Some("playlist:10:3")).is_some());
    assert!(likes.stop_for("20", Some("likes")).is_none());
    assert!(likes.stop_for("10", Some("likes")).is_some());
}

#[cfg(test)]
#[test]
fn playlist_embed_caption_needs_owner() {
    let link = "<a href=\"https://music.yandex.ru/users/ya/playlists/7\">Лето</a>";
    assert_eq!(
        iframe_code("playlist/ya/7", 614, 556, &owner_link(link, "Яна", "ya")),
        "<iframe frameborder=\"0\" allow=\"clipboard-write\" style=\"border:none;width:614px;height:556px;\" width=\"614\" height=\"556\" src=\"https://music.yandex.ru/iframe/playlist/ya/7\">Слушайте <a href=\"https://music.yandex.ru/users/ya/playlists/7\">Лето</a> — <a href=\"https://music.yandex.ru/users/ya\">Яна</a> на Яндекс Музыке</iframe>"
    );
    assert_eq!(owner_link(link, "", "ya"), "");
    assert_eq!(owner_link(link, "Яна", ""), "");
}

#[cfg(test)]
#[test]
fn embed_escapes_text_and_attributes() {
    let link = embed_link("https://music.yandex.ru/track/1?x=\"a\"&y=2", "Рок <3 & джаз");
    assert_eq!(link, "<a href=\"https://music.yandex.ru/track/1?x=&quot;a&quot;&amp;y=2\">Рок &lt;3 &amp; джаз</a>");
    let embed = iframe_code("playlist/a\"b/7", 614, 556, &owner_link(&link, "А & Б", "a\"b"));
    assert!(embed.contains("iframe/playlist/a&quot;b/7\""));
    assert!(embed.contains("users/a&quot;b\">А &amp; Б</a>"));
}

#[cfg(test)]
#[test]
fn cutout_bottom_fades_to_transparent() {
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(1, 10);
    buf.make_mut_slice().fill(Rgba8Pixel { r: 9, g: 9, b: 9, a: 255 });
    let out = fade_cutout(buf, 0.5);
    let a: Vec<u8> = out.as_slice().iter().map(|p| p.a).collect();
    assert_eq!(a[..5], [255; 5]);
    assert!(a[5..].windows(2).all(|w| w[0] > w[1]), "{a:?}");
    assert!(a[9] < 30, "{a:?}");
}

#[cfg(test)]
#[test]
fn queue_toasts_match_the_original_dictionary() {
    assert_eq!(queue_toast("Альбом", "Sea", true), "Альбом Sea добавлен в начало очереди");
    assert_eq!(queue_toast("Плейлист", "Мне нравится", false), "Плейлист Мне нравится добавлен в конец очереди");
    assert_eq!(queue_toast("Глава", "Пролог", true), "Глава Пролог добавлена в начало очереди");
    assert_eq!(queue_toast("Выпуск", "№1", false), "Выпуск №1 добавлен в конец очереди");
}

#[cfg(test)]
#[test]
fn collection_header_distinguishes_its_playback_queue() {
    let mut list = ListData {
        kind: ListKind::Tracks, title: String::new(), covers: Vec::new(), tracks: Vec::new(),
        playlist: None, album: None, artist: None,
    };
    let dislikes = Ctx::list_id(&list, "dislikes");
    let episodes = Ctx::list_id(&list, "new-episodes");
    list.kind = ListKind::Likes;
    let likes = Ctx::list_id(&list, "likes");
    assert_ne!(dislikes, episodes);
    assert_ne!(dislikes, likes);
    assert_ne!(episodes, likes);
}
