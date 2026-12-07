
#[path = "../../src/ahead.rs"]
mod ahead;
#[path = "../../src/api.rs"]
#[allow(dead_code)]
mod api;
#[path = "../../src/assets.rs"]
#[allow(dead_code)]
mod assets;
#[path = "../../src/auth.rs"]
#[allow(dead_code)]
mod auth;
#[path = "../../src/client.rs"]
#[allow(dead_code)]
mod client;
#[path = "../../src/config.rs"]
#[allow(dead_code)]
mod config;
#[path = "../../src/decode.rs"]
mod decode;
#[path = "../../src/eq.rs"]
#[allow(dead_code)]
mod eq;
#[path = "../../src/fade.rs"]
mod fade;
#[path = "../../src/flac.rs"]
#[allow(dead_code)]
mod flac;
#[path = "../../src/history.rs"]
#[allow(dead_code)]
mod history;
#[path = "../../src/images.rs"]
#[allow(dead_code)]
mod images;
#[path = "../../src/landing.rs"]
#[allow(dead_code)]
mod landing;
#[path = "../../src/net.rs"]
#[allow(dead_code)]
mod net;
#[path = "../../src/output.rs"]
mod output;
#[path = "../../src/palette.rs"]
mod palette;
#[path = "../../src/player.rs"]
#[allow(dead_code)]
mod player;
#[path = "../../src/save.rs"]
#[allow(dead_code)]
mod save;
#[path = "../../src/secret.rs"]
mod secret;
#[path = "../../src/stream.rs"]
mod stream;
#[path = "../../src/tags.rs"]
#[allow(dead_code)]
mod tags;
#[path = "../../src/update.rs"]
#[allow(dead_code)]
mod update;
#[path = "../../src/ynison.rs"]
mod ynison;

mod accent;
mod appearance;
mod blob;
mod download;
mod home;
mod media;
mod mood;
mod now;
mod original;
mod pages;
mod profile;
mod sys;
mod vector;
mod wave_gl;

use api::{Api, Track};
use config::{log, Config};
use images::Images;
use player::{After, Cmd, ListKind, Player, Repeat, Shared, Source, Status};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

slint::include_modules!();

static UI: std::sync::OnceLock<slint::Weak<App>> = std::sync::OnceLock::new();

pub fn toast(text: impl Into<String>) {
    let text = text.into();
    let Some(weak) = UI.get().cloned() else { return };
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = weak.upgrade() else { return };
        ui.global::<Now>().set_toast(text.as_str().into());
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_secs(3), move || {
            if let Some(ui) = weak.upgrade() {
                if ui.global::<Now>().get_toast() == text.as_str() {
                    ui.global::<Now>().set_toast("".into());
                }
            }
        });
    });
}

thread_local! {
    static IMAGES: Images = Images::new(true);
}

#[derive(Default)]
struct SleepTimer {
    at: Option<Instant>,
    after_track: Option<String>,
}

#[no_mangle]
fn android_main(app: slint::android::AndroidApp) {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        std::process::exit(0);
    }
    sys::init(&app);
    if let Err(e) = slint::android::init_with_event_listener(app, on_lifecycle) {
        log(format!("slint: {e}"));
        return;
    }
    if let Err(e) = run() {
        log(format!("окно: {e}"));
    }
}

fn on_lifecycle(event: &slint::android::android_activity::PollEvent<'_>) {
    use slint::android::android_activity::{MainEvent, PollEvent};
    if let PollEvent::Main(MainEvent::Resume { .. } | MainEvent::ConfigChanged { .. }) = event {
        let _ = slint::invoke_from_event_loop(|| {
            if let Some(ui) = UI.get().and_then(slint::Weak::upgrade) {
                appearance::apply(&ui);
            }
        });
    }
    if let PollEvent::Main(MainEvent::Stop | MainEvent::LowMemory) = event {
        IMAGES.with(|i| i.clear());
        const M_PURGE_ALL: i32 = -104;
        unsafe extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        unsafe { mallopt(M_PURGE_ALL, 0) };
    }
}

