
use crate::ahead::Ahead;
use crate::api::{Account, Api, Batch, Res, StreamUrl, Track, WaveSession, WAVE};
use crate::config::log;
use crate::eq::{Eq, EqParams};
use crate::fade::{Fade, FadeOut};
use crate::output::Output;
use crate::decode::Decoded;
use crate::stream::Buf;
use rodio::{Sink, Source as _};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Default, Debug)]
pub enum Status {
    #[default]
    LoggedOut,
    Connecting,
    Ready,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ListKind {
    Playlist,
    Album,
    Artist,
    Likes,
    Tracks,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub enum Source {
    #[default]
    Wave,
    Seed { station: String, header: String, title: String },
    List { kind: ListKind, id: String, title: String },
}

impl Source {
    pub fn station(&self) -> Option<&str> {
        match self {
            Source::Wave => Some(WAVE),
            Source::Seed { station, .. } => Some(station),
            Source::List { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum After {
    Loop,
    Wave(Source),
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

#[derive(Clone, Default)]
pub struct Shared {
    pub status: Status,
    pub uid: String,
    pub login: String,
    pub has_plus: bool,
    pub track: Option<Track>,
    pub source: Source,
    pub upcoming: Vec<Track>,
    pub queue_loading: bool,
    pub playing: bool,
    #[cfg(target_os = "android")]
    pub media_focus_request: Option<i64>,
    pub likes_revision: i32,
    pub disliked: bool,
    pub loading: bool,
    pub position: f32,
    track_generation: u64,
    seek_request: u64,
    pub duration: f32,
    pub volume: f32,
    pub repeat: Repeat,
    pub shuffle: bool,
    pub error: Option<(String, Instant)>,
    pub resumed: bool,
    pub resume_pending: bool,
    pub format: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Loudness {
    Square,
    Decibels,
}

pub enum Cmd {
    #[cfg(windows)]
    Guest(Api),
    Login(String),
    Logout,
    PlayPause,
    #[cfg(any(target_os = "android", test))]
    Play,
    #[cfg(any(target_os = "android", test))]
    Pause,
    #[cfg(any(target_os = "android", test))]
    MediaFocus(i64, FocusEvent),
    Resume,
    Next,
    Prev,
    Seek(f32),
    Volume(f32),
    Loudness(Loudness),
    LikeTrack(Track, Option<LikeCompleted>),
    Dislike(Option<LikeCompleted>),
    DislikeTrack(Track, Option<LikeCompleted>),
    Wave(Source),
    TuneWave(Vec<String>),
    PlayList { source: Source, tracks: Vec<Track>, start: usize, after: After },
    Jump(usize),
    Repeat(Repeat),
    Shuffle(bool),
    Enqueue { tracks: Vec<Track>, next: bool },
    AllowExplicit(bool),
    Crossfade(Duration),
    Leave(Sender<()>),
}

#[cfg(any(target_os = "android", test))]
pub enum FocusEvent {
    Granted,
    Interrupted,
    Lost,
}

#[cfg(any(target_os = "android", test))]
struct MediaFocus {
    id: i64,
    granted: bool,
}

#[cfg(any(target_os = "android", test))]
#[derive(Default)]
struct AndroidFocus {
    last_id: i64,
    current: Option<MediaFocus>,
}

enum Msg {
    Cmd(Cmd),
    Seek { seconds: f32, track_generation: u64, request: u64 },
    Account(u64, Res<Account>),
    Likes(String, Res<Vec<String>>),
    Dislikes(String, Res<Vec<String>>),
    ReactionFinished { uid: String, id: String, seq: u64, kind: Reaction, remove: bool, result: Res<()> },
    Batch { res: Res<Batch>, replace: bool, gen: u64 },
    Audio { gen: u64, res: Res<Audio> },
    Prefetch { request: u64, key: PrefetchKey, res: Res<Audio> },
    Resume(u64, Res<Option<Resume>>),
}

type Notify = Arc<dyn Fn() + Send + Sync>;
type LikeCompleted = Box<dyn FnOnce(&Track, bool, &Res<()>) + Send>;
type Job = Box<dyn FnOnce() + Send>;
pub type Likes = Arc<Mutex<HashSet<String>>>;

#[derive(Clone)]
pub struct Player {
    tx: Sender<Msg>,
    shared: Arc<Mutex<Shared>>,
    likes: Likes,
    dislikes: Likes,
    pub eq: Arc<EqParams>,
}

impl Player {
    pub fn spawn(notify: Notify) -> Player {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared { volume: 0.6, ..Default::default() }));
        let likes: Likes = Default::default();
        let eq: Arc<EqParams> = Default::default();
        let dislikes: Likes = Default::default();
        let p = Player { tx: tx.clone(), shared: shared.clone(), likes: likes.clone(), dislikes: dislikes.clone(), eq: eq.clone() };
        thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                let mut engine = Engine::new(tx, shared, likes, notify, eq);
                engine.dislikes = dislikes;
                engine.run(rx)
            })
            .expect("audio thread");
        p
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(Msg::Cmd(c));
    }

    pub fn leave(&self) {
        let (done, wait) = mpsc::channel();
        self.send(Cmd::Leave(done));
        let _ = wait.recv_timeout(Duration::from_secs(3));
    }

    pub fn seek(&self, seconds: f32) -> Option<f32> {
        let mut s = self.shared.lock().unwrap();
        self.queue_seek(&mut s, seconds)
    }

    #[cfg(any(target_os = "android", test))]
    pub fn seek_fraction(&self, expected_track_id: &str, fraction: f32) -> Option<f32> {
        let mut s = self.shared.lock().unwrap();
        if !fraction.is_finite() || s.track.as_ref()?.id != expected_track_id {
            return None;
        }
        let seconds = fraction.clamp(0.0, 1.0) * s.duration;
        self.queue_seek(&mut s, seconds)
    }

    fn queue_seek(&self, s: &mut Shared, seconds: f32) -> Option<f32> {
        if !seconds.is_finite() || s.loading || s.track.is_none() || s.duration <= 0.0 {
            return None;
        }
        let seconds = seconds.clamp(0.0, s.duration);
        let request = s.seek_request.wrapping_add(1);
        self.tx.send(Msg::Seek { seconds, track_generation: s.track_generation, request }).ok()?;
        s.seek_request = request;
        s.position = seconds;
        Some(seconds)
    }

    pub fn state(&self) -> Shared {
        self.shared.lock().unwrap().clone()
    }

    pub fn is_liked(&self, id: &str) -> bool {
        self.likes.lock().unwrap().contains(id)
    }

    pub fn is_disliked(&self, id: &str) -> bool {
        self.dislikes.lock().unwrap().contains(id)
    }

}

const WAVE_SESSION_TTL: u64 = 9 * 3600;
const WAVE_REFILL_THRESHOLD: usize = 2;

const WAVE_FROM: &str = "desktop-wave_landing_screen-my_wave-radio-default";

struct WaveState {
    uid: String,
    session: String,
    last: String,
    at: u64,
}

fn load_wave_state() -> Option<WaveState> {
    let text = std::fs::read_to_string(crate::config::dir().join("wave.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let str_at = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    Some(WaveState {
        uid: str_at("uid"),
        session: str_at("session"),
        last: str_at("last"),
        at: v.get("at").and_then(|x| x.as_u64()).unwrap_or(0),
    })
}

#[derive(Clone)]
struct PlayContext {
    from: String,
    context: &'static str,
    item: Option<String>,
    playlist: Option<String>,
    session: String,
}

struct Listen {
    track: Track,
    ctx: PlayContext,
    play_id: String,
    add_time: String,
    start: String,
    played: f64,
    since: Option<Instant>,
    pause: bool,
    seek: bool,
    repeated: bool,
}

impl Listen {
    fn played(&self) -> f64 {
        self.played + self.since.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0)
    }

    fn stop(&mut self) {
        if let Some(s) = self.since.take() {
            self.played += s.elapsed().as_secs_f64();
        }
    }

    fn go(&mut self) {
        self.since.get_or_insert_with(Instant::now);
    }
}

fn random_u128() -> u128 {
    use sha2::{Digest, Sha256};
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let h = Sha256::digest(format!("{t}:{n}:{}", std::process::id()));
    u128::from_le_bytes(h[..16].try_into().unwrap())
}

fn uuid4() -> String {
    let mut b = random_u128().to_be_bytes();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

#[derive(Clone, PartialEq, Eq)]
struct PrefetchKey {
    id: String,
    quality: u8,
}

impl PrefetchKey {
    fn current(id: &str) -> Self {
        Self { id: id.to_owned(), quality: crate::api::QUALITY.load(std::sync::atomic::Ordering::Relaxed) }
    }

    fn matches(&self, id: &str) -> bool {
        self.id == id && self.quality == crate::api::QUALITY.load(std::sync::atomic::Ordering::Relaxed)
    }
}

type Audio = (Arc<Buf>, Decoded, String);

#[cfg(windows)]
fn default_output_name() -> Option<String> {
    use rodio::cpal::traits::HostTrait;
    use rodio::DeviceTrait;
    rodio::cpal::default_host().default_output_device()?.name().ok()
}

#[cfg(windows)]
fn open_surround() -> Option<Output> {
    use rodio::cpal::traits::HostTrait;
    use rodio::cpal::SampleFormat;
    use rodio::DeviceTrait;
    let dev = rodio::cpal::default_host().default_output_device()?;
    let def = dev.default_output_config().ok()?;
    if def.channels() <= 2 || def.sample_format() == SampleFormat::I32 {
        return None;
    }
    let rate = def.sample_rate();
    let cfg = dev
        .supported_output_configs()
        .ok()?
        .find(|c| c.sample_format() == SampleFormat::I32 && c.channels() == def.channels() && c.min_sample_rate() <= rate && rate <= c.max_sample_rate())?
        .with_sample_rate(rate);
    let out = Output::open_with(&dev, cfg).ok()?;
    log(format!("аудиовыход: {} каналов, i32", def.channels()));
    Some(out)
}

fn open_output() -> Result<Output, rodio::StreamError> {
    use rodio::cpal::traits::HostTrait;
    #[cfg(windows)]
    if let Some(out) = open_surround() {
        return Ok(out);
    }
    let dev = rodio::cpal::default_host().default_output_device().ok_or(rodio::StreamError::NoDevice)?;
    Output::open(&dev)
}

const NO_OUTPUT: &str = "Не найдено аудиоустройство";

const YNISON_EVERY: Duration = Duration::from_secs(60);

const STALL_LIMIT: Duration = Duration::from_secs(3);

const BROKEN_AGAIN: Duration = Duration::from_secs(30);

fn account_retry_delay(attempt: u32) -> Duration {
    const STEPS: [u64; 5] = [2, 5, 10, 20, 30];
    Duration::from_secs(STEPS.get(attempt.saturating_sub(1) as usize).copied().unwrap_or(60))
}

fn load_track(api: &Api, t: &Track, quality: u8, prefetch: bool) -> Res<Audio> {
    let link = api.stream_url(&t.id, quality)?;
    if prefetch || !link.expects_flac() {
        return open_track(api, t, link, prefetch);
    }
    open_track(api, t, link, prefetch).or_else(|e| {
        log(format!("трек {}: FLAC не открылся ({e}), играет mp3", t.id));
        open_track(api, t, api.mp3_url(&t.id, quality)?, prefetch)
    })
}

fn open_track(api: &Api, t: &Track, link: StreamUrl, prefetch: bool) -> Res<Audio> {
    let expect_flac = link.expects_flac();
    let (first, format) = (api.open_from(&link.url, 0)?, link.format.clone());
    let hint = link.preview_duration(first.content_length()).map(|duration| {
        if t.duration_ms > 0 { duration.min(Duration::from_millis(t.duration_ms)) } else { duration }
    });
    let (again, id) = (api.clone(), t.id.clone());
    let buf = Buf::download(first, prefetch, move |from| again.open_from(&again.stream_again(&id, &link)?, from))?;
    let dec = Decoded::open_stream(buf.reader(), expect_flac).map_err(|e| format!("не удалось декодировать: {e}"))?;
    Ok((buf, dec.with_duration_hint(hint), format))
}

struct Resume {
    source: Source,
    tracks: Vec<Track>,
    index: usize,
    position: f32,
}

fn fetch_resume(api: &Api) -> Res<Option<Resume>> {
    let p = crate::ynison::playing(api.token(), &crate::ynison::device_id())?;
    let Some(current) = p.track_id() else { return Ok(None) };
    let ids = if p.entity_type == "RADIO" { vec![current.to_string()] } else { p.track_ids.clone() };
    let tracks = api.tracks(&ids)?;
    let Some(index) = tracks.iter().position(|t| t.id == current) else { return Ok(None) };
    let track = &tracks[index];
    let artist = |id: &str| track.artist_list.iter().find(|a| a.id == id).map(|a| a.name.clone()).unwrap_or_default();
    let album = |id: &str| if track.album_id.as_deref() == Some(id) { track.album_title.clone() } else { String::new() };
    let entity = p.entity_id.clone();
    let source = match p.entity_type.as_str() {
        "RADIO" if entity == WAVE => Source::Wave,
        "RADIO" => {
            let (kind, id) = entity.split_once(':').unwrap_or((entity.as_str(), ""));
            let (header, title) = match kind {
                "artist" => ("Моя волна по исполнителю", artist(id)),
                "album" => ("Моя волна по альбому", album(id)),
                "track" if id == track.id => ("Моя волна по треку", track.title.clone()),
                "track" => ("Моя волна по треку", String::new()),
                "playlist" => ("Моя волна по плейлисту", String::new()),
                _ => ("Моя волна", String::new()),
            };
            let (header, title) = match title.is_empty().then(|| api.wave_title(&entity)).flatten() {
                Some((desc, name)) => (if desc.is_empty() { header.to_string() } else { desc }, name),
                None => (header.to_string(), title),
            };
            Source::Seed { station: entity.clone(), header, title }
        }
        "PLAYLIST" => Source::List { kind: ListKind::Playlist, title: String::new(), id: entity },
        "ALBUM" => Source::List { kind: ListKind::Album, title: album(&entity), id: entity },
        "ARTIST" => Source::List { kind: ListKind::Artist, title: artist(&entity), id: entity },
        _ => Source::List { kind: ListKind::Tracks, id: String::new(), title: String::new() },
    };
    Ok(Some(Resume { source, tracks, index, position: p.progress_ms as f32 / 1000.0 }))
}

pub fn shuffle<T>(v: &mut [T]) {
    let mut x = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1)
        | 1;
    for i in (1..v.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.swap(i, (x % (i as u64 + 1)) as usize);
    }
}

enum End {
    Finished,
    Skip,
    Dislike,
    Restart,
}

struct ListPlay {
    deferred: VecDeque<Track>,
    all: Vec<Track>,
    after: After,
}

struct Engine {
    tx: Sender<Msg>,
    bg: Sender<Job>,
    shared: Arc<Mutex<Shared>>,
    likes: Likes,
    reaction_writes: HashMap<String, ReactionWrite>,
    reaction_seq: u64,
    dislikes: Likes,
    notify: Notify,
    eq: Arc<EqParams>,
    audio: Option<(Output, Sink)>,
    fade_out: Arc<FadeOut>,
    fading: Option<Sink>,
    crossfade: Duration,
    fade_in: Duration,
    #[cfg(windows)]
    out_name: Option<String>,
    #[cfg(windows)]
    out_checked: Instant,
    broke_at: Option<Instant>,
    held_pos: Option<f32>,
    stall: (f32, Instant),
    api: Option<Api>,
    account_generation: u64,
    uid: String,
    source: Source,
    list: Option<ListPlay>,
    queue: VecDeque<Track>,
    history: Vec<Track>,
    current: Option<Track>,
    current_buf: Option<Arc<Buf>>,
    batch_id: String,
    session: String,
    radio_started_pending: bool,
    deferred: Vec<serde_json::Value>,
    played_station: String,
    wave_restored: bool,
    clone_pending: bool,
    restore_last: Option<String>,
    tune: Option<Vec<String>>,
    resume_at: Option<(String, f32)>,
    ynison_due: Option<Instant>,
    ynison_at: Instant,
    listen: Option<Listen>,
    fetching: bool,
    batch_gen: u64,
    retry_at: Option<Instant>,
    account_retry: Option<(Instant, u32)>,
    gen: u64,
    loaded: bool,
    paused: bool,
    #[cfg(any(target_os = "android", test))]
    android_focus: Option<AndroidFocus>,
    volume: f32,
    loudness: Loudness,
    repeat: Repeat,
    shuffle: bool,
    prefetch: Option<(PrefetchKey, Audio)>,
    prefetching: Option<PrefetchKey>,
    prefetch_failed: Option<(u64, PrefetchKey)>,
    prefetch_request: u64,
    errors_in_row: u32,
    was_playing: bool,
    handled_seek: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reaction { Like, Dislike }

impl Reaction {
    fn applied(self, saved: Option<Self>, remove: bool) -> Option<Self> {
        if remove { saved.filter(|old| *old != self) } else { Some(self) }
    }
}

struct ReactionWrite {
    first: u64,
    latest: u64,
    saved: Option<Reaction>,
    confirmed: bool,
}

impl Engine {
    fn new(tx: Sender<Msg>, shared: Arc<Mutex<Shared>>, likes: Likes, notify: Notify, eq: Arc<EqParams>) -> Self {
        let (bg, bg_rx) = mpsc::channel::<Job>();
        thread::Builder::new()
            .name("bg".into())
            .spawn(move || {
                for job in bg_rx {
                    job();
                }
            })
            .expect("bg thread");
        Engine {
            tx,
            bg,
            shared,
            likes,
            reaction_writes: HashMap::new(),
            reaction_seq: 0,
            dislikes: Default::default(),
            notify,
            eq,
            audio: None,
            #[cfg(windows)]
            out_name: None,
            #[cfg(windows)]
            out_checked: Instant::now(),
            broke_at: None,
            held_pos: None,
            stall: (0.0, Instant::now()),
            api: None,
            account_generation: 0,
            uid: String::new(),
            source: Source::Wave,
            list: None,
            queue: VecDeque::new(),
            history: Vec::new(),
            current: None,
            current_buf: None,
            batch_id: String::new(),
            session: String::new(),
            radio_started_pending: false,
            deferred: Vec::new(),
            played_station: String::new(),
            wave_restored: false,
            clone_pending: false,
            tune: None,
            resume_at: None,
            ynison_due: None,
            ynison_at: Instant::now(),
            restore_last: None,
            listen: None,
            fetching: false,
            batch_gen: 0,
            retry_at: None,
            account_retry: None,
            gen: 0,
            loaded: false,
            paused: true,
            #[cfg(target_os = "android")]
            android_focus: Some(AndroidFocus::default()),
            #[cfg(all(test, not(target_os = "android")))]
            android_focus: None,
            volume: 0.6,
            loudness: Loudness::Square,
            repeat: Repeat::Off,
            shuffle: false,
            prefetch: None,
            prefetching: None,
            prefetch_failed: None,
            prefetch_request: 0,
            errors_in_row: 0,
            was_playing: false,
            handled_seek: 0,
            fade_out: Arc::default(),
            fading: None,
            crossfade: Duration::ZERO,
            fade_in: Duration::ZERO,
        }
    }

    fn run(mut self, rx: Receiver<Msg>) {
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(msg) => {
                    self.handle(msg);
                    self.sync();
                    (self.notify)();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.tick();
        }
    }


    fn sh(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap()
    }

    fn sink(&self) -> Option<&Sink> {
        self.audio.as_ref().map(|(_, s)| s)
    }

    fn ensure_audio(&mut self) -> bool {
        if self.audio.is_none() {
            match open_output() {
                Ok(out) => {
                    let sink = out.sink();
                    self.audio = Some((out, sink));
                    #[cfg(windows)]
                    {
                        self.out_name = default_output_name();
                    }
                }
                Err(e) => log(format!("audio device: {e}")),
            }
        }
        self.audio.is_some()
    }

    fn gain(&self) -> f32 {
        let v = self.volume;
        match self.loudness {
            Loudness::Square => v * v,
            Loudness::Decibels if v <= 0.0 => 0.0,
            Loudness::Decibels => 10f32.powf((v - 1.0) * 50.0 / 20.0),
        }
    }

    fn apply_volume(&self) {
        let gain = self.gain();
        for s in self.sink().into_iter().chain(&self.fading) {
            s.set_volume(gain);
        }
    }

    fn source(&mut self, src: Decoded, fade_in: Duration) -> impl rodio::Source<Item = f32> + Send + 'static {
        self.fade_out = Arc::default();
        let rate = self.audio.as_ref().map_or_else(|| src.sample_rate(), |(out, _)| out.sample_rate());
        let eq = Eq::new(src, self.eq.clone());
        Fade::new(Ahead::new(eq, rate), fade_in, self.fade_out.clone())
    }

    fn crossfade_due(&self) -> bool {
        if self.crossfade.is_zero() || !self.loaded || self.playback_blocked() || self.fading.is_some() || self.repeat == Repeat::One {
            return false;
        }
        if self.current_buf.as_ref().is_some_and(|buf| !buf.done() || buf.error().is_some()) {
            return false;
        }
        let next_ready = match (self.queue.front(), &self.prefetch) {
            (Some(next), Some((key, _))) => key.matches(&next.id),
            _ => false,
        };
        let fade = self.crossfade.as_secs_f32();
        let duration = self.sh().duration;
        next_ready && duration > 3.0 * fade && duration - self.pos() <= fade
    }

    fn start_crossfade(&mut self) {
        let Some((out, sink)) = &mut self.audio else { return };
        let old = std::mem::replace(sink, out.sink());
        self.fade_out.start(self.crossfade);
        self.fade_in = self.crossfade;
        self.advance(End::Finished);
        self.fading = Some(old);
    }

    fn pos(&self) -> f32 {
        match self.sink() {
            Some(s) => s.get_pos().as_secs_f32(),
            None => self.held_pos.unwrap_or(0.0),
        }
    }

    #[cfg(windows)]
    fn check_output(&mut self) {
        if self.audio.is_none() || self.out_checked.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.out_checked = Instant::now();
        let now = default_output_name();
        if now == self.out_name {
            return;
        }
        log(format!("аудиовыход: {} → {}", self.out_name.as_deref().unwrap_or("нет"), now.as_deref().unwrap_or("нет")));
        let pos = self.pos();
        self.reopen_output(pos, now.is_some());
    }

    fn check_stall(&mut self) {
        let pos = self.pos();
        let playing = self.loaded
            && !self.playback_blocked()
            && self.current_buf.as_ref().is_some_and(|b| b.done())
            && self.sink().is_some_and(|s| !s.empty());
        if !playing || pos != self.stall.0 {
            self.stall = (pos, Instant::now());
            return;
        }
        if self.stall.1.elapsed() < STALL_LIMIT {
            return;
        }
        log(format!("звук встал на {pos:.1} с, выход переоткрывается"));
        self.stall = (pos, Instant::now());
        self.reopen_output(pos, true);
    }

    fn check_broken(&mut self) {
        if !self.audio.as_ref().is_some_and(|(out, _)| out.broken()) {
            return;
        }
        let again = self.broke_at.is_some_and(|at| at.elapsed() < BROKEN_AGAIN);
        self.broke_at = Some(Instant::now());
        let pos = self.pos();
        log(if again { "выход сломался снова, пауза до Play" } else { "выход сломался, переоткрывается" });
        self.reopen_output(pos, !again);
    }

    fn reopen_output(&mut self, pos: f32, available: bool) {
        self.audio = None;
        self.fading = None;
        #[cfg(windows)]
        {
            self.out_name = None;
        }
        if !self.loaded {
            return;
        }
        if !available || !self.restore_at(pos) {
            self.held_pos = Some(pos);
            if !self.paused {
                self.paused = true;
                if let Some(l) = &mut self.listen {
                    l.stop();
                    l.pause = true;
                }
            }
            self.sync();
            (self.notify)();
        }
    }

    fn restore_at(&mut self, pos: f32) -> bool {
        let Some(buf) = self.current_buf.clone() else { return false };
        if !self.ensure_audio() {
            return false;
        }
        let Ok(src) = Decoded::open(buf.reader()) else { return false };
        let src = self.source(src, Duration::ZERO);
        let (vol, paused) = (self.gain(), self.playback_blocked());
        let Some(sink) = self.sink() else { return false };
        sink.pause();
        sink.set_volume(vol);
        sink.append(src);
        if let Err(e) = sink.try_seek(Duration::from_secs_f32(pos)) {
            log(format!("seek: {e:?}"));
        }
        if !paused {
            sink.play();
        }
        self.held_pos = None;
        true
    }

    fn error(&self, e: impl Into<String>) {
        let e = e.into();
        log(format!("error: {e}"));
        self.sh().error = Some((e, Instant::now()));
        (self.notify)();
    }

    fn feedback(&mut self, kind: &'static str, track: Option<&Track>, played: Option<f64>) {
        self.send_feedback(kind, track, played, true);
    }

    fn rotor_from(&self) -> String {
        match &self.source {
            Source::Seed { station, .. } => format!("desktop-radio-{}-default", station.replace(':', "-")),
            _ => WAVE_FROM.to_string(),
        }
    }

    fn send_feedback(&mut self, kind: &'static str, track: Option<&Track>, played: Option<f64>, defer: bool) {
        if self.guest() { return; }
        let Some(station) = self.source.station().map(String::from) else { return };
        let Some(api) = self.api.clone() else { return };
        if self.session.is_empty() && kind == "radioStarted" {
            self.radio_started_pending = true;
            return;
        }
        let batch = track
            .map(|t| t.batch_id.clone())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| self.batch_id.clone());
        let length = track
            .filter(|t| kind == "trackFinished" && t.duration_ms > 0)
            .map(|t| t.duration_ms as f64 / 1000.0);
        let track = track.map(|t| t.full_id());
        let session = self.session.clone();
        let from = self.rotor_from();
        if session.is_empty() {
            let _ = self.bg.send(Box::new(move || {
                if let Err(e) = api.feedback(&station, kind, track.as_deref(), played, &batch, &from) {
                    log(format!("feedback {kind}: {e}"));
                }
            }));
            return;
        }
        let body = crate::api::session_event(kind, track.as_deref(), played, length, &batch, &from);
        if defer && matches!(kind, "skip" | "dislike" | "trackFinished") {
            self.deferred.push(body);
            return;
        }
        let _ = self.bg.send(Box::new(move || {
            if let Err(e) = api.session_feedback(&session, &body) {
                log(format!("feedback {kind}: {e}"));
            }
        }));
    }

    fn flush_feedback(&mut self) {
        if self.deferred.is_empty() {
            return;
        }
        let list = std::mem::take(&mut self.deferred);
        let (Some(api), false) = (self.api.clone(), self.session.is_empty()) else { return };
        let session = self.session.clone();
        let _ = self.bg.send(Box::new(move || {
            for body in list {
                if let Err(e) = api.session_feedback(&session, &body) {
                    log(format!("feedback: {e}"));
                }
            }
        }));
    }

    fn play_context(&self) -> PlayContext {
        let radio = |from: String, item: &str| PlayContext {
            from,
            context: "radio",
            item: Some(item.to_string()),
            playlist: None,
            session: self.session.clone(),
        };
        let list = |from: &str, context: &'static str, item: Option<String>, playlist: Option<String>| PlayContext {
            from: from.to_string(),
            context,
            item,
            playlist,
            session: String::new(),
        };
        match &self.source {
            Source::Wave => radio(WAVE_FROM.to_string(), WAVE),
            Source::Seed { station, .. } => radio(self.rotor_from(), station),
            Source::List { kind, id, .. } => match kind {
                ListKind::Album => list("desktop-album-album-default", "album", Some(id.clone()), None),
                ListKind::Artist => list("desktop-artist-artist-default", "artist", Some(id.clone()), None),
                ListKind::Playlist => list("desktop-playlist-playlist-default", "playlist", Some(id.clone()), Some(id.clone())),
                ListKind::Likes => {
                    let likes = format!("{}:3", self.uid);
                    list("desktop-playlist-playlist-default", "playlist", Some(likes.clone()), Some(likes))
                }
                ListKind::Tracks if id == "search" => list("desktop-search-search-default", "search", None, None),
                ListKind::Tracks => list("desktop-other-other-default", "other", None, None),
            },
        }
    }

    fn begin_listen(&mut self, track: &Track, repeated: bool) {
        let ctx = self.play_context();
        let radio = ctx.context == "radio";
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        self.listen = Some(Listen {
            track: track.clone(),
            ctx,
            play_id: uuid4(),
            add_time: format!("{:016}-{}", random_u128() % 10_000_000_000_000_000, ms.div_ceil(1000)),
            start: crate::api::iso_now(),
            played: 0.0,
            since: (self.loaded && !self.playback_blocked()).then(Instant::now),
            pause: false,
            seek: radio,
            repeated,
        });
    }

    fn end_current(&mut self, fb: Option<&'static str>, defer: bool, reason: &'static str) {
        let Some(mut l) = self.listen.take() else { return };
        l.stop();
        let len = l.track.duration_ms as f64 / 1000.0;
        let near = |x: f64| if (len - x).abs() < 0.5 { len } else { round3(x) };
        let played = near(l.played());
        let end = if reason == "finish" { len } else { near(self.pos() as f64) };
        if let Some(kind) = fb {
            let t = l.track.clone();
            self.send_feedback(kind, Some(&t), Some(played), defer);
        }
        let (Some(api), false) = (self.api.clone(), self.uid.is_empty()) else { return };
        let t = &l.track;
        let mut play = serde_json::json!({
            "playId": l.play_id,
            "from": l.ctx.from,
            "totalPlayedSeconds": played,
            "endPositionSeconds": end,
            "trackLengthSeconds": len,
            "timestamp": crate::api::iso_now(),
            "context": l.ctx.context,
            "contextItem": l.ctx.item,
            "addTracksToPlayerTime": l.add_time,
            "fromCache": false,
            "isRestored": false,
            "audioAuto": "none",
            "audioOutputName": "Динамик",
            "audioOutputType": "Speaker",
            "trackId": t.id,
            "seek": l.seek,
            "pause": l.pause,
            "startTimestamp": l.start,
            "maxPlayerStage": "play",
            "isRepeated": l.repeated,
            "changeReason": reason,
            "isLivePlayableIndex": l.ctx.context == "radio",
        });
        if let Some(a) = &t.album_id {
            play["albumId"] = a.clone().into();
        }
        if let Some(p) = &l.ctx.playlist {
            play["playlistId"] = p.clone().into();
        }
        if l.ctx.context == "radio" {
            let batch = if t.batch_id.is_empty() { self.batch_id.clone() } else { t.batch_id.clone() };
            play["radioSessionId"] = l.ctx.session.clone().into();
            play["batchId"] = batch.into();
            play["isFromAutoflow"] = false.into();
            play["isFromPumpkin"] = false.into();
        }
        let uid = self.uid.clone();
        let _ = self.bg.send(Box::new(move || {
            if let Err(e) = api.plays(&uid, &play) {
                log(format!("plays: {e}"));
            }
        }));
    }

    fn rotor_queue(&self) -> Vec<String> {
        let mut q: Vec<String> = self.history.last().filter(|t| !t.batch_id.is_empty()).map(|t| t.full_id()).into_iter().collect();
        if let Some(c) = &self.current {
            q.push(c.full_id());
        }
        q
    }

    fn stop_audio(&mut self) {
        if let Some(s) = self.sink() {
            s.clear();
        }
        self.fading = None;
        self.loaded = false;
        self.held_pos = None;
    }

    fn clear_queue(&mut self) {
        self.flush_feedback();
        self.queue.clear();
        self.prefetch = None;
        self.prefetching = None;
        self.fetching = false;
        self.batch_gen += 1;
        self.retry_at = None;
        self.batch_id.clear();
        self.session.clear();
    }

    fn reset(&mut self) {
        self.stop_audio();
        self.gen += 1;
        self.clear_queue();
        self.history.clear();
        self.listen = None;
        self.played_station.clear();
        self.wave_restored = false;
        self.clone_pending = false;
        self.restore_last = None;
        self.current = None;
        self.current_buf = None;
        self.list = None;
        self.source = Source::Wave;
        let mut s = self.sh();
        s.track = None;
        s.source = Source::Wave;
        s.loading = false;
    }

    fn reset_account(&mut self, status: Status) {
        self.account_generation = self.account_generation.wrapping_add(1);
        self.account_retry = None;
        self.reset();
        self.api = None;
        self.uid.clear();
        self.paused = true;
        self.resume_at = None;
        self.tune = None;
        self.ynison_due = None;
        self.reaction_writes.clear();
        self.likes.lock().unwrap().clear();
        self.dislikes.lock().unwrap().clear();
        self.likes_changed();
        let mut s = self.sh();
        s.status = status;
        s.resume_pending = false;
        s.resumed = false;
        s.error = None;
        s.login.clear();
        s.uid.clear();
        s.has_plus = false;
        s.disliked = false;
    }

    fn check_account(&self, api: Api) {
        let generation = self.account_generation;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Msg::Account(generation, api.account()));
        });
    }

    fn set_source(&mut self, src: Source) {
        if src.station().is_some() && self.repeat == Repeat::All {
            self.repeat = Repeat::Off;
        }
        self.source = src.clone();
        self.sh().source = src;
    }

    fn sync(&mut self) {
        #[cfg(any(target_os = "android", test))]
        self.refresh_media_focus();
        let playing = self.loaded && !self.playback_blocked() && self.sink().map(|s| !s.is_paused()).unwrap_or(false);
        let pos = if self.loaded { self.pos() } else { 0.0 };
        let upcoming: Vec<Track> = self.queue.iter().take(30).cloned().collect();
        let mut s = self.shared.lock().unwrap();
        s.playing = playing;
        #[cfg(target_os = "android")]
        {
            s.media_focus_request = self.android_focus.as_ref().and_then(|state| state.current.as_ref()).map(|focus| focus.id);
        }
        if s.seek_request == self.handled_seek || s.track.is_none() {
            s.position = pos;
        }
        s.volume = self.volume;
        s.repeat = self.repeat;
        s.shuffle = self.shuffle;
        s.upcoming = upcoming;
        s.queue_loading = self.fetching || self.retry_at.is_some();
    }


    fn tick(&mut self) {
        #[cfg(windows)]
        self.check_output();
        self.check_broken();
        self.check_stall();
        let playing = self.loaded && !self.playback_blocked();
        if self.ynison_due.is_some_and(|at| Instant::now() >= at) || (playing && self.ynison_at.elapsed() >= YNISON_EVERY) {
            self.publish();
        }
        if let Some(at) = self.retry_at {
            if Instant::now() >= at {
                self.retry_at = None;
                self.fetch_batch();
            }
        }
        if let (Some((at, n)), Some(api)) = (self.account_retry, self.api.clone()) {
            if Instant::now() >= at {
                self.account_retry = Some((Instant::now() + Duration::from_secs(3600), n));
                self.sh().status = Status::Connecting;
                self.check_account(api);
            }
        }
        if self.fading.as_ref().is_some_and(|s| s.empty()) {
            self.fading = None;
        }
        if self.crossfade_due() {
            self.start_crossfade();
            self.sync();
            (self.notify)();
            return;
        }
        if self.loaded && !self.playback_blocked() && self.sink().map(|s| s.empty()).unwrap_or(false) {
            self.finish_track();
            self.sync();
            (self.notify)();
            return;
        }
        self.sync();
        if self.loaded && !self.prefetch.as_ref().is_some_and(|(key, _)| self.queue.front().is_some_and(|t| key.matches(&t.id))) {
            self.prefetch_next();
        }
        let playing = self.sh().playing;
        if playing != self.was_playing {
            self.was_playing = playing;
            (self.notify)();
        }
    }

    fn finish_track(&mut self) {
        if let Some(error) = self.current_buf.as_ref().and_then(|buf| buf.error()) {
            self.stop_audio();
            self.on_load_error(error);
            return;
        }
        self.errors_in_row = 0;
        if self.repeat == Repeat::One && self.current_buf.is_some() {
            if let Some(l) = &mut self.listen {
                l.repeated = true;
            }
            self.end_current(None, true, "finish");
            if self.replay() {
                if let Some(t) = self.current.clone() {
                    self.begin_listen(&t, false);
                }
                return;
            }
        }
        self.advance(End::Finished);
    }

    fn replay(&mut self) -> bool {
        let Some(buf) = self.current_buf.clone() else { return false };
        let Ok(src) = Decoded::open(buf.reader()) else { return false };
        let src = self.source(src, Duration::ZERO);
        if let Some(sink) = self.sink() {
            sink.append(src);
            sink.play();
        }
        true
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Cmd(c) => self.cmd(c),
            Msg::Seek { seconds, track_generation, request } => {
                if self.gen == track_generation && self.sh().seek_request == request {
                    self.cmd(Cmd::Seek(seconds));
                }
                self.handled_seek = request;
            }
            Msg::Account(generation, _) | Msg::Resume(generation, _) if generation != self.account_generation => {}
            Msg::Account(generation, res) => match res {
                Ok(acc) => {
                    self.account_retry = None;
                    self.uid = acc.uid.clone();
                    {
                        let mut s = self.sh();
                        s.status = Status::Ready;
                        s.resume_pending = true;
                        s.uid = acc.uid.clone();
                        s.login = acc.login;
                        s.has_plus = acc.has_plus;
                        s.error = None;
                    }
                    self.feedback("radioStarted", None, None);
                    if let Some(api) = self.api.clone() {
                        let tx = self.tx.clone();
                        let (resume_api, resume_tx) = (api.clone(), tx.clone());
                        thread::spawn(move || {
                            let _ = resume_tx.send(Msg::Resume(generation, fetch_resume(&resume_api)));
                        });
                        let uid = acc.uid;
                        thread::spawn(move || {
                            let ids = api.liked_ids(&uid);
                            let _ = tx.send(Msg::Likes(uid.clone(), ids));
                            let ids = api.disliked_ids(&uid);
                            let _ = tx.send(Msg::Dislikes(uid, ids));
                        });
                    }
                }
                Err(e) if e.starts_with("сеть") && self.api.is_some() => {
                    log(format!("account: {e}"));
                    let n = self.account_retry.map_or(0, |(_, n)| n) + 1;
                    self.account_retry = Some((Instant::now() + account_retry_delay(n), n));
                    self.sh().status = if n == 1 { Status::Failed(e) } else { Status::Connecting };
                }
                Err(e) => {
                    log(format!("account: {e}"));
                    self.account_retry = None;
                    self.api = None;
                    self.sh().status = Status::Failed(e);
                }
            },
            Msg::Resume(_, res) => {
                self.sh().resume_pending = false;
                match res {
                    Ok(Some(r)) if self.paused && self.current.is_none() => self.apply_resume(r),
                    Ok(_) => self.fetch_batch(),
                    Err(e) => {
                        log(format!("продолжение: {e}"));
                        self.fetch_batch();
                    }
                }
            }
            Msg::Likes(uid, _) if uid != self.uid => {}
            Msg::Likes(_, res) => match res {
                Ok(ids) => self.merge_reactions(ids, Reaction::Like),
                Err(e) => log(format!("likes: {e}")),
            },
            Msg::Dislikes(uid, _) if uid != self.uid => {}
            Msg::Dislikes(_, res) => match res {
                Ok(ids) => self.merge_reactions(ids, Reaction::Dislike),
                Err(e) => log(format!("dislikes: {e}")),
            },
            Msg::ReactionFinished { uid, id, seq, kind, remove, result } => {
                if uid != self.uid { return; }
                let Some(write) = self.reaction_writes.get_mut(&id) else { return };
                if seq < write.first { return; }
                if result.is_ok() {
                    write.saved = kind.applied(write.saved, remove);
                    write.confirmed = true;
                }
                if seq == write.latest {
                    let saved = write.saved;
                    if !write.confirmed { self.reaction_writes.remove(&id); }
                    self.show_reaction(&id, saved);
                }
                if let Err(e) = result {
                    let name = if kind == Reaction::Like { "Лайк" } else { "Дизлайк" };
                    self.error(format!("{name} не сохранился: {e}"));
                }
            }
            Msg::Batch { res, replace, gen } => {
                if gen != self.batch_gen {
                    return;
                }
                self.fetching = false;
                match res {
                    Ok(b) => self.on_batch(b, replace),
                    Err(e) => {
                        self.error(format!("Не удалось получить треки волны: {e}"));
                        self.retry_at = Some(Instant::now() + Duration::from_secs(5));
                    }
                }
            }
            Msg::Audio { gen, res } => {
                if gen == self.gen {
                    match res {
                        Ok(b) => self.play_loaded(b),
                        Err(e) => self.on_load_error(e),
                    }
                }
            }
            Msg::Prefetch { request, key, res } => {
                if request != self.prefetch_request || self.prefetching.as_ref() != Some(&key) { return; }
                self.prefetching = None;
                let id = &key.id;
                let waiting = !self.loaded && self.current.as_ref().is_some_and(|t| t.id == *id);
                if !key.matches(id) {
                    if waiting { self.start_download(); }
                    return;
                }
                match res {
                    Ok(b) if waiting => self.play_loaded(b),
                    Ok(b) => self.prefetch = Some((key, b)),
                    Err(e) => {
                        log(format!("prefetch {id}: {e}"));
                        if waiting {
                            self.start_download();
                        } else {
                            self.prefetch_failed = Some((self.gen, key));
                        }
                    }
                }
            }
        }
    }

    fn guest(&self) -> bool {
        self.api.as_ref().is_some_and(Api::is_guest)
    }

    fn cmd(&mut self, c: Cmd) {
        if self.guest() && matches!(c, Cmd::LikeTrack(..) | Cmd::Dislike(..) | Cmd::DislikeTrack(..)
            | Cmd::Wave(_) | Cmd::TuneWave(_)) {
            self.error("Для этого действия нужен вход");
            return;
        }
        match c {
            #[cfg(windows)]
            Cmd::Guest(api) => {
                self.reset_account(Status::Ready);
                self.api = Some(api);
                self.sh().login = "Гость".into();
            }
            Cmd::Login(token) => {
                self.reset_account(Status::Connecting);
                let api = Api::new(&token);
                self.api = Some(api.clone());
                self.check_account(api);
            }
            Cmd::Logout => self.reset_account(Status::LoggedOut),
            #[cfg(any(target_os = "android", test))]
            Cmd::Play if self.paused && self.current.is_some() => self.resume(),
            #[cfg(any(target_os = "android", test))]
            Cmd::Play => {}
            #[cfg(any(target_os = "android", test))]
            Cmd::Pause => self.pause(),
            #[cfg(any(target_os = "android", test))]
            Cmd::MediaFocus(id, event) => self.media_focus_changed(id, event),
            Cmd::Resume => self.resume(),
            Cmd::Leave(done) => {
                if let (Some(api), Some(now)) = (self.api.clone(), self.ynison_now()) {
                    if let Err(e) = crate::ynison::publish(api.token(), &crate::ynison::device_id(), &now) {
                        log(format!("ynison: {e}"));
                    }
                }
                let _ = done.send(());
            }
            Cmd::PlayPause if self.paused => self.resume(),
            Cmd::PlayPause => self.pause(),
            Cmd::Next => {
                self.errors_in_row = 0;
                if self.current.is_some() {
                    self.advance(End::Skip);
                }
            }
            Cmd::Prev => self.prev(),
            Cmd::Seek(sec) => {
                if let Some(l) = &mut self.listen {
                    l.seek = true;
                }
                self.fading = None;
                if self.loaded {
                    if let Some(s) = self.sink() {
                        if let Err(e) = s.try_seek(Duration::from_secs_f32(sec.max(0.0))) {
                            log(format!("seek: {e:?}"));
                        }
                    } else if self.held_pos.is_some() {
                        self.held_pos = Some(sec.max(0.0));
                    }
                }
                self.publish_soon();
            }
            Cmd::Volume(v) => {
                self.volume = v.clamp(0.0, 1.0);
                self.apply_volume();
            }
            Cmd::Loudness(l) => {
                self.loudness = l;
                self.apply_volume();
            }
            Cmd::LikeTrack(t, saved) => self.toggle_like(t, saved),
            Cmd::Dislike(done) => {
                let Some(track) = self.current.clone() else { return };
                let remove = self.dislikes.lock().unwrap().contains(&track.id);
                self.write_reaction(&track, Reaction::Dislike, remove, done);
                if !remove { self.advance(End::Dislike); }
            }
            Cmd::DislikeTrack(track, done) => {
                let remove = self.dislikes.lock().unwrap().contains(&track.id);
                self.write_reaction(&track, Reaction::Dislike, remove, done);
            }
            Cmd::Wave(src) => self.start_wave(src, true),
            Cmd::TuneWave(settings) => {
                self.start_wave(Source::Wave, false);
                self.session.clear();
                self.clone_pending = false;
                self.restore_last = None;
                self.wave_restored = true;
                self.tune = Some(settings);
                self.fetch_batch_with(true);
            }
            Cmd::PlayList { source, tracks, start, after } => {
                if tracks.is_empty() {
                    return;
                }
                if !crate::api::allow_explicit() && tracks.iter().all(|t| t.explicit) {
                    self.error("Здесь только треки 18+. Их можно включить в меню профиля");
                    return;
                }
                self.end_current(Some("skip"), true, "other_track");
                self.clear_queue();
                let start = start.min(tracks.len() - 1);
                let mut order: Vec<Track> = tracks.clone();
                order.rotate_left(start);
                let first = order.remove(0);
                if self.shuffle {
                    shuffle(&mut order);
                }
                self.queue.push_back(first);
                self.queue.extend(order);
                let after = if self.guest() { After::Loop } else { after };
                self.list = Some(ListPlay { deferred: VecDeque::new(), all: tracks, after });
                self.set_source(source);
                self.advance(End::Skip);
            }
            Cmd::Jump(i) => {
                if i >= self.queue.len() {
                    return;
                }
                let skipped: Vec<Track> = self.queue.drain(..i).collect();
                self.end_current(Some("skip"), true, "other_track");
                if let Some(cur) = self.current.take() {
                    self.history.push(cur);
                }
                self.history.extend(skipped);
                self.trim_history();
                self.stop_audio();
                self.play_from_queue();
                self.flush_feedback();
            }
            Cmd::Repeat(r) => self.repeat = r,
            Cmd::Enqueue { tracks, next } => {
                if next {
                    for t in tracks.into_iter().rev() {
                        self.queue.push_front(t);
                    }
                    self.prefetch = None;
                    if self.loaded {
                        self.prefetch_next();
                    }
                } else {
                    self.queue.extend(tracks);
                }
            }
            Cmd::AllowExplicit(allow) => self.set_allow_explicit(allow),
            Cmd::Crossfade(over) => self.crossfade = over,
            Cmd::Shuffle(on) => {
                self.shuffle = on;
                if self.list.is_some() {
                    let mut v: Vec<Track> = self.queue.drain(..).collect();
                    if on {
                        shuffle(&mut v);
                    } else if let (Some(l), Some(cur)) = (&self.list, &self.current) {
                        let i = l.all.iter().position(|t| t.id == cur.id).map(|i| i + 1).unwrap_or(0);
                        v = l.all[i.min(l.all.len())..].to_vec();
                    }
                    self.queue.extend(v);
                    self.prefetch = None;
                    if self.loaded {
                        self.prefetch_next();
                    }
                }
            }
        }
    }

    fn likes_changed(&self) {
        let mut s = self.sh();
        s.likes_revision = s.likes_revision.wrapping_add(1);
    }

    fn merge_reactions(&mut self, ids: Vec<String>, kind: Reaction) {
        let mut likes = self.likes.lock().unwrap();
        let mut changed = false;
        for id in ids {
            if let Some(write) = self.reaction_writes.get_mut(&id) {
                if !write.confirmed { write.saved = Some(kind); }
                continue;
            }
            match kind {
                Reaction::Like => { self.dislikes.lock().unwrap().remove(&id); changed |= likes.insert(id); }
                Reaction::Dislike => { changed |= likes.remove(&id); self.dislikes.lock().unwrap().insert(id); }
            }
        }
        drop(likes);
        if changed { self.likes_changed(); }
        self.sh().disliked = self.current.as_ref().is_some_and(|t| self.dislikes.lock().unwrap().contains(&t.id));
    }

    fn show_reaction(&mut self, id: &str, state: Option<Reaction>) {
        let mut likes = self.likes.lock().unwrap();
        let changed = if state == Some(Reaction::Like) { likes.insert(id.to_string()) } else { likes.remove(id) };
        drop(likes);
        if changed { self.likes_changed(); }
        let disliked = state == Some(Reaction::Dislike);
        if disliked { self.dislikes.lock().unwrap().insert(id.to_string()); } else { self.dislikes.lock().unwrap().remove(id); }
        if self.current.as_ref().is_some_and(|t| t.id == id) { self.sh().disliked = disliked; }
    }

    fn write_reaction(&mut self, track: &Track, kind: Reaction, remove: bool, done: Option<LikeCompleted>) {
        let Some(api) = self.api.clone() else { return };
        let old = if self.likes.lock().unwrap().contains(&track.id) { Some(Reaction::Like) }
            else if self.dislikes.lock().unwrap().contains(&track.id) { Some(Reaction::Dislike) } else { None };
        self.reaction_seq += 1;
        let seq = self.reaction_seq;
        self.reaction_writes.entry(track.id.clone()).or_insert(ReactionWrite {
            first: seq, latest: seq, saved: old, confirmed: false,
        }).latest = seq;
        self.show_reaction(&track.id, kind.applied(old, remove));
        let (uid, track, tx) = (self.uid.clone(), track.clone(), self.tx.clone());
        let _ = self.bg.send(Box::new(move || {
            let id = track.full_id();
            let result = match kind {
                Reaction::Like => api.like(&uid, &id, remove),
                Reaction::Dislike => api.dislike(&uid, &id, remove),
            };
            if let Some(done) = done { done(&track, !remove, &result); }
            let _ = tx.send(Msg::ReactionFinished { uid, id: track.id, seq, kind, remove, result });
        }));
    }

    fn toggle_like(&mut self, t: Track, done: Option<LikeCompleted>) {
        let remove = self.likes.lock().unwrap().contains(&t.id);
        self.write_reaction(&t, Reaction::Like, remove, done);
        if self.session.is_empty() {
            return;
        }
        let in_wave = self
            .current
            .iter()
            .chain(self.queue.iter())
            .chain(self.history.iter())
            .find(|w| w.id == t.id && !w.batch_id.is_empty())
            .cloned();
        if let Some(w) = in_wave {
            self.feedback(if remove { "unlike" } else { "like" }, Some(&w), None);
        }
    }


    fn start_wave(&mut self, src: Source, fetch: bool) {
        self.end_current(Some("skip"), true, "other_track");
        self.clear_queue();
        self.list = None;
        self.set_source(src);
        self.feedback("radioStarted", None, None);
        if fetch {
            self.fetch_batch_with(true);
        }
    }

    fn fetch_batch(&mut self) {
        self.fetch_batch_with(false);
    }

    fn fetch_batch_with(&mut self, replace: bool) {
        if self.guest() { return; }
        if self.fetching || self.list.is_some() || self.retry_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        let Some(station) = self.source.station().map(String::from) else { return };
        let Some(api) = self.api.clone() else { return };
        self.fetching = true;
        self.retry_at = None;
        if self.played_station != station {
            self.played_station = station.clone();
            if station == WAVE {
                self.restore_wave();
            }
        }
        let (session, queue) = if let Some(settings) = self.tune.take() {
            (WaveSession::Tuned(settings), Vec::new())
        } else if self.session.is_empty() {
            (WaveSession::New, if replace { Vec::new() } else { self.rotor_queue() })
        } else if self.clone_pending {
            (WaveSession::Clone(self.session.clone()), self.restore_last.clone().into_iter().collect())
        } else {
            (WaveSession::Next(self.session.clone()), self.rotor_queue())
        };
        let feedbacks = std::mem::take(&mut self.deferred);
        let tx = self.tx.clone();
        let gen = self.batch_gen;
        let _ = self.bg.send(Box::new(move || {
            let res = api.wave_session(&station, session, &queue, &feedbacks);
            let _ = tx.send(Msg::Batch { res, replace, gen });
        }));
    }

    fn on_batch(&mut self, b: Batch, replace: bool) {
        self.batch_id = b.batch_id;
        self.clone_pending = false;
        self.restore_last = None;
        if !b.session.is_empty() {
            let changed = b.session != self.session;
            self.session = b.session;
            if std::mem::take(&mut self.radio_started_pending) {
                self.feedback("radioStarted", None, None);
            }
            if changed {
                self.save_wave();
            }
        }
        self.merge_reactions(b.liked, Reaction::Like);
        if replace {
            self.queue.clear();
            self.prefetch = None;
        }
        self.merge_wave_tracks(b.tracks, replace);
        if self.queue.is_empty() {
            self.retry_at = Some(Instant::now() + Duration::from_secs(5));
        }
        if replace {
            self.advance(End::Restart);
        } else if self.current.is_none() {
            self.play_from_queue();
        } else if self.loaded {
            self.prefetch_next();
        }
    }

    fn merge_wave_tracks(&mut self, incoming: Vec<Track>, restart: bool) {
        let mut queued: HashSet<_> = self.queue.iter().map(|track| track.id.clone()).collect();
        if let Some(track) = self.current.as_ref().filter(|_| !restart) {
            queued.insert(track.id.clone());
        }
        let allow_explicit = crate::api::allow_explicit();
        self.queue.extend(incoming.into_iter().filter(|track| {
            (allow_explicit || !track.explicit) && queued.insert(track.id.clone())
        }));
    }

    fn trim_history(&mut self) {
        if self.history.len() > 50 {
            let n = self.history.len() - 50;
            self.history.drain(..n);
        }
    }

    fn advance(&mut self, end: End) {
        if self.loaded { self.errors_in_row = 0; }
        let (kind, reason) = match end {
            End::Finished => ("trackFinished", "finish"),
            End::Skip => ("skip", "skip"),
            End::Dislike => ("dislike", "dislike"),
            End::Restart => ("skip", "other_track"),
        };
        self.end_current(Some(kind), true, reason);
        if let Some(cur) = self.current.take() {
            self.history.push(cur);
            self.trim_history();
        }
        self.stop_audio();
        self.play_from_queue();
        if matches!(end, End::Skip | End::Dislike) {
            self.flush_feedback();
        }
    }

    fn list_finished(&mut self) {
        let Some(l) = self.list.take() else { return };
        match l.after {
            After::Loop => {
                let mut all = l.all.clone();
                if self.shuffle {
                    shuffle(&mut all);
                }
                self.queue.extend(all);
                self.list = Some(l);
            }
            After::Wave(src) => {
                self.flush_feedback();
                self.set_source(src);
                self.session.clear();
                self.feedback("radioStarted", None, None);
            }
        }
    }

    fn set_allow_explicit(&mut self, allow: bool) {
        crate::api::ALLOW_EXPLICIT.store(allow, std::sync::atomic::Ordering::Relaxed);
        let wave = self.list.is_none() && self.source.station().is_some();
        let skip_current = !allow && self.current.as_ref().is_some_and(|t| t.explicit);
        if wave {
            self.queue.retain(|t| t.batch_id.is_empty());
        }
        if !allow {
            if self.blocked_list() {
                if skip_current {
                    self.queue.push_front(self.current.as_ref().unwrap().clone());
                }
                self.defer_explicit();
            } else {
                self.queue.retain(|t| !t.explicit);
            }
        }
        self.prefetch = None;
        if skip_current {
            self.end_current(Some("skip"), true, "skip");
            if let Some(cur) = self.current.take() {
                self.history.push(cur);
                self.trim_history();
            }
            self.stop_audio();
        }
        if wave {
            self.flush_feedback();
            self.session.clear();
            self.fetching = false;
            self.batch_gen += 1;
        }
        if skip_current {
            self.play_from_queue();
        }
        if wave {
            self.fetch_batch();
        }
    }

    fn blocked_list(&self) -> bool {
        !crate::api::allow_explicit()
            && self.list.as_ref().is_some_and(|list| !list.all.is_empty() && list.all.iter().all(|t| t.explicit))
    }

    fn defer_explicit(&mut self) {
        if let Some(list) = &mut self.list {
            self.queue.retain(|track| {
                if track.explicit { list.deferred.push_back(track.clone()); }
                !track.explicit
            });
        }
    }

    fn playback_blocked(&self) -> bool {
        #[cfg(any(target_os = "android", test))]
        if self.android_focus.as_ref().is_some_and(|state| !state.current.as_ref().is_some_and(|focus| focus.granted)) {
            return true;
        }
        self.paused
    }

    #[cfg(any(target_os = "android", test))]
    fn refresh_media_focus(&mut self) {
        let Some(state) = self.android_focus.as_mut() else { return };
        if self.paused || self.current.is_none() {
            state.current = None;
        } else if self.loaded && state.current.is_none() {
            state.last_id = state.last_id.checked_add(1).unwrap_or(1);
            state.current = Some(MediaFocus { id: state.last_id, granted: false });
        }
    }

    #[cfg(any(target_os = "android", test))]
    fn media_focus_changed(&mut self, id: i64, event: FocusEvent) {
        let Some(focus) = self.android_focus.as_mut().and_then(|state| state.current.as_mut()).filter(|focus| focus.id == id) else { return };
        match event {
            FocusEvent::Granted if !focus.granted => {
                focus.granted = true;
                self.resume_output();
                self.publish_soon();
            }
            FocusEvent::Interrupted if focus.granted => {
                focus.granted = false;
                self.suspend_output();
            }
            FocusEvent::Lost => self.pause(),
            FocusEvent::Granted | FocusEvent::Interrupted => {}
        }
    }

    fn pause(&mut self) {
        if !self.paused {
            self.paused = true;
            self.suspend_output();
        }
    }

    fn suspend_output(&mut self) {
        if let Some(listen) = &mut self.listen {
            listen.stop();
            listen.pause = true;
        }
        self.fading = None;
        #[cfg(target_os = "android")]
        {
            if self.loaded && self.audio.is_some() {
                self.held_pos = Some(self.pos());
            }
            self.audio = None;
        }
        #[cfg(not(target_os = "android"))]
        if let Some(sink) = self.sink() { sink.pause(); }
        self.publish_soon();
    }

    fn resume_output(&mut self) {
        if self.playback_blocked() {
            return;
        }
        if let Some(pos) = self.held_pos.filter(|_| self.loaded && self.audio.is_none()) {
            if !self.restore_at(pos) {
                self.paused = true;
                self.error(NO_OUTPUT);
                return;
            }
        }
        let loaded = self.loaded;
        if let Some(l) = self.listen.as_mut().filter(|_| loaded) {
            l.go();
        }
        if let Some(sink) = self.sink() { sink.play(); }
    }

    fn resume(&mut self) {
        self.paused = false;
        self.publish_soon();
        self.resume_output();
        if self.paused {
            return;
        }
        if self.current.is_none() {
            if self.list.is_some() {
                self.play_from_queue();
                return;
            }
            if self.sh().status == Status::Ready { self.fetch_batch(); }
        }
    }

    fn play_from_queue(&mut self) {
        let blocked_list = self.blocked_list();
        if blocked_list {
            self.defer_explicit();
        } else if crate::api::allow_explicit() {
            if let Some(list) = &mut self.list { self.queue.append(&mut list.deferred); }
        } else {
            self.queue.retain(|t| !t.explicit);
        }
        if self.queue.is_empty() && self.list.is_some() && !blocked_list {
            match (&self.list, self.repeat) {
                (Some(l), Repeat::All) => {
                    let all = l.all.clone();
                    self.queue.extend(all);
                }
                _ => self.list_finished(),
            }
        }
        if !crate::api::allow_explicit() {
            self.queue.retain(|t| !t.explicit);
        }
        match self.queue.pop_front() {
            Some(t) => {
                self.current = Some(t);
                self.start_current();
            }
            None => {
                self.current = None;
                self.current_buf = None;
                if self.list.is_some() { self.paused = true; }
                self.gen += 1;
                let mut s = self.sh();
                s.track = None;
                s.loading = self.list.is_none() && self.source.station().is_some();
            }
        }
        if self.queue.len() <= WAVE_REFILL_THRESHOLD {
            self.fetch_batch();
        }
    }

    fn prev(&mut self) {
        if self.loaded && self.pos() > 4.0 {
            if let Some(s) = self.sink() {
                let _ = s.try_seek(Duration::ZERO);
            }
            return;
        }
        if !crate::api::allow_explicit() {
            self.history.retain(|t| !t.explicit);
        }
        if let Some(p) = self.history.pop() {
            self.end_current(Some("skip"), false, "back_skip");
            if let Some(c) = self.current.take() {
                self.queue.push_front(c);
            }
            self.stop_audio();
            self.current = Some(p);
            self.start_current();
        } else if self.loaded {
            if let Some(s) = self.sink() {
                let _ = s.try_seek(Duration::ZERO);
            }
        }
    }


    fn start_current(&mut self) {
        self.gen += 1;
        self.loaded = false;
        self.listen = None;
        self.current_buf = None;
        let Some(t) = self.current.clone() else { return };
        self.begin_listen(&t, false);
        self.feedback("trackStarted", Some(&t), None);
        {
            let mut s = self.sh();
            s.track_generation = self.gen;
            s.disliked = self.dislikes.lock().unwrap().contains(&t.id);
            s.track = Some(t.clone());
            s.position = 0.0;
            s.duration = if self.guest() { 0.0 } else { t.duration_ms as f32 / 1000.0 };
            s.loading = true;
        }
        if self.prefetch.as_ref().is_some_and(|(key, _)| key.matches(&t.id)) {
            let (_, b) = self.prefetch.take().unwrap();
            self.play_loaded(b);
            return;
        }
        if self.prefetching.as_ref().is_some_and(|key| key.matches(&t.id)) {
            return;
        }
        self.prefetching = None;
        self.prefetch = None;
        self.start_download();
    }

    fn start_download(&mut self) {
        let (Some(api), Some(t)) = (self.api.clone(), self.current.clone()) else { return };
        let gen = self.gen;
        let tx = self.tx.clone();
        let quality = crate::api::QUALITY.load(std::sync::atomic::Ordering::Relaxed);
        thread::spawn(move || {
            let res = load_track(&api, &t, quality, false);
            let _ = tx.send(Msg::Audio { gen, res });
        });
    }

    fn prefetch_next(&mut self) {
        let near_end = {
            let s = self.shared.lock().unwrap();
            s.duration > 0.0 && s.duration - s.position <= 45.0
        };
        if !near_end {
            return;
        }
        let Some(next) = self.queue.front().cloned() else { return };
        let have = self.prefetch.as_ref().is_some_and(|(key, _)| key.matches(&next.id));
        if have || self.prefetching.as_ref().is_some_and(|key| key.matches(&next.id)) {
            return;
        }
        if self.prefetch_failed.as_ref().is_some_and(|(gen, key)| *gen == self.gen && key.matches(&next.id)) {
            return;
        }
        let Some(api) = self.api.clone() else { return };
        let key = PrefetchKey::current(&next.id);
        self.prefetch_request = self.prefetch_request.wrapping_add(1);
        let request = self.prefetch_request;
        self.prefetching = Some(key.clone());
        let tx = self.tx.clone();
        thread::spawn(move || {
            let res = load_track(&api, &next, key.quality, true);
            let _ = tx.send(Msg::Prefetch { request, key, res });
        });
    }

    fn play_loaded(&mut self, (buf, src, format): Audio) {
        let Some(t) = self.current.clone() else { return };
        if !self.ensure_audio() {
            self.error("Не найдено аудиоустройство");
            self.sh().loading = false;
            return;
        }
        if self.guest() {
            // У фрагмента длительность трека из каталога не совпадает с аудиопотоком.
            self.sh().duration = src.total_duration().map_or(0.0, |time| time.as_secs_f32());
        }
        let fade_in = std::mem::take(&mut self.fade_in);
        buf.activate();
        let src = self.source(src, fade_in);
        let vol = self.gain();
        let paused = self.playback_blocked();
        if let Some(sink) = self.sink() {
            sink.clear();
            sink.set_volume(vol);
            if paused {
                sink.pause();
            }
            sink.append(src);
            if !paused {
                sink.play();
            }
        }
        self.current_buf = Some(buf);
        self.sh().format = format;
        self.loaded = true;
        self.held_pos = None;
        self.sh().loading = false;
        if let Some(l) = self.listen.as_mut().filter(|_| !paused) {
            l.go();
        }
        self.remember_wave(&t);
        if let Some((id, pos)) = self.resume_at.take() {
            if id == t.id && pos > 1.0 {
                self.cmd(Cmd::Seek(pos));
            }
        }
        self.publish_soon();
        self.prefetch_next();
    }

    fn publish_soon(&mut self) {
        self.ynison_due = Some(Instant::now() + Duration::from_secs(1));
    }

    fn publish(&mut self) {
        self.ynison_due = None;
        self.ynison_at = Instant::now();
        let (Some(api), Some(now)) = (self.api.clone(), self.ynison_now()) else { return };
        let _ = self.bg.send(Box::new(move || {
            if let Err(e) = crate::ynison::publish(api.token(), &crate::ynison::device_id(), &now) {
                log(format!("ynison: {e}"));
            }
        }));
    }

    fn ynison_now(&self) -> Option<crate::ynison::Now> {
        if self.guest() { return None; }
        let current = self.current.as_ref()?;
        let (entity_type, entity_id) = match &self.source {
            Source::Wave => ("RADIO", WAVE.to_string()),
            Source::Seed { station, .. } => ("RADIO", station.clone()),
            Source::List { kind: ListKind::Playlist, id, .. } => ("PLAYLIST", id.clone()),
            Source::List { kind: ListKind::Likes, .. } => ("PLAYLIST", format!("{}:3", self.uid)),
            Source::List { kind: ListKind::Album, id, .. } => ("ALBUM", id.clone()),
            Source::List { kind: ListKind::Artist, id, .. } => ("ARTIST", id.clone()),
            Source::List { kind: ListKind::Tracks, .. } => ("VARIOUS", String::new()),
        };
        let (tracks, index): (Vec<&Track>, usize) = match &self.list {
            Some(l) => match l.all.iter().position(|t| t.id == current.id) {
                Some(i) => (l.all.iter().collect(), i),
                None => (vec![current], 0),
            },
            None => (std::iter::once(current).chain(self.queue.iter().take(20)).collect(), 0),
        };
        let playable = |t: &&Track| crate::ynison::Playable {
            id: t.id.clone(),
            album_id: t.album_id.clone().unwrap_or_default(),
            title: t.title.clone(),
        };
        let position = if self.loaded {
            self.pos()
        } else {
            self.resume_at.as_ref().filter(|(id, _)| id == &current.id).map_or(0.0, |(_, seconds)| *seconds)
        };
        Some(crate::ynison::Now {
            entity_type,
            entity_id,
            from: self.play_context().from,
            tracks: tracks.iter().map(playable).collect(),
            index,
            progress_ms: (position * 1000.0) as u64,
            duration_ms: current.duration_ms,
            paused: self.playback_blocked(),
            session: if self.list.is_none() { self.session.clone() } else { String::new() },
        })
    }

    fn apply_resume(&mut self, r: Resume) {
        let Some(track) = r.tracks.get(r.index).cloned() else { return };
        self.resume_at = Some((track.id.clone(), r.position));
        if r.source.station().is_some() {
            if r.source != self.source {
                self.set_source(r.source);
                self.feedback("radioStarted", None, None);
            }
            self.queue.push_back(track);
            self.play_from_queue();
            self.fetch_batch();
        } else {
            self.cmd(Cmd::PlayList { source: r.source, tracks: r.tracks, start: r.index, after: After::Loop });
        }
        self.sh().resumed = true;
    }


    fn remember_wave(&mut self, t: &Track) {
        if self.source.station() == Some(self.played_station.as_str()) && !t.batch_id.is_empty() {
            self.save_wave_with(Some(t.full_id()));
        }
    }

    fn restore_wave(&mut self) {
        let first = !std::mem::replace(&mut self.wave_restored, true);
        let Some(w) = load_wave_state() else { return };
        if w.uid != self.uid {
            return;
        }
        let fresh = crate::config::now_secs().saturating_sub(w.at) < WAVE_SESSION_TTL;
        if first && fresh && self.session.is_empty() && !w.session.is_empty() {
            self.session = w.session;
            self.clone_pending = true;
            self.restore_last = Some(w.last).filter(|l| !l.is_empty());
        }
    }

    fn save_wave(&self) {
        let last = self.current.as_ref().filter(|t| !t.batch_id.is_empty()).map(|t| t.full_id());
        self.save_wave_with(last);
    }

    fn save_wave_with(&self, last: Option<String>) {
        if self.played_station != WAVE || self.source.station() != Some(WAVE) || self.uid.is_empty() {
            return;
        }
        let w = serde_json::json!({
            "uid": self.uid,
            "session": self.session,
            "last": last.unwrap_or_default(),
            "at": crate::config::now_secs(),
        });
        let _ = self.bg.send(Box::new(move || {
            let path = crate::config::dir().join("wave.json");
            if let Err(e) = std::fs::write(&path, w.to_string()) {
                log(format!("wave.json: {e}"));
            }
        }));
    }

    fn on_load_error(&mut self, e: String) {
        self.errors_in_row += 1;
        let name = self.current.as_ref().map(|t| t.title.clone()).unwrap_or_default();
        self.error(format!("«{name}» не загрузился: {e}"));
        self.listen = None;
        if self.errors_in_row < 5 {
            self.current = None;
            self.stop_audio();
            self.play_from_queue();
        } else {
            self.sh().loading = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn failed_download_does_not_finish_or_repeat_the_track() {
        for repeat in [Repeat::Off, Repeat::One] {
            let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
            engine.repeat = repeat;
            engine.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"}));
            engine.current_buf = Some(Buf::failed_for_test());
            engine.loaded = true;
            engine.finish_track();
            assert_eq!(engine.errors_in_row, 1);
            assert!(engine.history.is_empty());
            assert!(engine.sh().error.as_ref().unwrap().0.contains("загрузка прервалась"));
        }
    }

    #[test]
    fn excellent_quality_opens_flac_and_falls_back_to_playable_mp3() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        for (codec, valid_audio, expected) in [("flac-mp4", true, "FLAC"), ("mp3", true, "MP3"), ("flac-mp4", false, "MP3")] {
            let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let base = format!("http://{}", server.local_addr().unwrap());
            let api = Api::local_server(base.clone());
            let worker = thread::spawn(move || {
                let mut requests = Vec::new();
                loop {
                    let (mut client, _) = server.accept().unwrap();
                    let mut reader = BufReader::new(&client);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let path = line.split_whitespace().nth(1).unwrap().to_owned();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" { break; }
                    }
                    let body = if path.starts_with("/get-file-info?") {
                        let (format, file) = if path.contains("quality=lossless") { (codec, "first") } else { ("mp3", "lossy") };
                        serde_json::json!({"result": {"downloadInfo": {"codec": format, "url": format!("{base}/{file}")}}}).to_string().into_bytes()
                    } else if path.starts_with("/tracks/7/download-info") {
                        br#"{"result":[]}"#.to_vec()
                    } else if path == "/first" && valid_audio {
                        include_bytes!("../tests/fixtures/flac24.m4a").to_vec()
                    } else {
                        assert!(matches!(path.as_str(), "/first" | "/lossy"));
                        include_bytes!("../tests/fixtures/silence.mp3").to_vec()
                    };
                    write!(client, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                    client.write_all(&body).unwrap();
                    let done = path == "/lossy" || (path == "/first" && expected == "FLAC");
                    requests.push(path);
                    if done { return requests; }
                }
            });
            let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
            let (_, mut decoder, label) = load_track(&api, &track, 0, false).unwrap();
            assert_eq!(label, expected);
            assert!(decoder.next().is_some());
            let requests = worker.join().unwrap();
            assert!(requests[0].contains("quality=lossless"));
            assert_eq!(requests.iter().any(|p| p.contains("download-info")), expected == "MP3");
        }
    }

    #[test]
    fn superseded_prefetch_starts_a_new_worker() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut engine = Engine::new(tx, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        engine.api = Some(Api::local_server(format!("http://{}", server.local_addr().unwrap())));
        let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
        let key = PrefetchKey::current(&track.id);
        engine.prefetching = Some(PrefetchKey { id: key.id.clone(), quality: key.quality.wrapping_add(1) });
        engine.queue.push_back(track);
        engine.sh().duration = 10.0;
        engine.prefetch_next();
        assert!(engine.prefetching.as_ref() == Some(&key));
        let worker = thread::spawn(move || {
            let (mut client, _) = server.accept().unwrap();
            let mut reader = BufReader::new(&client);
            let mut path = String::new();
            reader.read_line(&mut path).unwrap();
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" { break; }
            }
            write!(client, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
            path
        });
        let msg = rx.recv_timeout(Duration::from_secs(10)).expect("нет результата новой предзагрузки");
        assert!(matches!(msg, Msg::Prefetch { key: ref got, .. } if *got == key));
        let path = worker.join().unwrap();
        if key.quality == 0 { assert!(path.contains("quality=lossless")); }
        else { assert!(path.contains("/tracks/7/download-info")); }
    }

    #[test]
    fn changing_quality_discards_ready_and_inflight_prefetch() {
        let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "track"})).unwrap();
        let buf = Buf::from_bytes(include_bytes!("../tests/fixtures/silence.mp3"));
        let audio = || (buf.clone(), Decoded::open(buf.reader()).unwrap(), "MP3".into());
        let mut key = PrefetchKey::current(&track.id);
        key.quality = key.quality.wrapping_add(1);
        engine.queue.push_back(track.clone());
        engine.current = Some(track);
        engine.prefetch = Some((key.clone(), audio()));
        engine.loaded = true;
        engine.paused = false;
        engine.crossfade = Duration::from_secs(1);
        engine.sh().duration = 10.0;
        engine.held_pos = Some(9.5);
        assert!(!engine.crossfade_due(), "кроссфейд принял трек в прежнем качестве");
        engine.start_current();
        assert!(engine.prefetch.is_none() && engine.current_buf.is_none() && engine.sh().error.is_none(), "устаревший трек передан в плеер");
        engine.prefetching = Some(key.clone());
        engine.handle(Msg::Prefetch { request: engine.prefetch_request.wrapping_sub(1), key: key.clone(), res: Ok(audio()) });
        assert!(engine.prefetching.is_some() && engine.prefetch.is_none());
        engine.handle(Msg::Prefetch { request: engine.prefetch_request, key, res: Ok(audio()) });
        assert!(engine.prefetching.is_none() && engine.prefetch.is_none() && engine.current_buf.is_none());
    }

    #[test]
    fn guest_has_no_private_queue_sync_or_radio() {
        let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        engine.cmd(Cmd::Guest(Api::guest()));
        assert!(engine.guest());
        assert_eq!(engine.sh().status, Status::Ready);
        engine.fetch_batch();
        assert!(!engine.fetching);
        engine.current = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "Sample"}));
        assert!(engine.ynison_now().is_none());
        engine.cmd(Cmd::Logout);
        assert!(engine.api.is_none());
        assert_eq!(engine.sh().status, Status::LoggedOut);
    }

    #[test]
    fn login_retries_after_network_error() {
        let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        e.api = Some(Api::new(""));
        e.handle(Msg::Account(0, Err("сеть: operation timed out".into())));
        assert!(matches!(e.sh().status, Status::Failed(_)));
        assert!(e.api.is_some());
        let (at, n) = e.account_retry.expect("повтор назначен");
        assert_eq!(n, 1);
        assert!(at > Instant::now() + Duration::from_millis(1500));
        e.handle(Msg::Account(0, Err("сеть: connection refused".into())));
        assert_eq!(e.sh().status, Status::Connecting);
        assert_eq!(e.account_retry.map(|(_, n)| n), Some(2));
        e.handle(Msg::Account(0, Err("нет доступа (HTTP 401) — токен не подошёл или истёк.".into())));
        assert!(e.account_retry.is_none() && e.api.is_none());
        assert_eq!(account_retry_delay(1), Duration::from_secs(2));
        assert_eq!(account_retry_delay(5), Duration::from_secs(30));
        assert_eq!(account_retry_delay(9), Duration::from_secs(60));
    }

    #[test]
    fn late_account_and_resume_do_not_cross_login_boundaries() {
        let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        let generation_a = e.account_generation;
        let account_a = Account { uid: "11".into(), login: "old".into(), has_plus: true };
        e.cmd(Cmd::Logout);
        e.handle(Msg::Account(generation_a, Ok(account_a)));
        assert_eq!(e.sh().status, Status::LoggedOut);
        assert!(e.sh().uid.is_empty());

        e.reset_account(Status::Connecting);
        let generation_b = e.account_generation;
        let account_b = Account { uid: "22".into(), login: "new".into(), has_plus: false };
        e.handle(Msg::Account(generation_b, Ok(account_b)));
        let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "old session"})).unwrap();
        e.handle(Msg::Resume(generation_a, Ok(Some(Resume {
            source: Source::Wave, tracks: vec![track], index: 0, position: 15.0,
        }))));
        e.sync();
        let state = e.sh();
        assert_eq!(state.status, Status::Ready);
        assert_eq!(state.uid, "22");
        assert_eq!(state.login, "new");
        assert!(!state.has_plus && state.track.is_none());
    }

    #[test]
    fn wave_skip_and_new_batch_keep_the_displayed_order() {
        let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        let t = |id: u32| {
            let mut t = crate::api::parse_track(&serde_json::json!({"id": id, "title": "t"})).unwrap();
            t.batch_id = "b".into();
            t
        };
        e.session = "s".into();
        let manual = crate::api::parse_track(&serde_json::json!({"id": 8, "title": "manual"})).unwrap();
        e.queue = VecDeque::from([t(2), t(3), t(9), manual.clone()]);
        e.current = Some(t(1));
        e.advance(End::Skip);
        e.sync();
        assert_eq!(e.sh().upcoming.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["3", "9", "8"]);

        e.on_batch(Batch { tracks: vec![t(2), t(3), manual], liked: Vec::new(), batch_id: "b2".into(), session: "s".into() }, false);
        assert_eq!(e.queue.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["3", "9", "8"]);

        e.on_batch(Batch { tracks: vec![t(9), t(4), t(3), t(5), t(4)], liked: Vec::new(), batch_id: "b3".into(), session: "s".into() }, false);
        e.sync();
        let state = e.sh();
        assert_eq!(state.track.as_ref().map(|t| t.id.as_str()), Some("2"));
        assert_eq!(state.upcoming.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["3", "9", "8", "4", "5"]);
    }

    #[test]
    fn enqueued_list_keeps_its_order() {
        let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        let t = |id: u32| crate::api::parse_track(&serde_json::json!({"id": id, "title": "t"})).unwrap();
        let ids = |e: &Engine| e.queue.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
        e.queue.push_back(t(1));
        e.cmd(Cmd::Enqueue { tracks: vec![t(2), t(3)], next: true });
        assert_eq!(ids(&e), ["2", "3", "1"]);
        e.cmd(Cmd::Enqueue { tracks: vec![t(4), t(5)], next: false });
        assert_eq!(ids(&e), ["2", "3", "1", "4", "5"]);
    }

    #[test]
    fn closing_while_restored_track_loads_keeps_ynison_position() {
        let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "Track", "durationMs": 120000})).unwrap();
        engine.apply_resume(Resume { source: Source::Wave, tracks: vec![track], index: 0, position: 37.5 });
        assert!(!engine.loaded);
        let now = engine.ynison_now().unwrap();
        assert!(now.paused);
        assert_eq!(now.progress_ms, 37_500);
    }

    #[test]
    fn seek_keeps_latest_position_until_audio_acknowledges_it() {
        let (tx, rx) = mpsc::channel();
        let mut e = Engine::new(tx.clone(), Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        let player = Player { tx, shared: e.shared.clone(), likes: e.likes.clone(), dislikes: e.dislikes.clone(), eq: e.eq.clone() };
        e.loaded = true;
        e.held_pos = Some(10.0);
        e.sh().track = crate::api::parse_track(&serde_json::json!({"id": 1, "title": "seek"}));
        e.sh().duration = 100.0;

        for seconds in [80.0, 20.0] {
            assert_eq!(player.seek(seconds), Some(seconds));
            e.sync();
            assert_eq!(player.state().position, seconds);
        }
        e.handle(rx.recv().unwrap());
        e.sync();
        assert_eq!(e.held_pos, Some(10.0));
        assert_eq!(player.state().position, 20.0);
        e.handle(rx.recv().unwrap());
        e.sync();
        assert_eq!(e.held_pos, Some(20.0));
        e.held_pos = Some(21.0);
        e.sync();
        assert_eq!(player.state().position, 21.0);

        player.seek(90.0);
        e.gen += 1;
        e.held_pos = Some(0.0);
        e.handle(rx.recv().unwrap());
        e.sync();
        assert_eq!(player.state().position, 0.0);
    }

    #[test]
    fn fractional_seek_rejects_stale_track_before_and_after_enqueue() {
        let (tx, rx) = mpsc::channel();
        let mut engine = Engine::new(tx.clone(), Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        let player = Player { tx, shared: engine.shared.clone(), likes: engine.likes.clone(), dislikes: engine.dislikes.clone(), eq: engine.eq.clone() };
        let track = |id| crate::api::parse_track(&serde_json::json!({"id": id, "title": "Track"}));
        engine.loaded = true;
        engine.held_pos = Some(10.0);
        {
            let mut shared = engine.sh();
            shared.track = track(2);
            shared.duration = 100.0;
        }
        engine.sync();
        assert_eq!(player.seek_fraction("1", 0.75), None);
        assert_eq!(player.state().position, 10.0);
        assert!(rx.try_recv().is_err());
        assert_eq!(player.seek_fraction("2", 0.25), Some(25.0));
        engine.handle(rx.try_recv().unwrap());
        assert_eq!(engine.pos(), 25.0);

        assert_eq!(player.seek_fraction("2", 0.75), Some(75.0));
        engine.gen += 1;
        engine.held_pos = Some(0.0);
        {
            let mut shared = engine.sh();
            shared.track = track(3);
            shared.track_generation = engine.gen;
        }
        engine.handle(rx.try_recv().unwrap());
        engine.sync();
        assert_eq!(player.state().position, 0.0);
    }

    #[test]
    fn media_commands_only_play_with_current_focus_and_intent() {
        let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        engine.android_focus = Some(AndroidFocus::default());
        engine.current = crate::api::parse_track(&serde_json::json!({"id": 1, "title": "Track"}));
        engine.loaded = true;
        let send = |engine: &mut Engine, command| {
            engine.handle(Msg::Cmd(command));
            engine.sync();
        };
        let request = |engine: &Engine| engine.android_focus.as_ref().unwrap().current.as_ref().map(|focus| focus.id);

        send(&mut engine, Cmd::Play);
        let first = request(&engine).unwrap();
        send(&mut engine, Cmd::Play);
        assert!(engine.playback_blocked());
        assert_eq!(request(&engine), Some(first));
        send(&mut engine, Cmd::MediaFocus(first, FocusEvent::Lost));
        assert!(engine.playback_blocked());
        assert_eq!(request(&engine), None);

        send(&mut engine, Cmd::Play);
        let second = request(&engine).unwrap();
        assert_ne!(first, second);
        send(&mut engine, Cmd::MediaFocus(first, FocusEvent::Granted));
        assert!(engine.playback_blocked());
        send(&mut engine, Cmd::MediaFocus(second, FocusEvent::Granted));
        assert!(!engine.playback_blocked());
        send(&mut engine, Cmd::MediaFocus(second, FocusEvent::Interrupted));
        send(&mut engine, Cmd::MediaFocus(second, FocusEvent::Interrupted));
        assert!(engine.playback_blocked());
        send(&mut engine, Cmd::MediaFocus(second, FocusEvent::Granted));
        assert!(!engine.playback_blocked());

        send(&mut engine, Cmd::MediaFocus(second, FocusEvent::Interrupted));
        send(&mut engine, Cmd::Pause);
        send(&mut engine, Cmd::Pause);
        send(&mut engine, Cmd::MediaFocus(second, FocusEvent::Granted));
        assert!(engine.playback_blocked());
        assert_eq!(request(&engine), None);

        send(&mut engine, Cmd::Play);
        let third = request(&engine).unwrap();
        send(&mut engine, Cmd::MediaFocus(third, FocusEvent::Granted));
        send(&mut engine, Cmd::MediaFocus(third, FocusEvent::Interrupted));
        send(&mut engine, Cmd::MediaFocus(third, FocusEvent::Lost));
        send(&mut engine, Cmd::MediaFocus(third, FocusEvent::Granted));
        assert!(engine.playback_blocked());
        assert_eq!(request(&engine), None);
    }

    #[test]
    fn dislike_survives_an_earlier_like_reply() {
        let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        let (bg, _jobs) = mpsc::channel();
        e.bg = bg;
        e.api = Some(Api::new(""));
        e.uid = "account".into();
        let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "Track"})).unwrap();
        e.current = Some(track.clone());
        e.toggle_like(track, None);
        e.cmd(Cmd::Dislike(None));
        e.handle(Msg::ReactionFinished { uid: "account".into(), id: "7".into(), seq: 1, kind: Reaction::Like, remove: false, result: Ok(()) });
        assert!(!e.likes.lock().unwrap().contains("7"));
        assert!(e.dislikes.lock().unwrap().contains("7"));
        e.handle(Msg::Likes("account".into(), Ok(vec!["7".into()])));
        assert!(!e.likes.lock().unwrap().contains("7"));
        e.handle(Msg::ReactionFinished { uid: "account".into(), id: "7".into(), seq: 2, kind: Reaction::Dislike,
            remove: false, result: Err("offline".into()) });
        assert!(e.likes.lock().unwrap().contains("7"));
        assert!(!e.dislikes.lock().unwrap().contains("7"));
    }

    #[test]
    fn queued_likes_keep_the_last_saved_state_on_error() {
        let mut e = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        let (bg, _jobs) = mpsc::channel();
        e.bg = bg;
        e.api = Some(Api::new(""));
        e.uid = "account".into();
        let track = crate::api::parse_track(&serde_json::json!({"id": 7, "title": "Track"})).unwrap();
        let reply = |seq, remove, result| Msg::ReactionFinished { uid: "account".into(), id: "7".into(), seq, kind: Reaction::Like, remove, result };
        e.toggle_like(track.clone(), None);
        e.toggle_like(track.clone(), None);
        e.handle(reply(1, false, Ok(())));
        assert!(!e.likes.lock().unwrap().contains("7"));
        e.handle(reply(2, true, Err("offline".into())));
        assert!(e.likes.lock().unwrap().contains("7"));
        e.toggle_like(track, None);
        e.handle(reply(3, true, Ok(())));
        e.handle(Msg::Likes("account".into(), Ok(vec!["7".into(), "9".into()])));
        let likes = e.likes.lock().unwrap();
        assert!(!likes.contains("7"));
        assert!(likes.contains("9"));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires access to the public music catalogue"]
    fn public_catalog_and_preview() {
        let api = Api::guest();
        assert!(!api.search_landing().unwrap().chart.is_empty());
        let search = api.search("Chopin", "all").unwrap();
        assert!(!search.tracks.is_empty());
        assert!(!search.artists.is_empty());
        let album = &search.albums.first().expect("public album").id;
        assert!(!api.album(album).unwrap().1.is_empty());
        let track = crate::api::parse_track(&serde_json::json!({"id":57703, "title":"preview"})).unwrap();
        let (_buf, decoded, _) = load_track(&api, &track, 0, false).unwrap();
        let length = decoded.total_duration().expect("preview length");
        assert!(length > Duration::ZERO && length <= Duration::from_secs(31));
        let samples_per_sec = u64::from(decoded.sample_rate()) * u64::from(decoded.channels());
        let seconds = decoded.count() as f64 / samples_per_sec as f64;
        assert!(seconds > 0.1 && (length.as_secs_f64() - seconds).abs() < 0.5, "expected {length:?}, decoded {seconds}s");
    }

    #[test]
    #[ignore]
    fn stream_and_decode() {
        let api = Api::new("");
        let link = api.stream_url("57703", 0).expect("stream url");
        use std::io::Read;
        let mut bytes = Vec::new();
        api.open_from(&link.url, 0).expect("download").take(crate::stream::MAX_AUDIO_BYTES).read_to_end(&mut bytes).unwrap();
        assert!(bytes.len() > 50_000);
        let dec = Decoded::open(Cursor::new(bytes)).expect("decode");
        let samples = dec.take(44100).count();
        assert!(samples > 1000);
    }
}