fn run() -> Result<(), slint::PlatformError> {
    let ui = App::new()?;
    let _ = UI.set(ui.as_weak());
    ui.global::<T>().on_feedback(feedback);
    ui.global::<T>().on_replay_drag(restart_drag);
    ui.on_background_app(sys::background_app);
    set_icons(&ui, load_icons(|_| None));
    let mut apk = original::Apk::open_installed();
    let shader = apk.as_mut().and_then(original::wave_shader)
        .unwrap_or_else(|| include_str!("wave.frag").to_owned());
    load_extra_icons(ui.as_weak(), apk);
    let wave: Rc<RefCell<Option<wave_gl::Wave>>> = Default::default();
    install_wave(&ui, shader, wave.clone());

    let weak = ui.as_weak();
    let player = Player::spawn(std::sync::Arc::new(move || {
        media::changed();
        let weak = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_refresh();
            }
        });
    }));

    player.send(Cmd::Volume(1.0));
    media::start(player.clone());
    profile::bind(&ui, &player);
    {
        let (weak, p) = (ui.as_weak(), player.clone());
        ui.global::<Prof>().on_logout(move || {
            let Some(ui) = weak.upgrade() else { return };
            logout(&ui, &p);
        });
    }
    let cfg = Config::load();
    api::QUALITY.store(cfg.quality, std::sync::atomic::Ordering::Relaxed);
    ui.global::<Now>().set_quality(quality_index(cfg.quality));
    if let Some(token) = cfg.token {
        logged_in(&ui, &token, &player);
        player.send(Cmd::Login(token));
    } else {
        start_login(&ui, player.clone());
    }

    let sleep: Rc<RefCell<SleepTimer>> = Default::default();
    bind_player(&ui, &player, &sleep);
    {
        let p = player.clone();
        ui.on_play_wheel(move |i| {
            let Some(w) = home::wheel_item(i as usize) else { return };
            feedback(false);
            let source = match w.station() {
                Some(station) => Source::Seed { station, header: "Моя волна".into(), title: w.name },
                None => Source::Wave,
            };
            p.send(Cmd::Wave(source));
            p.send(Cmd::Resume);
        });
    }
    {
        let weak = ui.as_weak();
        let p = player.clone();
        ui.on_retry_login(move || {
            if let Some(ui) = weak.upgrade() {
                start_login(&ui, p.clone());
            }
        });
    }
    ui.on_open_login(|| sys::open_url("https://ya.ru/device"));

    let refresh = {
        let weak = ui.as_weak();
        let player = player.clone();
        let wave = wave.clone();
        let queue: Rc<RefCell<Vec<String>>> = Default::default();
        move || {
            if let Some(ui) = weak.upgrade() {
                let state = player.state();
                sync(&ui, &player, &state, &wave, &queue);
                tick_sleep(&ui, &player, &state, &sleep);
            }
        }
    };
    ui.on_refresh(refresh.clone());
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(200), refresh);

    ui.run()
}

fn logged_in(ui: &App, token: &str, player: &Player) {
    let api = Arc::new(Api::new(token));
    let images = IMAGES.with(|i| i.clone());
    home::start(ui, api.clone(), images.clone());
    pages::start(ui, api.clone(), player.clone());
    now::start(ui, api.clone(), images);
    let p = player.clone();
    let a = api.clone();
    ui.global::<Now>().on_download(move || {
        if let Some(t) = p.state().track {
            download::start(a.clone(), "", vec![t]);
        }
    });
    profile::start(ui, api);
    ui.set_logged_in(true);
}

fn logout(ui: &App, player: &Player) {
    player.send(Cmd::Logout);
    let mut c = Config::load();
    if let Some(token) = c.token.clone() {
        std::thread::spawn(move || {
            if let Err(e) = auth::revoke(&token) {
                log(format!("выход: токен не отозван: {e}"));
            }
        });
    }
    c.forget_token();
    c.forget_refresh();
    c.token_expires = None;
    c.save();
    profile::clear(ui);
    ui.set_tab(0);
    ui.global::<Pages>().set_shown(false);
    start_login(ui, player.clone());
}

fn feedback(confirm: bool) {
    if UI.get().and_then(slint::Weak::upgrade).is_some_and(|ui| ui.global::<T>().get_haptics()) {
        sys::feedback(confirm);
    }
}

fn restart_drag(start_x: f32, start_y: f32, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};

    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = UI.get().and_then(slint::Weak::upgrade) else { return };
        let theme = ui.global::<T>();
        if !theme.get_drag_replay_pending() {
            return;
        }
        theme.set_drag_replay_pending(false);
        theme.set_drag_replaying(true);
        let window = ui.window();
        window.dispatch_event(WindowEvent::PointerExited);
        window.dispatch_event(WindowEvent::PointerPressed {
            position: slint::LogicalPosition::new(start_x, start_y),
            button: PointerEventButton::Left,
        });
        window.dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, y) });
        theme.set_drag_replaying(false);
    });
}