#[cfg(test)]
#[test]
fn explicit_filter_survives_repeat_and_previous() {
    let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    let blocked = crate::api::parse_track(&serde_json::json!({"id":1,"title":"E","explicit":true})).unwrap();
    let allowed = crate::api::parse_track(&serde_json::json!({"id":2,"title":"A"})).unwrap();
    let previous = crate::api::ALLOW_EXPLICIT.swap(false, std::sync::atomic::Ordering::Relaxed);
    engine.list = Some(ListPlay { deferred: VecDeque::new(), all: vec![blocked.clone(), allowed.clone()], after: After::Loop });
    engine.repeat = Repeat::All;
    engine.play_from_queue();
    let repeated = engine.current.take().map(|t| t.id);
    engine.history = vec![allowed, blocked];
    engine.prev();
    let previous_track = engine.current.take().unwrap().id;
    let explicit = engine.list.as_ref().unwrap().all[0].clone();
    engine.list.as_mut().unwrap().all = vec![explicit.clone()];
    engine.list.as_mut().unwrap().after = After::Wave(Source::Wave);
    engine.repeat = Repeat::Off;
    engine.queue = VecDeque::from([explicit]);
    engine.play_from_queue();
    engine.set_allow_explicit(true);
    engine.cmd(Cmd::PlayPause);
    let resumed = engine.current.take().map(|t| t.id);
    crate::api::ALLOW_EXPLICIT.store(false, std::sync::atomic::Ordering::Relaxed);
    let kept = engine.list.as_ref().unwrap().all[0].clone();
    let mut other = kept.clone();
    other.id = "3".into();
    engine.current = Some(kept.clone());
    engine.cmd(Cmd::PlayList { source: Source::Wave, tracks: vec![other, kept], start: 1, after: After::Loop });
    let still = engine.current.as_ref().map(|t| t.id.clone());
    let told = engine.sh().error.is_some();
    crate::api::ALLOW_EXPLICIT.store(previous, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(still.as_deref(), Some("1"));
    assert!(told);
    assert_eq!(resumed.as_deref(), Some("1"));
    assert_eq!(repeated.as_deref(), Some("2"));
    assert_eq!(previous_track, "2");
}

#[cfg(test)]
#[test]
fn wave_drops_list_repeat_and_keeps_track_repeat() {
    let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
    engine.repeat = Repeat::All;
    engine.cmd(Cmd::Wave(Source::Wave));
    let after_list = engine.repeat;
    engine.cmd(Cmd::Repeat(Repeat::One));
    engine.cmd(Cmd::Wave(Source::Seed { station: "activity:road-trip".into(), header: String::new(), title: String::new() }));
    assert_eq!(after_list, Repeat::Off);
    assert_eq!(engine.repeat, Repeat::One);
}