fn bind_player(ui: &App, player: &Player, sleep: &Rc<RefCell<SleepTimer>>) {
    let now = ui.global::<Now>();
    let p = player.clone();
    now.on_play_pause(move || {
        feedback(false);
        p.send(Cmd::PlayPause);
    });
    let p = player.clone();
    now.on_next(move || {
        feedback(false);
        p.send(Cmd::Next);
    });
    let p = player.clone();
    now.on_prev(move || {
        feedback(false);
        p.send(Cmd::Prev);
    });
    let p = player.clone();
    now.on_like(move || {
        if let Some(t) = p.state().track {
            feedback(!p.is_liked(&t.id));
            p.send(Cmd::LikeTrack(t, None));
        }
    });
    let p = player.clone();
    now.on_dislike(move || {
        if p.state().track.is_some() {
            feedback(false);
            p.send(Cmd::Dislike(None));
        }
    });
    let p = player.clone();
    let weak = ui.as_weak();
    now.on_format_time(|seconds| now::time(seconds).into());
    now.on_seek(move |track, fraction| {
        let Some(position) = p.seek_fraction(track.as_str(), fraction) else { return };
        if let Some(ui) = weak.upgrade() {
            let now = ui.global::<Now>();
            let duration = now.get_duration();
            if now.get_track_id() == track && duration > 0.0 {
                now.set_progress(position / duration);
                now.set_position_text(now::time(position).into());
            }
        }
        feedback(false);
    });
    let p = player.clone();
    now.on_toggle_repeat(move || {
        feedback(false);
        let next = match p.state().repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        };
        p.send(Cmd::Repeat(next));
    });
    let p = player.clone();
    now.on_toggle_shuffle(move || {
        feedback(false);
        p.send(Cmd::Shuffle(!p.state().shuffle));
    });
    let p = player.clone();
    now.on_track_wave(move || {
        let Some(t) = p.state().track else { return };
        p.send(Cmd::Wave(Source::Seed { station: format!("track:{}", t.id), header: "Моя волна по треку".into(), title: t.title }));
        p.send(Cmd::Resume);
    });
    let p = player.clone();
    now.on_share(move || {
        if let Some(t) = p.state().track {
            sys::share(&track_link(&t));
        }
    });
    let p = player.clone();
    now.on_trailer(move || {
        let (Some(t), Some(api)) = (p.state().track, now::api()) else { return };
        let Some(album) = t.album_id else { return };
        let p = p.clone();
        std::thread::spawn(move || match api.trailer(&format!("albums/{album}")) {
            Ok((title, tracks)) => {
                p.send(Cmd::PlayList { source: Source::List { kind: ListKind::Album, id: album, title }, tracks, start: 0, after: After::Wave(Source::Wave) });
                p.send(Cmd::Resume);
            }
            Err(e) => log(format!("трейлер: {e}")),
        });
    });
    let p = player.clone();
    now.on_play_similar(move |i| {
        let tracks = now::similar();
        if (i as usize) < tracks.len() {
            p.send(Cmd::PlayList {
                source: Source::List { kind: ListKind::Tracks, id: String::new(), title: "Похожие треки".into() },
                tracks,
                start: i as usize,
                after: After::Wave(Source::Wave),
            });
            p.send(Cmd::Resume);
        }
    });
    let p = player.clone();
    now.on_add_to_playlist(move |i| {
        let (Some(t), Some((uid, list)), Some(api)) = (p.state().track, now::playlist(i as usize), now::api()) else { return };
        std::thread::spawn(move || match api.add_to_playlist(&uid, &list.kind, &[t]) {
            Ok(()) => {
                let _ = slint::invoke_from_event_loop(now::reload_playlists);
            }
            Err(e) => log(format!("добавить в плейлист: {e}")),
        });
    });
    now.on_like_artist(|i| now::toggle_artist_like(i as usize));
    let p = player.clone();
    now.on_open_artist(move |i| {
        if i < 0 {
            pages::open_artists(&p.state().track.map(|t| t.artist_list).unwrap_or_default());
        } else if let Some(id) = now::artist_id(i) {
            pages::open(&format!("artist:{id}"));
        }
    });
    let p = player.clone();
    now.on_open_album(move || {
        if let Some(a) = p.state().track.and_then(|t| t.album_id) {
            pages::open(&format!("album:{a}"));
        }
    });
    let p = player.clone();
    now.on_open_source(move || {
        let Source::List { kind, id, .. } = p.state().source else { return };
        match kind {
            ListKind::Album => pages::open(&format!("album:{id}")),
            ListKind::Playlist => pages::open(&format!("playlist:{id}")),
            ListKind::Artist => pages::open(&format!("artist:{id}")),
            ListKind::Likes => pages::open("likes:"),
            ListKind::Tracks => {}
        }
    });
    now.on_open_playlists(|| pages::open("playlists"));
    let p = player.clone();
    now.on_back_to_wave(move || {
        p.send(Cmd::Wave(Source::Wave));
        p.send(Cmd::Resume);
    });
    let p = player.clone();
    now.on_jump(move |i| p.send(Cmd::Jump(i as usize)));
    let weak = ui.as_weak();
    now.on_set_quality(move |i| {
        let q = [3, 0, 1, 2][i.clamp(0, 3) as usize];
        api::QUALITY.store(q, std::sync::atomic::Ordering::Relaxed);
        let mut c = Config::load();
        c.quality = q;
        c.save();
        if let Some(ui) = weak.upgrade() {
            ui.global::<Now>().set_quality(i);
        }
    });
    let (s, p) = (sleep.clone(), player.clone());
    now.on_start_timer(move |minutes, end_of_track| {
        *s.borrow_mut() = if end_of_track {
            SleepTimer { at: None, after_track: p.state().track.map(|t| t.id) }
        } else {
            SleepTimer { at: Some(Instant::now() + Duration::from_secs(minutes.max(1) as u64 * 60)), after_track: None }
        };
    });
    let s = sleep.clone();
    now.on_stop_timer(move || *s.borrow_mut() = SleepTimer::default());
}

fn quality_index(q: u8) -> i32 {
    match q {
        3 => 0,
        0 => 1,
        1 => 2,
        _ => 3,
    }
}

pub(crate) fn track_link(t: &Track) -> String {
    match &t.album_id {
        Some(a) => format!("https://music.yandex.ru/album/{a}/track/{}", t.id),
        None => format!("https://music.yandex.ru/track/{}", t.id),
    }
}

fn tick_sleep(ui: &App, player: &Player, s: &Shared, sleep: &Rc<RefCell<SleepTimer>>) {
    let mut t = sleep.borrow_mut();
    let now = ui.global::<Now>();
    let left = match (&t.at, &t.after_track) {
        (Some(at), _) => at.saturating_duration_since(Instant::now()).as_secs_f32(),
        (None, Some(id)) if s.track.as_ref().is_some_and(|t| &t.id == id) => (s.duration - s.position).max(0.1),
        (None, Some(_)) => 0.0,
        (None, None) => {
            now.set_timer_on(false);
            return;
        }
    };
    if left <= 0.0 {
        if s.playing {
            player.send(Cmd::PlayPause);
        }
        *t = SleepTimer::default();
    }
    now.set_timer_on(left > 0.0);
    now.set_timer_left(now::time(left.ceil()).into());
}

fn sync(ui: &App, player: &Player, s: &Shared, wave: &Rc<RefCell<Option<wave_gl::Wave>>>, queue: &Rc<RefCell<Vec<String>>>) {
    now::set_uid(&s.uid);
    now::track_changed(s.track.as_ref());
    pages::source_changed(s);
    let now = ui.global::<Now>();
    now.set_track_id(s.track.as_ref().map(|t| t.id.as_str()).unwrap_or("").into());
    now.set_playing(s.playing);
    now.set_loading(s.loading);
    if s.playing {
        ui.set_started(true);
    }
    now.set_liked(s.track.as_ref().is_some_and(|t| player.is_liked(&t.id)));
    now.set_disliked(s.disliked);
    now.set_duration(s.duration);
    now.set_progress(if s.duration > 0.0 { s.position / s.duration } else { 0.0 });
    now.set_position_text(now::time(s.position).into());
    now.set_duration_text(now::time(s.duration).into());
    now.set_lyric(now::lyric_at(s.position));
    now.set_shuffle(s.shuffle);
    now.set_repeat(match s.repeat {
        Repeat::Off => 0,
        Repeat::All => 1,
        Repeat::One => 2,
    });
    let source = match &s.source {
        Source::Wave => "Моя волна",
        Source::Seed { header, .. } => header.as_str(),
        Source::List { title, .. } => title.as_str(),
    };
    now.set_source(source.into());
    let pill = match &s.source {
        Source::Wave => "",
        Source::Seed { title, .. } if !title.is_empty() => title.as_str(),
        Source::Seed { header, .. } => header.as_str(),
        Source::List { title, .. } => title.as_str(),
    };
    now.set_pill(pill.into());
    let status = match &s.status {
        Status::LoggedOut => "",
        Status::Connecting => "Подключаемся…",
        Status::Ready if s.track.is_none() => "Загружаем волну…",
        Status::Ready => "",
        Status::Failed(e) => e.as_str(),
    };
    let status = s.error.as_ref().map(|(e, _)| e.as_str()).unwrap_or(status);
    now.set_status(status.into());

    if !queue.borrow().iter().eq(s.upcoming.iter().map(|t| &t.id)) {
        set_queue(ui, &s.upcoming);
        *queue.borrow_mut() = s.upcoming.iter().map(|t| t.id.clone()).collect();
    }
    if wave.borrow_mut().as_mut().is_some_and(|w| w.set_mood(s.track.as_ref().and_then(|t| t.mood))) {
        ui.window().request_redraw();
    }
}

fn set_queue(ui: &App, tracks: &[Track]) {
    let model = Rc::new(VecModel::from(tracks.iter().map(now::track_row).collect::<Vec<_>>()));
    let px = (52.0 * ui.window().scale_factor()).round() as u32;
    IMAGES.with(|images| {
        for (i, t) in tracks.iter().enumerate() {
            let Some(uri) = &t.cover else { continue };
            let m = model.clone();
            images.get(&api::pic(uri, px), px, move |img| {
                if let Some(mut row) = m.row_data(i) {
                    row.cover = img.clone();
                    m.set_row_data(i, row);
                }
            });
        }
    });
    ui.global::<Now>().set_queue(ModelRc::from(model));
}

fn start_login(ui: &App, player: Player) {
    ui.set_logged_in(false);
    ui.set_login_code("".into());
    ui.set_login_hint("Получаем код…".into());
    ui.set_login_failed(false);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let set = |code: String, hint: String| {
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_login_failed(code.is_empty());
                    ui.set_login_code(code.into());
                    ui.set_login_hint(hint.into());
                }
            });
        };
        let code = match auth::device_code() {
            Ok(c) => c,
            Err(e) => {
                log(format!("вход: {e}"));
                return set(String::new(), "Не удалось получить код. Проверьте подключение и повторите.".into());
            }
        };
        set(code.user_code.clone(), "Откройте ya.ru/device и введите этот код. Можно на этом же телефоне.".into());
        let deadline = std::time::Instant::now() + Duration::from_secs(code.expires_in);
        while std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_secs(code.interval));
            match auth::poll(&code.device_code) {
                auth::Poll::Pending => continue,
                auth::Poll::Failed(e) => {
                    log(format!("подтверждение входа: {e}"));
                    return set(String::new(), "Не удалось подтвердить вход. Запросите новый код.".into());
                }
                auth::Poll::Done(token) => {
                    let mut c = Config::load();
                    c.token = Some(token.access.clone());
                    c.refresh_token = token.refresh;
                    c.token_expires = token.expires_in.map(|s| config::now_secs() + s);
                    c.save();
                    player.send(Cmd::Login(token.access.clone()));
                    let weak = weak.clone();
                    let player = player.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            logged_in(&ui, &token.access, &player);
                        }
                    });
                    return;
                }
            }
        }
        set(String::new(), "Код истёк. Запросите новый.".into());
    });
}

fn set_icons(ui: &App, icons: Icons) {
    ui.set_icons(icons.clone());
    ui.global::<Now>().set_icons(icons);
}

fn load_extra_icons(ui: slint::Weak<App>, mut apk: Option<original::Apk>) {
    std::thread::spawn(move || {
        let mut sprite = None;
        let color = std::collections::HashMap::from([("currentColor", "#fff")]);
        let icons: std::collections::HashMap<_, _> = EXTRA_ICONS.iter().filter_map(|&(name, web_id)| {
            let svg = apk.as_mut().and_then(|apk| apk.icon(name)).or_else(|| {
                let sprite = sprite.get_or_insert_with(|| crate::assets::Sprite::load(&mut crate::assets::Source::open()));
                sprite.as_ref()?.svg(web_id, &color)
            })?;
            Some((name, svg))
        }).collect();
        let _ = ui.upgrade_in_event_loop(move |ui| {
            set_icons(&ui, load_icons(|name| {
                let svg = icons.get(name)?;
                slint::Image::load_from_svg_data(svg.as_bytes()).ok()
            }));
        });
    });
}

const LOGOUT_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 4H6.5A2.5 2.5 0 0 0 4 6.5v11A2.5 2.5 0 0 0 6.5 20H10"/><path d="M15 8l4 4-4 4M19 12H9"/></svg>"##;

const EXTRA_ICONS: &[(&str, &str)] = &[
    ("ic_lightning_16", "lightning_xxs"),
    ("ic_share_new_24", "share_m"),
    ("ui_kit_ic_download_24", "download_xxs"),
    ("ic_timer_24", "history_m"),
    ("ic_listeners_16", "users_xxxs"),
    ("ui_kit_ic_circle_attention_outline_16", "info_xxs"),
    ("ui_kit_ic_add_24", "add_xxs"),
    ("ic_sort_24", "filter_xs"),
    ("ic_trailer_24", "trailer_xs"),
    ("ic_chart_crown_20", "crown_xxs"),
    ("ic_book_24", "note_xs"),
    ("ui_kit_ic_kids_24", "kids_m"),
    ("ic_clip_24", "clip_xxs"),
    ("ic_playlist_24", "playlist_xs"),
    ("ic_album_24", "album_xs"),
    ("ui_kit_ic_open_new_24", "link_xxs"),
];

fn load_icons(mut fallback: impl FnMut(&str) -> Option<slint::Image>) -> Icons {
    let mut icon = |name: &str| fallback(name).unwrap_or_default();
    macro_rules! material {
        ($name:literal) => {
            slint::Image::load_from_svg_data(include_bytes!(concat!("../../icons/material/", $name, ".svg"))).unwrap_or_default()
        };
    }
    Icons {
        logo: material!("wave"),
        search: material!("search"),
        play: material!("play"),
        pause: material!("pause"),
        like: material!("like"),
        liked: material!("liked"),
        tab_wave: material!("wave"),
        tab_home: material!("trends"),
        tab_concerts: material!("concerts"),
        tab_collection: material!("collection"),
        chevron_down: material!("down"),
        queue: material!("queue"),
        share: icon("ic_share_new_24"),
        more: material!("more"),
        dislike: material!("dislike"),
        repeat: material!("repeat"),
        repeat_one: material!("repeat-one"),
        shuffle: material!("shuffle"),
        shuffle_on: material!("shuffle"),
        lyrics: material!("lyrics"),
        download: icon("ui_kit_ic_download_24"),
        timer: icon("ic_timer_24"),
        sound: material!("sound-settings"),
        listeners: icon("ic_listeners_16"),
        explicit: icon("ui_kit_ic_circle_attention_outline_16"),
        info: icon("ui_kit_ic_circle_attention_outline_16"),
        add: icon("ui_kit_ic_add_24"),
        fullscreen: material!("fullscreen"),
        arrow_right: material!("forward"),
        check: material!("check"),
        sort: icon("ic_sort_24"),
        text: material!("lyrics"),
        trailer: icon("ic_trailer_24"),
        play_small: material!("play"),
        chart: icon("ic_chart_crown_20"),
        book: icon("ic_book_24"),
        kids: icon("ui_kit_ic_kids_24"),
        podcast: material!("podcasts"),
        clip: icon("ic_clip_24"),
        best: icon("ic_lightning_16"),
        playlist: icon("ic_playlist_24"),
        album: icon("ic_album_24"),
        profile: material!("account"),
        logout: slint::Image::load_from_svg_data(LOGOUT_ICON.as_bytes()).unwrap_or_default(),
        open: icon("ui_kit_ic_open_new_24"),
    }
}

fn install_wave(ui: &App, fragment: String, wave: Rc<RefCell<Option<wave_gl::Wave>>>) {
    let weak = ui.as_weak();
    let res = ui.window().set_rendering_notifier(move |state, api| match state {
        slint::RenderingState::RenderingSetup => {
            let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
                log("волна: рендерер не на OpenGL");
                return;
            };
            let gl = unsafe { glow::Context::from_loader_function_cstr(|name| get_proc_address(name)) };
            match unsafe { wave_gl::Wave::new(gl, &fragment) } {
                Ok(w) => *wave.borrow_mut() = Some(w),
                Err(e) => log(format!("волна: {e}")),
            }
        }
        slint::RenderingState::BeforeRendering => {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(w) = wave.borrow_mut().as_mut() {
                if !ui.get_wave_moving() {
                    w.suspend();
                    return;
                }
                let size = ui.window().size();
                let shift = (ui.get_wave_shift() * ui.window().scale_factor()).round() as i32;
                unsafe { w.draw(size.width, size.height, shift) };
                ui.window().request_redraw();
            }
        }
        slint::RenderingState::RenderingTeardown => *wave.borrow_mut() = None,
        _ => {}
    });
    if let Err(e) = res {
        log(format!("волна: {e:?}"));
    }
}
