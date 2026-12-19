
use base64::Engine as _;
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::Method;
use serde_json::{json, Value};
use sha2::Sha256;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::client::{media_client, media_url, token_allowed, ANDROID_CLIENT, API_BASE as BASE, MP3_SALT, SIGN_KEY};
use crate::stream::{AUDIO_TOO_LARGE, MAX_AUDIO_BYTES};

pub const WAVE: &str = "user:onyourwave";
pub const STOPPED: &str = "остановлено";
const STREAM_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const LOGIN_REQUIRED: &str = "Сессия истекла. Войдите в Яндекс ID ещё раз.";
pub(crate) const ACCOUNT_DENIED: &str = "Яндекс не разрешил доступ. Проверьте права приложения.";
const METADATA_TIMEOUT: Duration = Duration::from_secs(25);
const ACCOUNT_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_METADATA: u64 = 32 * 1024 * 1024;

fn read_metadata(body: impl std::io::Read, size: Option<u64>, limit: u64) -> Res<String> {
    use std::io::Read as _;
    const LARGE: &str = "Ответ сервера слишком большой";
    if size.is_some_and(|len| len > limit) { return Err(LARGE.into()); }
    let mut bytes = Vec::new();
    body.take(limit + 1).read_to_end(&mut bytes).map_err(|_| "сеть: ответ прерван".to_string())?;
    if bytes.len() as u64 > limit { return Err(LARGE.into()); }
    String::from_utf8(bytes).map_err(|_| "Некорректная кодировка ответа".into())
}

pub type Res<T> = Result<T, String>;

pub static QUALITY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn pic(uri: &str, size: u32) -> String {
    let uri = uri.trim().trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("//");
    let uri = promotion_image(uri).unwrap_or(uri);
    let size = if uri.contains("/get-music-misc/") {
        [30, 40, 50, 75, 80, 100, 150, 160, 200, 300, 400, 460, 600, 700, 800, 1000].into_iter().find(|&s| s >= size).unwrap_or(1000)
    } else if uri.contains("/get-music-feed-promotion/") {
        if size <= 400 { 400 } else { 800 }
    } else {
        [50, 100, 200, 300, 400, 600, 1000].into_iter().find(|&s| s >= size).unwrap_or(1000)
    };
    format!("https://{}", uri.replace("%%", &format!("{size}x{size}")))
}

fn promotion_image(uri: &str) -> Option<&str> {
    let nested = uri.strip_prefix("avatars.yandex.net/get-music-feed-promotion/")?;
    let nested = nested.strip_prefix("https://").or_else(|| nested.strip_prefix("https:/"))?;
    let image = nested.strip_suffix("/%%")?;
    let path = image.strip_prefix("avatars.yandex.net/get-music-misc/")?;
    let (bucket, file) = path.strip_suffix("/orig")?.split_once('/')?;
    if bucket.is_empty() || file.is_empty() || !bucket.bytes().all(|byte| byte.is_ascii_digit())
        || !file.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return None;
    }
    Some(image)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub id: String,
    pub name: String,
    pub cover: Option<String>,
    pub cutout: Option<String>,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub various: bool,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub decomposed: Vec<Named>,
}

#[derive(Clone, Debug)]
struct PlaylistSlot {
    revision: u64,
    index: usize,
    album: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Track {
    playlist_slot: Option<Box<PlaylistSlot>>,
    pub id: String,
    pub album_id: Option<String>,
    pub title: String,
    pub version: String,
    pub artists: String,
    pub artist_list: Vec<Named>,
    pub duration_ms: u64,
    pub cover: Option<String>,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub cutout: Option<String>,
    pub explicit: bool,
    pub lyrics: bool,
    pub best: bool,
    pub color: Option<[u8; 3]>,
    pub album_title: String,
    pub year: Option<u32>,
    pub position: Option<u32>,
    pub batch_id: String,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub mood: Option<Mood>,
    pub kind: String,
    pub disk: Option<u32>,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub pub_date: Option<chrono::NaiveDate>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub struct Mood {
    pub hue: f32,
    pub energy: f32,
}

impl Track {
    pub fn detached(mut self) -> Self {
        self.playlist_slot = None;
        self
    }

    pub fn is_episode(&self) -> bool {
        self.kind == "podcast-episode"
    }

    pub fn is_chapter(&self) -> bool {
        self.kind == "audiobook"
    }

    pub fn full_id(&self) -> String {
        match &self.album_id {
            Some(a) => format!("{}:{}", self.id, a),
            None => self.id.clone(),
        }
    }

    pub fn cover_url(&self, size: u32) -> Option<String> {
        self.cover.as_deref().map(|c| pic(c, size))
    }

    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn cutout_url(&self) -> Option<String> {
        let main = self.artist_list.first()?;
        let uri = self.cutout.as_deref().or(main.cutout.as_deref())?;
        Some(format!("https://{}", uri.trim_start_matches("https://").replace("%%", "orig")))
    }
}

#[derive(Clone, Debug)]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub cover: Option<String>,
    pub color: Option<[u8; 3]>,
}

#[derive(Clone, Debug)]
pub struct Album {
    pub id: String,
    pub title: String,
    pub artists: String,
    pub year: Option<u32>,
    pub kind: String,
    pub cover: Option<String>,
    pub likes: u64,
    pub label: String,
    pub label_id: Option<NonZeroU64>,
    pub artist_cover: Option<String>,
    pub artist_list: Vec<Named>,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub about: Option<Box<AlbumAbout>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(target_os = "android", allow(dead_code))]
pub struct AlbumAbout {
    pub description: String,
    pub explicit: bool,
    pub duration_sec: u64,
    pub labels: Vec<(Option<NonZeroU64>, String)>,
}

#[derive(Clone, Debug)]
pub struct Playlist {
    pub uid: String,
    pub kind: String,
    pub title: String,
    pub owner: String,
    pub covers: Vec<String>,
    pub description: String,
    pub modified: String,
    pub color: Option<[u8; 3]>,
    pub likes: u64,
    pub login: String,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub track_count: u64,
}

#[derive(Clone, Debug)]
pub struct TopArtist {
    pub artist: Artist,
    pub seconds: u64,
    pub position: u32,
    pub progress: String,
}

#[derive(Clone, Debug, Default)]
pub struct Collection {
    pub likes_count: u64,
    pub likes_cover: Option<String>,
    pub likes_preview: Vec<Track>,
    pub top_artists: Arc<[TopArtist]>,
    pub playlist_tabs: Arc<[(String, Vec<Playlist>)]>,
    pub album_tabs: Arc<[(String, Vec<Album>)]>,
}

#[derive(Clone, Debug)]
pub struct WheelItem {
    pub name: String,
    pub description: String,
    pub cover: Option<String>,
    pub round: bool,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub control_accent: bool,
    pub seeds: Vec<String>,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub color: Option<[u8; 3]>,
}

impl WheelItem {
    pub fn station(&self) -> Option<String> {
        let seed = self.seeds.first().filter(|s| s.as_str() != WAVE)?;
        Some(match seed.split_once(':') {
            Some(("artist-tracks", id)) => format!("artist:{id}"),
            _ => seed.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    pub title: String,
    pub subtitle: String,
    pub cover: Option<String>,
    pub round: bool,
    pub target: String,
}

impl Playlist {
    pub fn seed(&self) -> String {
        format!("playlist:{}_{}", self.uid, self.kind)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Search {
    pub tracks: Vec<Track>,
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub playlists: Vec<Playlist>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SyncLine {
    pub from: f32,
    pub to: Option<f32>,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct Lyrics {
    pub synced: Vec<SyncLine>,
    pub source: String,
    pub text: Vec<String>,
    pub writers: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackInfo {
    pub short_description: String,
    pub album_id: Option<String>,
    pub album_title: String,
}

pub fn parse_credits(v: &Value) -> Vec<(String, String)> {
    v.get("credits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let title = c.get("title")?.as_str()?.trim();
            let value = c.get("value")?.as_str()?.trim();
            (!title.is_empty() && !value.is_empty()).then(|| (title.to_string(), value.to_string()))
        })
        .collect()
}

pub fn plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('>') else {
            out.push_str(&rest[i..]);
            rest = "";
            break;
        };
        let tag = rest[i + 1..i + j].trim_start_matches('/').to_ascii_lowercase();
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        if matches!(name, "br" | "p" | "div" | "li") && !out.ends_with('\n') && !out.is_empty() {
            out.push('\n');
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    let out = out
        .replace("&nbsp;", "\u{a0}")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&laquo;", "«")
        .replace("&raquo;", "»")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    out.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string()
}

pub enum WaveSession {
    New,
    Tuned(Vec<String>),
    Next(String),
    Clone(String),
}

#[derive(Clone, Debug)]
pub struct WaveSettingGroup {
    pub name: String,
    pub kind: &'static str,
    pub options: Vec<WaveSettingOption>,
}

#[derive(Clone, Debug)]
pub struct WaveSettingOption {
    pub name: String,
    pub seed: String,
    pub any: bool,
}

pub struct Batch {
    pub tracks: Vec<Track>,
    pub liked: Vec<String>,
    pub batch_id: String,
    pub session: String,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub uid: String,
    pub login: String,
    pub has_plus: bool,
}

#[derive(Clone)]
pub struct Api {
    #[cfg(test)]
    test_base: Option<String>,
    http: Client,
    token: String,
    guest: bool,
}

fn s(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(crate) fn str_of(v: &Value, key: &str) -> String {
    s(v.get(key)).unwrap_or_default()
}

pub(crate) fn hex_color(v: Option<&Value>) -> Option<[u8; 3]> {
    let h = v?.as_str()?.trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(h, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

fn artists_of(v: &Value) -> Vec<Named> {
    v.get("artists").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(named).collect()).unwrap_or_default()
}

fn named(x: &Value) -> Option<Named> {
    let decomposed = x.get("decomposed").and_then(|d| d.as_array()).map(|d| {
        d.windows(2).filter(|w| w[0].is_string()).filter_map(|w| named(&w[1])).collect()
    });
    Some(Named {
        id: s(x.get("id")).unwrap_or_default(),
        name: x.get("name")?.as_str()?.to_string(),
        cover: x.pointer("/cover/uri").and_then(|u| u.as_str()).map(String::from),
        cutout: x.pointer("/cutoutCover/uri").and_then(|u| u.as_str()).map(String::from),
        various: x.get("various").and_then(|v| v.as_bool()).unwrap_or(false),
        decomposed: decomposed.unwrap_or_default(),
    })
}

fn join_names(a: &[Named]) -> String {
    a.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn playlist_entry_track(item: &Value, mut track: Track, revision: Option<u64>, index: usize) -> Track {
    track.playlist_slot = revision.map(|revision| Box::new(PlaylistSlot { revision, index, album: s(item.get("albumId")) }));
    track
}

fn playlist_remove_index(list: &Value, track: &Track) -> Res<usize> {
    let items = list.get("tracks").and_then(Value::as_array).ok_or("нет списка треков")?;
    let Some(slot) = track.playlist_slot.as_ref() else {
        return items
            .iter()
            .position(|item| s(item.get("id")).or_else(|| s(item.pointer("/track/id"))).as_ref() == Some(&track.id))
            .ok_or_else(|| "трека нет в плейлисте".into());
    };
    if list.get("revision").and_then(Value::as_u64) != Some(slot.revision) {
        return Err("Плейлист изменился. Выберите трек ещё раз после обновления".into());
    }
    let item = items.get(slot.index).ok_or("трек уже отсутствует в плейлисте")?;
    let id = s(item.get("id")).or_else(|| s(item.pointer("/track/id")));
    if id.as_ref() != Some(&track.id) || s(item.get("albumId")) != slot.album {
        return Err("Запись плейлиста изменилась. Обновите список".into());
    }
    Ok(slot.index)
}

#[cfg(test)]
#[test]
fn removal_uses_unfiltered_server_order() {
    let track = parse_track(&json!({"id": 7, "title": "A"})).unwrap();
    let list = json!({"revision":12,"tracks":[{"id":1,"available":false},{"id":7,"albumId":3},{"id":7,"albumId":3}]});
    let selected = playlist_entry_track(&list["tracks"][2], track.clone(), Some(12), 2);
    assert_eq!(playlist_remove_index(&list, &selected), Ok(2));
    let mut changed = list.clone();
    changed["revision"] = json!(13);
    assert!(playlist_remove_index(&changed, &selected).is_err());
    assert_eq!(playlist_remove_index(&list, &track), Ok(1));
}

#[cfg(test)]
#[test]
fn track_cover_falls_back_to_nonempty_album_artwork() {
    let mut track = json!({
        "id": 42,
        "title": "Track",
        "coverUri": " ",
        "albums": [{"coverUri": "avatars.yandex.net/get-music-content/42/%%"}],
    });
    let cover = parse_track(&track).unwrap().cover_url(96).unwrap();
    assert_eq!(cover, "https://avatars.yandex.net/get-music-content/42/100x100");
    track["coverUri"] = json!("avatars.yandex.net/get-music-content/track/%%");
    assert_eq!(parse_track(&track).unwrap().cover_url(380).unwrap(), "https://avatars.yandex.net/get-music-content/track/400x400");
    assert_eq!(track_cover_uris(&track).collect::<Vec<_>>(), [
        "avatars.yandex.net/get-music-content/track/%%",
        "avatars.yandex.net/get-music-content/42/%%",
    ]);
}

fn track_cover_uris(v: &Value) -> impl Iterator<Item = &str> {
    let albums = v.get("albums").and_then(Value::as_array).into_iter().flatten();
    v.get("coverUri").into_iter()
        .chain(albums.clone().filter_map(|album| album.get("coverUri")))
        .chain(v.get("ogImage"))
        .chain(albums.filter_map(|album| album.get("ogImage")))
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|uri| !uri.is_empty())
}

pub(crate) fn parse_track(v: &Value) -> Option<Track> {
    if v.get("available").and_then(|x| x.as_bool()) == Some(false) {
        return None;
    }
    let id = s(v.get("id"))?;
    let title = v.get("title")?.as_str()?.to_string();
    let version = str_of(v, "version");
    let artist_list = artists_of(v);
    let album = v.get("albums").and_then(|a| a.as_array()).and_then(|a| a.first());
    let cover = track_cover_uris(v).next().map(String::from);
    let li = v.get("lyricsInfo");
    let flag = |k: &str| li.and_then(|l| l.get(k)).and_then(|x| x.as_bool()).unwrap_or(false);
    Some(Track {
        playlist_slot: None,
        id,
        album_id: album.and_then(|a| s(a.get("id"))),
        title,
        version,
        artists: join_names(&artist_list),
        artist_list,
        duration_ms: v.get("durationMs").and_then(|d| d.as_u64()).unwrap_or(0),
        cover,
        cutout: v.pointer("/cutoutCover/uri").and_then(|c| c.as_str()).map(String::from),
        explicit: v.get("contentWarning").and_then(|c| c.as_str()) == Some("explicit")
            || v.get("explicit").and_then(|c| c.as_bool()).unwrap_or(false),
        lyrics: flag("hasAvailableSyncLyrics") || flag("hasAvailableTextLyrics"),
        best: album.and_then(|a| a.get("bests")).and_then(Value::as_array).is_some_and(|b| b.iter().any(|x| s(Some(x)) == s(v.get("id")))),
        color: hex_color(v.pointer("/derivedColors/average")),
        album_title: album.map(|a| str_of(a, "title")).unwrap_or_default(),
        year: album.and_then(|a| a.get("year")).and_then(|y| y.as_u64()).map(|y| y as u32),
        position: album.and_then(|a| a.pointer("/trackPosition/index")).and_then(|y| y.as_u64()).map(|y| y as u32),
        batch_id: String::new(),
        mood: mood_of(v),
        kind: str_of(v, "type"),
        disk: None,
        pub_date: v.get("pubDate").and_then(Value::as_str).and_then(local_day),
    })
}

fn local_day(iso: &str) -> Option<chrono::NaiveDate> {
    match chrono::DateTime::parse_from_rfc3339(iso) {
        Ok(t) => Some(t.with_timezone(&chrono::Local).date_naive()),
        Err(_) => chrono::NaiveDate::parse_from_str(iso.get(..10)?, "%Y-%m-%d").ok(),
    }
}

fn album_tracks(v: &Value) -> Vec<Track> {
    let vols: Vec<&Vec<Value>> = v.get("volumes").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_array).collect();
    let bests: Vec<String> = v.get("bests").and_then(Value::as_array).into_iter().flatten().filter_map(|x| s(Some(x))).collect();
    let mut tracks: Vec<Track> = Vec::new();
    for (k, vol) in vols.iter().enumerate() {
        let start = tracks.len();
        tracks.extend(vol.iter().filter_map(parse_track).map(|mut t| {
            t.best |= bests.contains(&t.id);
            t
        }));
        if vols.len() > 1 {
            if let Some(first) = tracks.get_mut(start) {
                let number = vol.first().and_then(|t| t.pointer("/albums/0/trackPosition/volume")).and_then(Value::as_u64);
                first.disk = Some(number.map_or(k as u32 + 1, |n| n as u32));
            }
        }
    }
    tracks
}

fn mood_of(v: &Value) -> Option<Mood> {
    let p = v.get("trackParameters")?;
    let f = |k: &str| p.get(k).and_then(|x| x.as_f64()).map(|x| x as f32);
    Some(Mood { hue: f("hue")?, energy: f("energy").unwrap_or(0.5) })
}

pub(crate) fn parse_artist(v: &Value) -> Option<Artist> {
    Some(Artist {
        id: s(v.get("id"))?,
        name: v.get("name")?.as_str()?.to_string(),
        cover: ["/cover/uri", "/coverUri", "/ogImage"]
            .into_iter()
            .filter_map(|path| v.pointer(path).and_then(Value::as_str))
            .map(str::trim)
            .find(|uri| !uri.is_empty())
            .map(String::from),
        color: hex_color(v.pointer("/derivedColors/average")),
    })
}

pub(crate) fn parse_album(v: &Value) -> Option<Album> {
    let artist_list = artists_of(v);
    Some(Album {
        id: s(v.get("id"))?,
        title: v.get("title")?.as_str()?.to_string(),
        artists: join_names(&artist_list),
        artist_list,
        year: v
            .get("year")
            .and_then(|y| y.as_u64())
            .and_then(|y| u32::try_from(y).ok())
            .or_else(|| v.get("releaseDate").and_then(|d| d.as_str()).and_then(|d| d.get(..4)).and_then(|y| y.parse().ok())),
        kind: s(v.get("type")).or_else(|| s(v.get("albumType"))).unwrap_or_default(),
        cover: v
            .get("coverUri")
            .or_else(|| v.pointer("/cover/uri"))
            .and_then(|c| c.as_str())
            .map(String::from),
        likes: v.get("likesCount").and_then(|c| c.as_u64()).unwrap_or(0),
        label: v.pointer("/labels/0/name").and_then(|l| l.as_str()).unwrap_or("").to_string(),
        label_id: v.pointer("/labels/0/id").and_then(label_id),
        artist_cover: v.pointer("/artists/0/cover/uri").and_then(|u| u.as_str()).map(String::from),
        about: matches!(str_of(v, "type").as_str(), "podcast" | "audiobook" | "fairy-tale").then(|| {
            Box::new(AlbumAbout {
                description: plain_text(&str_of(v, "description")),
                explicit: str_of(v, "contentWarning") == "explicit",
                duration_sec: v.get("durationSec").and_then(Value::as_u64).unwrap_or(0),
                labels: v
                    .get("labels")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|l| match l.as_str() {
                        Some(name) => Some((None, name.to_string())),
                        None => Some((l.get("id").and_then(label_id), l.get("name")?.as_str()?.to_string())),
                    })
                    .collect(),
            })
        }),
    })
}

fn label_id(id: &Value) -> Option<NonZeroU64> {
    match id.as_str() {
        Some(id) => id.parse().ok(),
        None => id.as_u64().and_then(NonZeroU64::new),
    }
}

pub(crate) fn parse_playlist(v: &Value) -> Option<Playlist> {
    let cover = v.get("cover");
    let mut covers: Vec<String> = Vec::new();
    if let Some(c) = cover {
        if let Some(u) = c.get("uri").and_then(|u| u.as_str()) {
            covers.push(u.to_string());
        } else if let Some(items) = c.get("itemsUri").and_then(|i| i.as_array()) {
            covers.extend(items.iter().filter_map(|i| i.as_str()).take(4).map(String::from));
        }
    }
    if covers.is_empty() {
        if let Some(og) = v.get("ogImage").and_then(|o| o.as_str()) {
            covers.push(og.to_string());
        }
    }
    let owner = v.get("owner");
    Some(Playlist {
        uid: s(v.get("uid")).or_else(|| s(owner?.get("uid")))?,
        kind: s(v.get("kind"))?,
        title: str_of(v, "title"),
        owner: owner.map(|o| str_of(o, "name")).filter(|n| !n.is_empty()).or_else(|| owner.map(|o| str_of(o, "login"))).unwrap_or_default(),
        covers,
        description: str_of(v, "description"),
        modified: str_of(v, "modified"),
        color: hex_color(v.pointer("/derivedColors/average")),
        likes: v.get("likesCount").and_then(|c| c.as_u64()).unwrap_or(0),
        login: owner.map(|o| str_of(o, "login")).unwrap_or_default(),
        track_count: v.get("trackCount").and_then(|c| c.as_u64()).unwrap_or(0),
    })
}

static LANG: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

pub static LESS_AI: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub static ALLOW_EXPLICIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub static ADD_TO_END: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn allow_explicit() -> bool {
    ALLOW_EXPLICIT.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn iso_now() -> String {
    let d = now();
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        d.subsec_millis()
    )
}

pub fn session_event(
    kind: &str,
    track: Option<&str>,
    played: Option<f64>,
    length: Option<f64>,
    batch_id: &str,
    from: &str,
) -> Value {
    let mut event = json!({ "type": kind, "timestamp": iso_now() });
    if kind == "radioStarted" {
        event["from"] = json!(from);
    }
    if let Some(t) = track {
        event["trackId"] = json!(t);
    }
    if let Some(p) = played {
        event["totalPlayedSeconds"] = json!(p);
    }
    if let Some(l) = length {
        event["trackLengthSeconds"] = json!(l);
    }
    let mut body = json!({ "event": event, "from": from });
    if !batch_id.is_empty() && kind != "radioStarted" {
        body["batchId"] = json!(batch_id);
    }
    body
}

fn parse_batch(v: &Value, session: String) -> Res<Batch> {
    let batch_id = str_of(v, "batchId");
    let mut tracks = Vec::new();
    let mut liked = Vec::new();
    for it in v.get("sequence").and_then(|s| s.as_array()).into_iter().flatten() {
        if let Some(mut t) = it.get("track").and_then(parse_track) {
            t.batch_id = batch_id.clone();
            if it.get("liked").and_then(|x| x.as_bool()) == Some(true) {
                liked.push(t.id.clone());
            }
            tracks.push(t);
        }
    }
    if tracks.is_empty() {
        return Err("волна вернула пустой список".into());
    }
    Ok(Batch { tracks, liked, batch_id, session })
}

pub fn set_lang(l: &str) {
    *LANG.write().unwrap() = l.to_string();
}

fn lang() -> String {
    let l = LANG.read().unwrap();
    if l.is_empty() { "ru".into() } else { l.clone() }
}

fn release_date(iso: &str) -> String {
    const MONTHS: [&str; 12] = [
        "января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря",
    ];
    let n = |r: std::ops::Range<usize>| iso.get(r).and_then(|s| s.parse::<u32>().ok());
    let (Some(mut y), Some(mut m), Some(mut d)) = (n(0..4), n(5..7), n(8..10)) else { return String::new() };
    if !(1..=12).contains(&m) {
        return String::new();
    }
    if n(11..13).unwrap_or(0) + 3 >= 24 {
        let days = match m {
            2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        d += 1;
        if d > days {
            d = 1;
            m += 1;
            if m > 12 {
                m = 1;
                y += 1;
            }
        }
    }
    format!("{d} {} {y} г.", MONTHS[m as usize - 1])
}

pub fn album_card(a: &Album) -> Card {
    let year = a.year.map(|y| y.to_string()).unwrap_or_default();
    let kind = album_kind_word(&a.kind);
    Card {
        title: a.title.clone(),
        subtitle: a.artists.clone(),
        year: match (year.is_empty(), kind) {
            (_, "Альбом") => year,
            (true, k) => k.to_string(),
            (false, k) => format!("{year} · {k}"),
        },
        likes: None,
        covers: a.cover.iter().cloned().collect(),
        round: false,
        explicit: false,
        target: format!("album:{}", a.id),
        kind: a.kind.clone(),
    }
}

pub fn playlist_card(p: &Playlist) -> Card {
    Card {
        title: p.title.clone(),
        subtitle: String::new(),
        year: String::new(),
        likes: None,
        covers: p.covers.clone(),
        round: false,
        explicit: false,
        target: format!("playlist:{}:{}", p.uid, p.kind),
        kind: String::new(),
    }
}

pub fn artist_card(a: &Artist) -> Card {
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

fn release_card(v: &Value) -> Option<Card> {
    let rel = v.get("release")?;
    let al = merged(rel, "album")?;
    let a = parse_album(&al)?;
    let meta: Vec<String> = [release_date(&str_of(rel, "releaseDate")), album_kind_word(&a.kind).to_string()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    Some(Card {
        title: a.title.clone(),
        subtitle: a.artists.clone(),
        year: meta.join(" · "),
        likes: None,
        covers: a.cover.iter().cloned().collect(),
        round: false,
        explicit: false,
        target: format!("album:{}", a.id),
        kind: a.kind.clone(),
    })
}

pub fn album_kind_word(kind: &str) -> &'static str {
    match kind {
        "single" => "Сингл",
        "compilation" => "Сборник",
        "podcast" => "Подкаст",
        "audiobook" => "Аудиокнига",
        _ => "Альбом",
    }
}

fn parse_pin(v: &Value) -> Option<Pin> {
    let d = v.get("data")?;
    let cover = |p: &str| d.pointer(p).and_then(|u| u.as_str()).map(String::from);
    Some(match v.get("type")?.as_str()? {
        "album_item" => Pin {
            title: str_of(d, "title"),
            subtitle: album_kind_word(&str_of(d, "albumType")).into(),
            cover: cover("/cover/uri"),
            round: false,
            target: format!("album:{}", s(d.get("id"))?),
        },
        "playlist_item" => Pin {
            title: str_of(d, "title"),
            subtitle: "Плейлист".into(),
            cover: cover("/cover/uri"),
            round: false,
            target: format!("playlist:{}:{}", s(d.get("uid"))?, s(d.get("kind"))?),
        },
        "artist_item" => Pin {
            title: str_of(d, "name"),
            subtitle: "Артист".into(),
            cover: cover("/cover/uri"),
            round: true,
            target: format!("artist:{}", s(d.get("id"))?),
        },
        "wave_item" => Pin {
            title: str_of(d, "title"),
            subtitle: str_of(d, "header"),
            cover: cover("/agent/cover/uri").or_else(|| cover("/backgroundImageUrl")),
            round: true,
            target: format!("station:{}", str_of(d, "stationId")),
        },
        other => {
            crate::config::log(format!("закреп неизвестного типа {other}"));
            return None;
        }
    })
}

pub(crate) fn merged(data: &Value, key: &str) -> Option<Value> {
    let mut v = data.get(key)?.clone();
    if let Some(obj) = v.as_object_mut() {
        for k in ["artists", "releaseDate", "likesCount", "trackCount"] {
            if !obj.contains_key(k) {
                if let Some(x) = data.get(k) {
                    obj.insert(k.to_string(), x.clone());
                }
            }
        }
    }
    Some(v)
}

#[derive(Clone, Debug)]
pub struct Card {
    pub title: String,
    pub subtitle: String,
    pub year: String,
    pub likes: Option<u64>,
    pub covers: Vec<String>,
    pub round: bool,
    pub explicit: bool,
    pub target: String,
    pub kind: String,
}

pub fn parse_card(it: &Value) -> Option<Card> {
    let d = it.get("data")?;
    let explicit = |v: &Value| v.get("contentWarning").and_then(|c| c.as_str()) == Some("explicit");
    Some(match it.get("type")?.as_str()? {
        "album_item" => {
            let v = merged(d, "album")?;
            let a = parse_album(&v)?;
            Card {
                title: a.title.clone(),
                subtitle: a.artists.clone(),
                year: a.year.map(|y| y.to_string()).unwrap_or_default(),
                likes: None,
                covers: a.cover.iter().cloned().collect(),
                round: false,
                explicit: explicit(&v),
                target: format!("album:{}", a.id),
                kind: a.kind.clone(),
            }
        }
        "liked_playlist_item" | "playlist_item" => {
            let v = merged(d, "playlist")?;
            let p = parse_playlist(&v)?;
            Card {
                title: p.title.clone(),
                subtitle: String::new(),
                year: String::new(),
                likes: d.get("likesCount").and_then(|x| x.as_u64()),
                covers: p.covers.clone(),
                round: false,
                explicit: false,
                target: format!("playlist:{}:{}", p.uid, p.kind),
                kind: String::new(),
            }
        }
        "artist_item" => {
            let a = parse_artist(d.get("artist")?)?;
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
        "track_item" => {
            let t = parse_track(d.get("track")?)?;
            Card {
                title: t.title.clone(),
                subtitle: t.artists.clone(),
                year: String::new(),
                likes: None,
                covers: t.cover.iter().cloned().collect(),
                round: false,
                explicit: t.explicit,
                target: match &t.album_id {
                    Some(a) => format!("album:{a}"),
                    None => format!("track:{}", t.id),
                },
                kind: String::new(),
            }
        }
        "mix_card_item" => Card {
            title: str_of(d, "title"),
            subtitle: String::new(),
            year: String::new(),
            likes: None,
            covers: d
                .get("covers")
                .and_then(|c| c.as_array())
                .map(|a| a.iter().filter_map(|c| c.get("uri")?.as_str().map(String::from)).collect())
                .unwrap_or_default(),
            round: false,
            explicit: false,
            target: d.pointer("/action/weblink").and_then(|w| w.as_str()).map(crate::landing::web_target).unwrap_or_default(),
            kind: String::new(),
        },
        _ => return None,
    })
}

fn cards(v: &Value) -> Vec<Card> {
    v.get("items").and_then(|i| i.as_array()).map(|a| a.iter().filter_map(parse_card).collect()).unwrap_or_default()
}

#[derive(Clone, Debug)]
pub struct ChartTrack {
    pub track: Track,
    pub position: u32,
    pub progress: String,
}

#[derive(Clone, Debug, Default)]
pub struct SearchLanding {
    pub suggestions: Vec<String>,
    pub mixes: Vec<Card>,
    pub missed: Vec<Card>,
    pub new_playlists: Vec<Card>,
    pub chart: Vec<ChartTrack>,
    pub history: Vec<Card>,
}

#[derive(Clone, Debug, Default)]
pub struct ArtistFull {
    pub id: String,
    pub name: String,
    pub cover: Option<String>,
    pub color: Option<[u8; 3]>,
    pub listeners: Option<u64>,
    pub popular: Vec<Track>,
    pub familiar_tracks: u64,
    pub familiar_albums: u64,
    pub studio: Vec<Card>,
    pub albums: Vec<Card>,
    pub playlists: Vec<Card>,
    pub compilations: Vec<Card>,
    pub similar: Vec<Card>,
    pub release: Option<Card>,
}

fn tabs<T>(v: &Value, key: &str, f: fn(&Value) -> Option<T>) -> Vec<(String, Vec<T>)> {
    v.get("tabs")
        .and_then(|t| t.as_array())
        .map(|tabs| {
            tabs.iter()
                .map(|t| {
                    let items = t
                        .get("items")
                        .and_then(|i| i.as_array())
                        .map(|a| a.iter().filter_map(|i| f(&merged(i.get("data")?, key)?)).collect())
                        .unwrap_or_default();
                    (str_of(t, "title"), items)
                })
                .filter(|(_, items): &(String, Vec<T>)| !items.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_top_artist(v: &Value) -> Option<TopArtist> {
    Some(TopArtist {
        artist: parse_artist(v.get("artist")?)?,
        seconds: v.get("listenTimeSeconds").and_then(|x| x.as_u64()).unwrap_or(0),
        position: v.pointer("/top/position").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
        progress: v.pointer("/top/progress").and_then(|x| x.as_str()).unwrap_or("same").to_string(),
    })
}

fn results<T>(v: &Value, key: &str, f: fn(&Value) -> Option<T>) -> Vec<T> {
    v.pointer(&format!("/{key}/results"))
        .and_then(|r| r.as_array())
        .map(|a| a.iter().filter_map(f).collect())
        .unwrap_or_default()
}

fn parse_lrc(text: &str) -> Vec<SyncLine> {
    fn stamp(line: &str) -> Option<(f32, &str)> {
        let rest = line.trim_start().strip_prefix('[')?;
        let end = rest.find(']')?;
        let (m, sec) = rest[..end].split_once(':')?;
        let m: f32 = if m.is_empty() { 0.0 } else { m.parse().ok()? };
        let sec: f32 = if sec.is_empty() { 0.0 } else { sec.parse().ok()? };
        Some((m * 60.0 + sec, &rest[end + 1..]))
    }
    let tagged: Vec<(f32, &str)> = text.lines().filter_map(stamp).collect();
    let mut out = Vec::new();
    for (i, (from, rest)) in tagged.iter().enumerate() {
        if rest.is_empty() {
            continue;
        }
        out.push(SyncLine { from: *from, to: tagged.get(i + 1).map(|n| n.0), text: rest.trim().to_string() });
    }
    out
}

fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

fn sign(msg: &str) -> Res<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(SIGN_KEY.as_bytes()).map_err(|e| e.to_string())?;
    mac.update(msg.as_bytes());
    Ok(base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes()))
}

fn xml_tag<'a>(xml: &'a str, name: &str) -> Res<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open).ok_or(format!("нет <{name}> в download-info"))? + open.len();
    let end = xml[start..].find(&close).ok_or(format!("нет </{name}>"))? + start;
    Ok(&xml[start..end])
}

fn direct_mp3(xml: &str) -> Res<String> {
    let host = xml_tag(xml, "host")?;
    let path = xml_tag(xml, "path")?;
    let ts = xml_tag(xml, "ts")?;
    let sg = xml_tag(xml, "s")?;
    let digest = Md5::digest(format!("{MP3_SALT}{}{sg}", path.get(1..).unwrap_or("")).as_bytes());
    let hash: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("https://{host}/get-mp3/{hash}/{ts}{path}"))
}

#[derive(PartialEq, Eq)]
struct VariantKey {
    codec: String,
    bitrate: u64,
    preview: bool,
}

fn variant_key(x: &Value) -> VariantKey {
    VariantKey {
        codec: x.get("codec").and_then(|c| c.as_str()).unwrap_or("mp3").to_string(),
        bitrate: x.get("bitrateInKbps").and_then(|b| b.as_u64()).unwrap_or(0),
        preview: x.get("preview").and_then(|p| p.as_bool()).unwrap_or(false),
    }
}

fn find_variant<'a>(arr: &'a [Value], key: &VariantKey) -> Option<&'a Value> {
    arr.iter().find(|x| variant_key(x) == *key)
}

fn pick_preview(arr: &[Value]) -> Option<&Value> {
    arr.iter()
        .filter(|item| item.get("preview").and_then(Value::as_bool) == Some(true))
        .max_by_key(|item| (item["codec"] == "mp3", item["bitrateInKbps"].as_u64().unwrap_or_default()))
}

fn pick_variant(arr: &[Value], quality: u8) -> Option<&Value> {
    let rank = |x: &&Value| {
        (
            !x.get("preview").and_then(|p| p.as_bool()).unwrap_or(false),
            x.get("bitrateInKbps").and_then(|b| b.as_u64()).unwrap_or(0),
        )
    };
    let mp3 = || arr.iter().filter(|x| x.get("codec").and_then(|c| c.as_str()) == Some("mp3"));
    let full = |x: &&Value| !x.get("preview").and_then(|p| p.as_bool()).unwrap_or(false);
    let bitrate = |x: &&Value| x.get("bitrateInKbps").and_then(|b| b.as_u64()).unwrap_or(0);
    match quality {
        2 => mp3().filter(full).min_by_key(bitrate),
        1 => mp3().filter(full).filter(|x| bitrate(x) <= 192).max_by_key(bitrate),
        _ => None,
    }
    .or_else(|| mp3().max_by_key(rank))
    .or_else(|| arr.iter().max_by_key(rank))
}

pub struct StreamUrl {
    pub url: String,
    pub format: String,
    again: Again,
}

impl StreamUrl {
    pub(crate) fn preview_duration(&self, bytes: Option<u64>) -> Option<Duration> {
        let Again::Variant(key) = &self.again else { return None };
        if !key.preview { return None; }
        // Some preview MP3s omit the Xing/VBRI frame count. CBR size is
        // available as soon as the response arrives, without reading ahead.
        let seconds = bytes.filter(|&n| n > 0 && key.bitrate > 0)
            .map(|n| n as f64 * 8.0 / (key.bitrate as f64 * 1000.0))
            .filter(|s| (0.1..=31.0).contains(s))
            .unwrap_or(30.0);
        Some(Duration::from_secs_f64(seconds))
    }

    pub(crate) fn expects_flac(&self) -> bool {
        let codec = match &self.again {
            Again::Variant(key) => &key.codec,
            Again::File { codec, .. } => codec,
        };
        codec.eq_ignore_ascii_case("flac") || codec.eq_ignore_ascii_case("flac-mp4")
    }
}

enum Again {
    Variant(VariantKey),
    File { quality: &'static str, codec: String },
}

pub fn wave_key(seeds: &[String]) -> String {
    let mut seeds: Vec<&str> = seeds.iter().map(String::as_str).collect();
    seeds.sort_unstable();
    seeds.dedup();
    seeds.join(",")
}

fn experiments_on(v: &Value) -> std::collections::HashSet<String> {
    v.as_object()
        .map(|m| m.iter().filter(|(_, e)| e.get("group").and_then(|g| g.as_str()) == Some("on")).map(|(k, _)| k.clone()).collect())
        .unwrap_or_default()
}

fn parse_liked_waves(v: &Value) -> Option<std::collections::HashSet<String>> {
    let liked = v.pointer("/values/likedWaves/values/liked")?.as_array()?;
    Some(
        liked
            .iter()
            .filter_map(|w| w.get("seeds")?.as_array())
            .map(|seeds| wave_key(&seeds.iter().filter_map(|s| s.as_str().map(String::from)).collect::<Vec<_>>()))
            .collect(),
    )
}

fn collect_artist_tracks(mut fetch: impl FnMut(usize) -> Res<Value>) -> Res<Vec<Track>> {
    let mut tracks = Vec::new();
    let mut received = 0;
    let mut seen_pages = std::collections::HashSet::new();
    for page in 0.. {
        let data = fetch(page)?;
        let Some(items) = data.get("tracks").and_then(Value::as_array) else { break };
        let batch: Vec<_> = items.iter().filter_map(parse_track).collect();
        if items.is_empty() || !seen_pages.insert(batch.iter().map(|t| t.id.clone()).collect::<Vec<_>>()) {
            break;
        }
        received += items.len();
        tracks.extend(batch);
        let total = data.pointer("/pager/total").and_then(Value::as_u64);
        if total.map_or(items.len() < 100, |total| received as u64 >= total) {
            break;
        }
    }
    Ok(tracks)
}

fn chart_tracks(chart: &Value) -> Vec<ChartTrack> {
    chart
        .pointer("/chart/tracks")
        .and_then(|t| t.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some(ChartTrack {
                        track: parse_track(x.get("track")?)?,
                        position: x.pointer("/chart/position").and_then(|p| p.as_u64()).unwrap_or(0) as u32,
                        progress: x.pointer("/chart/progress").and_then(|p| p.as_str()).unwrap_or("same").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

impl Api {
    pub fn new(token: &str) -> Self {
        let http = media_client()
            .timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(10))
            .user_agent("Yandex-Music-API")
            .gzip(true)
            .build()
            .expect("http client");
        Api {
            http, token: token.trim().to_string(), guest: false,
            #[cfg(test)]
            test_base: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn local_server(base: String) -> Self {
        let http = Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5)).build().unwrap();
        Self { test_base: Some(base), http, token: String::new(), guest: false }
    }

    #[cfg(windows)]
    pub(crate) fn guest() -> Self {
        Self { guest: true, ..Self::new("") }
    }

    pub(crate) fn is_guest(&self) -> bool {
        self.guest
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    fn content_url(&self, raw: &str) -> Res<reqwest::Url> {
        #[cfg(test)]
        if let Some(base) = &self.test_base {
            let url = reqwest::Url::parse(raw).map_err(|e| e.to_string())?;
            if url.origin() == reqwest::Url::parse(base).map_err(|e| e.to_string())?.origin() {
                return Ok(url);
            }
        }
        media_url(raw)
    }

    pub fn account_settings(&self) -> Res<Value> {
        self.get("/account/settings", &[])
    }

    pub fn set_account_setting(&self, key: &str, value: &str) -> Res<()> {
        self.send(self.req(Method::POST, "/account/settings").form(&[(key, value)])).map(|_| ())
    }

    fn req(&self, method: Method, path_or_url: &str) -> RequestBuilder {
        self.req_as(method, path_or_url, ANDROID_CLIENT)
    }

    fn desktop_req(&self, method: Method, path: &str) -> RequestBuilder {
        self.req_as(method, path, crate::client::desktop_client())
            .header("X-Yandex-Music-Device", crate::client::device_header())
            .header("X-Yandex-Music-Without-Invocation-Info", "1")
    }

    fn req_as(&self, method: Method, path_or_url: &str, client: &str) -> RequestBuilder {
        let url = if path_or_url.starts_with("https://") || path_or_url.starts_with("http://") {
            path_or_url.to_string()
        } else {
            let base = BASE;
            #[cfg(test)]
            let base = self.test_base.as_deref().unwrap_or(base);
            format!("{base}{path_or_url}")
        };
        let trusted = reqwest::Url::parse(&url).is_ok_and(|u| token_allowed(&u));
        let mut rb = self
            .http
            .request(method, url)
            .header("X-Yandex-Music-Client", client)
            .header("Accept-Language", lang());
        if trusted && !self.token.is_empty() {
            rb = rb.header("Authorization", format!("OAuth {}", self.token));
        }
        rb
    }

    fn send_text(&self, rb: RequestBuilder) -> Res<(reqwest::StatusCode, String)> {
        let mut request = rb.build().map_err(|_| "Некорректный запрос".to_string())?;
        if self.guest && (request.method() != Method::GET || request.headers().contains_key(reqwest::header::AUTHORIZATION)) {
            return Err("Для этого действия нужен вход".into());
        }
        request.timeout_mut().get_or_insert(METADATA_TIMEOUT);
        let resp = self.http.execute(request).map_err(|e| format!("сеть: {}", crate::config::chain(&e.without_url())))?;
        let status = resp.status();
        let size = resp.content_length();
        let text = read_metadata(resp, size, MAX_METADATA)?;
        Ok((status, text))
    }

    fn send(&self, rb: RequestBuilder) -> Res<Value> {
        let (status, text) = self.send_text(rb)?;
        Self::parse_result(status, &text)
    }

    fn parse_result(status: reqwest::StatusCode, text: &str) -> Res<Value> {
        if !status.is_success() {
            if status.as_u16() == 401 || status.as_u16() == 403 {
                return Err(format!("нет доступа (HTTP {status}) — токен не подошёл или истёк"));
            }
            return Err(format!("HTTP {status}"));
        }
        let v: Value = serde_json::from_str(text).map_err(|_| format!("HTTP {status}: неожиданный формат ответа"))?;
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    }

    fn get(&self, path: &str, query: &[(&str, &str)]) -> Res<Value> {
        self.send(self.req(Method::GET, path).query(query))
    }

    pub fn account(&self) -> Res<Account> {
        let (status, body) = self.send_text(self.req(Method::GET, "/account/status").timeout(ACCOUNT_TIMEOUT))?;
        Self::parse_account(status, &body)
    }

    fn parse_account(status: reqwest::StatusCode, body: &str) -> Res<Account> {
        match status.as_u16() {
            401 => return Err(LOGIN_REQUIRED.into()),
            403 => return Err(ACCOUNT_DENIED.into()),
            _ => {}
        }
        let v = Self::parse_result(status, body)?;
        let acc = v.get("account").ok_or("в ответе нет account")?;
        let uid = s(acc.get("uid")).filter(|id| !id.is_empty()).ok_or("в ответе нет uid")?;
        Ok(Account {
            uid,
            login: str_of(acc, "login"),
            has_plus: v.pointer("/plus/hasPlus").and_then(|x| x.as_bool()).unwrap_or(false),
        })
    }

    pub fn about(&self) -> Res<(String, Option<String>)> {
        let v = self.get("/account/about", &[])?;
        let name = s(v.get("publicName")).filter(|n| !n.is_empty()).unwrap_or_else(|| str_of(&v, "login"));
        let avatar = s(v.get("avatarId")).map(|id| format!("https://avatars.yandex.net/get-yapic/{id}/islands-retina-50"));
        Ok((name, avatar))
    }

    #[cfg(not(target_os = "android"))]
    pub fn get_raw(&self, path: &str) -> Res<Value> {
        self.send_raw(self.desktop_req(Method::GET, path))
    }

    #[cfg(target_os = "android")]
    pub fn get_raw(&self, path: &str) -> Res<Value> {
        let rb = self
            .req_as(Method::GET, path, crate::client::ANDROID_APP_CLIENT)
            .header("X-Yandex-Music-Device", crate::client::mobile_device_header());
        self.send_raw(rb)
    }

    pub fn post_raw(&self, path: &str, body: &Value) -> Res<Value> {
        self.send_raw(self.desktop_req(Method::POST, path).json(body))
    }

    fn send_raw(&self, rb: RequestBuilder) -> Res<Value> {
        let (status, text) = self.send_text(rb)?;
        if !status.is_success() {
            return Err(format!("HTTP {status}"));
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        Ok(v.get("result").cloned().unwrap_or(v))
    }

    pub fn trailer(&self, path: &str) -> Res<(String, Vec<Track>)> {
        let v = self.get_raw(&format!("/{path}/trailer"))?;
        let t = v.get("trailer").unwrap_or(&v);
        let title = t.get("title").and_then(|x| x.as_str()).unwrap_or("Трейлер").to_string();
        let tracks: Vec<Track> = t
            .get("tracks")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(parse_track).collect())
            .or_else(|| v.get("track").and_then(parse_track).map(|t| vec![t]))
            .unwrap_or_default();
        if tracks.is_empty() {
            return Err("трейлер недоступен".into());
        }
        Ok((title, tracks))
    }

    pub fn likes_cover(&self, uid: &str) -> Option<String> {
        let v = self.get(&format!("/users/{uid}/playlists/3"), &[]).ok()?;
        v.pointer("/cover/uri").and_then(|u| u.as_str()).map(String::from)
    }

    pub fn collection_likes(&self) -> Res<(u64, Vec<Track>)> {
        let likes = self.get_raw("/landing-blocks/collection/playlist-with-likes?count=8")?;
        let count = likes.pointer("/summary/count").and_then(|c| c.as_u64()).unwrap_or(0);
        let tracks = likes.get("tracks").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(parse_track).collect()).unwrap_or_default();
        Ok((count, tracks))
    }

    pub fn collection(&self, uid: &str) -> Res<Collection> {
        let (likes_count, likes_preview) = self.collection_likes()?;
        let top = self.get_raw("/personal/top/artists/month?count=5").unwrap_or_default();
        let pls = self.get_raw("/landing-blocks/collection/playlists-liked-and-playlists-created?count=8").unwrap_or_default();
        let albums = self.get_raw("/landing-blocks/collection/albums-liked-and-albums-presaved?count=8").unwrap_or_default();
        let likes_cover = self.likes_cover(uid);
        Ok(Collection {
            likes_count,
            likes_cover,
            likes_preview,
            top_artists: top.get("artists").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(parse_top_artist).collect()).unwrap_or_default(),
            playlist_tabs: tabs(&pls, "playlist", parse_playlist).into(),
            album_tabs: tabs(&albums, "album", parse_album).into(),
        })
    }

    pub fn search_landing(&self) -> Res<SearchLanding> {
        if self.guest {
            let chart = self.get_raw("/landing3/chart")?;
            return Ok(SearchLanding { chart: chart_tracks(&chart), ..Default::default() });
        }
        // These shelves are independent. Limit concurrent requests to three,
        // keep successful sections and leave the search field usable on errors.
        let fetch = |path| self.send_raw(self.desktop_req(Method::GET, path)
            .timeout(Duration::from_secs(8))).ok();
        let shelves = std::thread::scope(|scope| {
            let popular = scope.spawn(|| [fetch("/search/suggestions/q2v"), fetch("/landing/block/chart")]);
            let featured = scope.spawn(|| [fetch("/landing/block/mixes/mixes_music"), fetch("/landing/block/editorial/compilation/foreign")]);
            let [new_pl, history] = [fetch("/landing-blocks/new-playlists"), fetch("/landing-blocks/history")];
            let [sug, chart] = popular.join().unwrap_or_default();
            let [mixes, missed] = featured.join().unwrap_or_default();
            [sug, chart, mixes, missed, new_pl, history]
        });
        if shelves.iter().all(Option::is_none) {
            return Err("Не удалось загрузить разделы поиска".into());
        }
        let [sug, chart, mixes, missed, new_pl, history] = shelves.map(Option::unwrap_or_default);
        Ok(SearchLanding {
            suggestions: sug
                .get("items")
                .and_then(|i| i.as_array())
                .map(|a| a.iter().filter_map(|x| x.get("query")?.as_str().map(String::from)).collect())
                .unwrap_or_default(),
            mixes: cards(&mixes),
            missed: cards(&missed),
            new_playlists: cards(&new_pl),
            chart: chart_tracks(&chart),
            history: cards(&history),
        })
    }

    pub fn artist_full(&self, id: &str) -> Res<ArtistFull> {
        let info = self.get_raw(&format!("/artists/{id}/info"))?;
        let a = info.get("artist").and_then(parse_artist).ok_or("нет данных об исполнителе")?;
        let tracks = self.get_raw(&format!("/artists/{id}/tracks")).unwrap_or_default();
        let fam = self.get_raw(&format!("/artists/{id}/familiar-you/info?withWaveInfo=true&withCollectionInfo=true")).unwrap_or_default();
        let block = |b: &str| cards(&self.get_raw(&format!("/artists/{id}/blocks/{b}")).unwrap_or_default());
        let by_year = |mut v: Vec<Card>| {
            v.sort_by_key(|c| std::cmp::Reverse(c.year.get(..4).and_then(|y| y.parse::<u32>().ok()).unwrap_or(0)));
            v
        };
        Ok(ArtistFull {
            id: a.id.clone(),
            name: a.name.clone(),
            cover: a.cover.clone(),
            color: a.color,
            listeners: info.pointer("/stats/lastMonthListeners").and_then(|x| x.as_u64()),
            popular: tracks.get("tracks").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(parse_track).take(5).collect()).unwrap_or_default(),
            familiar_tracks: fam.pointer("/collection/trackCount").and_then(|x| x.as_u64()).unwrap_or(0)
                + fam.pointer("/wave/trackCount").and_then(|x| x.as_u64()).unwrap_or(0),
            familiar_albums: fam.pointer("/collection/albumCount").and_then(|x| x.as_u64()).unwrap_or(0),
            studio: by_year(block("artist-studio-albums")),
            albums: by_year(block("artist-albums")),
            playlists: block("artist-playlists"),
            compilations: block("artist-compilations"),
            similar: block("similar-artists"),
            release: self.get_raw(&format!("/artists/{id}/blocks/artist-release")).ok().and_then(|v| release_card(&v)),
        })
    }

    pub fn pin(&self, target: &str, pin: bool) -> Res<()> {
        let method = if pin { Method::PUT } else { Method::DELETE };
        let (path, query, body): (&str, Vec<(&str, String)>, Value) = if let Some(st) = target.strip_prefix("station:") {
            ("/pin/wave", vec![("seeds", st.to_string())], json!({ "seeds": [st] }))
        } else {
            match target.split(':').collect::<Vec<_>>().as_slice() {
                ["album", id] => ("/pin/album", vec![("id", id.to_string())], json!({ "id": id })),
                ["artist", id] => ("/pin/artist", vec![("id", id.to_string())], json!({ "id": id })),
                ["playlist", uid, kind] => {
                    ("/pin/playlist", vec![("uid", uid.to_string()), ("kind", kind.to_string())], json!({ "uid": uid, "kind": kind }))
                }
                _ => return Err(format!("нельзя закрепить {target}")),
            }
        };
        let (status, _) = self.send_text(self.desktop_req(method, path).query(&query).json(&body))?;
        if status.is_success() {
            Ok(())
        } else {
            Err(format!("HTTP {status}"))
        }
    }

    pub fn experiments_on(&self) -> Res<std::collections::HashSet<String>> {
        let v = self.get_raw("/account/experiments/details")?;
        Ok(experiments_on(&v))
    }

    pub fn liked_waves(&self) -> Res<std::collections::HashSet<String>> {
        let v = self.post_raw("/collection/sync", &json!({ "likedWaves": { "allValuesRequired": true } }))?;
        parse_liked_waves(&v).ok_or_else(|| "в ответе нет likedWaves".into())
    }

    pub fn like_wave(&self, seeds: &[String], like: bool) -> Res<()> {
        let path = if like { "/collection/v1/waves/like" } else { "/collection/v1/waves/unlike" };
        let key = wave_key(seeds);
        let seeds: Vec<&str> = key.split(',').collect();
        self.post_raw(path, &json!({ "waves": [{ "seeds": seeds }] })).map(|_| ())
    }

    pub fn share_wave(&self, seeds: &[String]) -> Res<String> {
        let v = self.send_raw(self.desktop_req(Method::PUT, "/wave/v1/shares").json(&json!({ "seeds": seeds })))?;
        let id = s(v.get("shareId")).ok_or("в ответе нет shareId")?;
        Ok(format!("https://music.yandex.ru/myvibe/{id}"))
    }

    pub fn like_entity(&self, uid: &str, kind: &str, id: &str, remove: bool) -> Res<()> {
        let action = if remove { "remove" } else { "add-multiple" };
        let field = match kind {
            "albums" => "album-ids",
            "playlists" => "playlist-ids",
            _ => "artist-ids",
        };
        self.send(self.req(Method::POST, &format!("/users/{uid}/likes/{kind}/{action}")).form(&[(field, id)]))
            .map(|_| ())
    }

    pub fn block_entities(&self, id: &str) -> Res<Vec<Card>> {
        Ok(cards(&self.get_raw(&format!("/landing/block/{id}/entities?page=0&pageSize=100"))?))
    }

    pub fn nonmusic_category(&self, id: &str) -> Res<(String, Vec<Card>)> {
        let v = self.get_raw(&format!("/non-music/category/{id}/albums"))?;
        let ids: Vec<String> = v.get("albums").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|x| s(Some(x))).collect();
        let mut cards = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(100) {
            let v = self.get("/albums", &[("album-ids", &chunk.join(","))])?;
            cards.extend(v.as_array().into_iter().flatten().filter_map(parse_album).map(|a| album_card(&a)));
        }
        Ok((str_of(&v, "title"), cards))
    }

    pub fn bookshelf(&self) -> Res<Vec<(String, Vec<Card>)>> {
        ["recently-played", "liked"]
            .iter()
            .map(|part| {
                let v = self.get_raw(&format!("/non-music/bookshelf/{part}"))?;
                let cards = v
                    .get("entities")
                    .and_then(|e| e.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|e| parse_album(e.get("album")?))
                    .map(|a| album_card(&a))
                    .collect();
                Ok((str_of(&v, "title"), cards))
            })
            .collect()
    }

    pub fn new_episodes(&self) -> Res<(String, Vec<Track>)> {
        let v = self.get_raw("/non-music/new-episodes")?;
        let tracks = v
            .get("blocks")
            .and_then(|b| b.as_array())
            .into_iter()
            .flatten()
            .filter_map(|b| b.get("entities")?.as_array())
            .flatten()
            .filter_map(|e| parse_track(e.get("track")?))
            .collect();
        Ok((str_of(&v, "title"), tracks))
    }

    pub fn tag_playlists(&self, id: &str) -> Res<(String, Vec<Card>)> {
        let v = self.get_raw(&format!("/tags/{id}/playlist-ids"))?;
        let title = v.pointer("/tag/name").and_then(|t| t.as_str()).unwrap_or("").to_string();
        let ids: Vec<String> = v
            .get("ids")
            .and_then(|i| i.as_array())
            .into_iter()
            .flatten()
            .filter_map(|x| Some(format!("{}:{}", s(x.get("uid"))?, s(x.get("kind"))?)))
            .collect();
        if ids.is_empty() {
            return Ok((title, Vec::new()));
        }
        let v = self.get_raw(&format!("/playlists?resumeStream=false&playlistIds={}", ids.join(",")))?;
        let cards = v
            .get("playlists")
            .and_then(|p| p.as_array())
            .into_iter()
            .flatten()
            .filter_map(|x| Some(Card { likes: x.get("likesCount").and_then(|l| l.as_u64()), ..playlist_card(&parse_playlist(x)?) }))
            .collect();
        Ok((title, cards))
    }

    pub fn collection_tabs(&self, block: &str) -> Res<Vec<(String, Vec<Card>)>> {
        let v = self.get_raw(&format!("/landing-blocks/collection/{block}?count=500"))?;
        Ok(if block.starts_with("albums") {
            tabs(&v, "album", parse_album).into_iter().map(|(t, a)| (t, a.iter().map(album_card).collect())).collect()
        } else {
            tabs(&v, "playlist", parse_playlist).into_iter().map(|(t, p)| (t, p.iter().map(playlist_card).collect())).collect()
        })
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn collection_playlists(&self) -> Res<Vec<(String, Vec<Playlist>)>> {
        let v = self.get_raw("/landing-blocks/collection/playlists-liked-and-playlists-created?count=500")?;
        Ok(tabs(&v, "playlist", parse_playlist))
    }

    pub fn artist_albums(&self, id: &str, path: &str) -> Res<Vec<Card>> {
        let v = self.get_raw(&format!("/artists/{id}/{path}?page=0&page-size=200&sort-by=year"))?;
        Ok(v.get("albums").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(parse_album).map(|a| album_card(&a)).collect()).unwrap_or_default())
    }

    pub fn label_albums(&self, id: &str, limit: usize, by_popularity: bool) -> Res<Vec<Card>> {
        let page_size = limit.to_string();
        let sort = if by_popularity { "rating" } else { "year" };
        let v = self.get(&format!("/labels/{id}/albums"), &[("page", "0"), ("pageSize", &page_size), ("sortBy", sort), ("sortOrder", "desc")])?;
        Ok(v.get("albums").and_then(Value::as_array).into_iter().flatten().filter_map(parse_album).map(|a| album_card(&a)).collect())
    }

    pub fn label_artists(&self, id: &str, limit: usize) -> Res<Vec<Card>> {
        let page_size = limit.to_string();
        let v = self.get(&format!("/labels/{id}/artists"), &[("page", "0"), ("pageSize", &page_size)])?;
        Ok(v.get("artists").and_then(Value::as_array).into_iter().flatten().filter_map(parse_artist).map(|a| artist_card(&a)).collect())
    }

    pub fn similar_artists(&self, id: &str) -> Res<Vec<Card>> {
        let v = self.get_raw(&format!("/artists/{id}/similar"))?;
        Ok(v.get("similarArtists")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(parse_artist).map(|a| artist_card(&a)).collect())
            .unwrap_or_default())
    }

    pub fn liked_artists(&self, uid: &str) -> Res<Vec<Artist>> {
        let mut out = Vec::new();
        for page in 0..10 {
            let v = self.get_raw(&format!("/users/{uid}/likes/artists/page?page={page}&pageSize=100"))?;
            let batch: Vec<Artist> = v.get("artists").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(parse_artist).collect()).unwrap_or_default();
            let n = batch.len();
            out.extend(batch);
            if n < 100 {
                break;
            }
        }
        Ok(out)
    }

    pub fn liked_playlist_keys(&self, uid: &str) -> Res<Vec<String>> {
        let v = self.get(&format!("/users/{uid}/likes/playlists"), &[])?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        let p = x.get("playlist")?;
                        Some(format!("playlist:{}:{}", s(p.get("uid")).or_else(|| s(p.pointer("/owner/uid")))?, s(p.get("kind"))?))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    pub fn liked_album_ids(&self, uid: &str) -> Res<Vec<String>> {
        let v = self.get(&format!("/users/{uid}/likes/albums"), &[])?;
        Ok(v.as_array().map(|a| a.iter().filter_map(|x| s(x.get("id"))).collect()).unwrap_or_default())
    }

    pub fn wheel(&self, seeds: &[String]) -> Res<Vec<WheelItem>> {
        let body = if seeds.is_empty() { json!({}) } else { json!({ "context": { "type": "WAVE", "data": { "seeds": seeds } } }) };
        let (status, text) = self.send_text(self.desktop_req(Method::POST, "/wheel/new").json(&body))?;
        if !status.is_success() {
            return Err(format!("HTTP {status}"));
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let v = v.get("result").cloned().unwrap_or(v);
        Ok(v.get("items")
            .and_then(|i| i.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|it| {
                        let d = it.get("data")?;
                        Some(WheelItem {
                            name: d.pointer("/wave/name")?.as_str()?.to_string(),
                            description: str_of(it, "description"),
                            cover: d.pointer("/agent/cover/uri").and_then(|u| u.as_str()).map(String::from),
                            round: d.pointer("/agent/entity/type").and_then(|t| t.as_str()) == Some("artist"),
                            control_accent: it.get("style").and_then(Value::as_str) == Some("CONTROL_ACCENT"),
                            color: hex_color(d.pointer("/agent/cover/color")),
                            seeds: d
                                .pointer("/wave/seeds")
                                .and_then(|s| s.as_array())
                                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                                .unwrap_or_default(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn similar_tracks(&self, track_id: &str) -> Res<Vec<Track>> {
        let v = self.get(&format!("/tracks/{track_id}/similar"), &[])?;
        Ok(v.get("similarTracks").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(parse_track).collect()).unwrap_or_default())
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn artist_brief(&self, id: &str) -> Res<(Artist, Option<u64>)> {
        let info = self.get_raw(&format!("/artists/{id}/brief-info"))?;
        let a = info.get("artist").and_then(parse_artist).ok_or("нет данных об исполнителе")?;
        Ok((a, info.pointer("/stats/lastMonthListeners").and_then(|x| x.as_u64())))
    }

    pub fn pins(&self) -> Res<Vec<Pin>> {
        let v = self.get("/pins", &[])?;
        Ok(v.get("pins").and_then(|p| p.as_array()).map(|a| a.iter().filter_map(parse_pin).collect()).unwrap_or_default())
    }

    pub fn tracks(&self, ids: &[String]) -> Res<Vec<Track>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(250) {
            let v = self.raw_tracks(&chunk.join(","))?;
            if let Some(a) = v.as_array() {
                out.extend(a.iter().filter_map(parse_track));
            }
        }
        Ok(out)
    }

    fn raw_tracks(&self, ids: &str) -> Res<Value> {
        self.send(self.req(Method::POST, "/tracks").form(&[("track-ids", ids)]))
    }

    #[cfg(not(target_os = "android"))]
    pub(crate) fn track_artwork(&self, id: &str) -> Res<Vec<String>> {
        let reply = self.raw_tracks(id)?;
        let track = reply.get(0).ok_or("нет данных о треке")?;
        let artist = track.pointer("/artists/0");
        let portrait = artist.and_then(|artist| artist.pointer("/cover/uri")).and_then(Value::as_str);
        Ok(track_cover_uris(track).chain(portrait).map(String::from).collect())
    }


    fn session_req(&self, path: &str, body: &Value) -> Res<Value> {
        let mut rb = self.desktop_req(Method::POST, path).json(body);
        if LESS_AI.load(std::sync::atomic::Ordering::Relaxed) {
            rb = rb.header("X-Yandex-Music-AI-Content-Rate", "reduced");
        }
        self.send_raw(rb)
    }

    pub fn wave_session(&self, station: &str, session: WaveSession, queue: &[String], feedbacks: &[Value]) -> Res<Batch> {
        match &session {
            WaveSession::Next(id) => {
                let mut body = json!({ "queue": queue });
                if !feedbacks.is_empty() {
                    body["feedbacks"] = json!(feedbacks);
                }
                match self.session_req(&format!("/rotor/session/{id}/tracks"), &body) {
                    Ok(v) => return parse_batch(&v, id.to_string()),
                    Err(e) => crate::config::log(format!("сессия {id}: {e}, начинаем новую")),
                }
            }
            WaveSession::Clone(id) => {
                let mut body = json!({
                    "queue": queue,
                    "includeTracksInResponse": true,
                    "includeWaveModel": true,
                    "interactive": false,
                });
                if !allow_explicit() {
                    body["allowExplicit"] = json!(false);
                }
                match self.session_req(&format!("/rotor/session/{id}/clone"), &body) {
                    Ok(v) => {
                        let id = str_of(&v, "radioSessionId");
                        return parse_batch(&v, id);
                    }
                    Err(e) => crate::config::log(format!("сессия {id}: {e}, начинаем новую")),
                }
            }
            WaveSession::New | WaveSession::Tuned(_) => {}
        }
        let mut seeds = vec![station.to_string()];
        if station == WAVE {
            match session {
                WaveSession::Tuned(settings) => seeds.extend(settings.into_iter().filter(|s| !s.is_empty())),
                _ => seeds.extend(self.wave_settings()),
            }
        }
        let mut body = json!({
            "seeds": seeds,
            "includeTracksInResponse": true,
            "includeWaveModel": true,
            "interactive": true,
        });
        if !allow_explicit() {
            body["allowExplicit"] = json!(false);
        }
        let v = self.session_req("/rotor/session/new", &body)?;
        let id = str_of(&v, "radioSessionId");
        parse_batch(&v, id)
    }

    pub fn plays(&self, uid: &str, play: &Value) -> Res<()> {
        let now = iso_now();
        let rb = self
            .desktop_req(Method::POST, "/plays")
            .header("X-Yandex-Music-Multi-Auth-User-Id", uid)
            .query(&[("clientNow", now.as_str())])
            .json(&json!({ "plays": [play] }));
        let (status, _) = self.send_text(rb)?;
        if status.is_success() {
            Ok(())
        } else {
            Err(format!("HTTP {status}"))
        }
    }

    pub fn wave_settings(&self) -> Vec<String> {
        let v = match self.get("/rotor/wave/last", &[]) {
            Ok(v) => v,
            Err(e) => {
                crate::config::log(format!("rotor/wave/last: {e}"));
                return Vec::new();
            }
        };
        let seeds: Vec<&str> = v
            .get("seeds")
            .and_then(|s| s.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        let (settings, rest): (Vec<&str>, Vec<&str>) = seeds.into_iter().partition(|s| s.starts_with("setting"));
        if rest == [WAVE] {
            settings.into_iter().map(String::from).collect()
        } else {
            Vec::new()
        }
    }

    pub fn wave_title(&self, station: &str) -> Option<(String, String)> {
        let v = match self.get("/rotor/wave/last", &[]) {
            Ok(v) => v,
            Err(e) => {
                crate::config::log(format!("rotor/wave/last: {e}"));
                return None;
            }
        };
        let name = str_of(&v, "name");
        (v.pointer("/seeds/0").and_then(|s| s.as_str()) == Some(station) && !name.is_empty())
            .then(|| (str_of(&v, "description"), name))
    }

    pub fn wave_setting_groups(&self) -> Res<Vec<WaveSettingGroup>> {
        let v = self.get("/rotor/wave/settings", &[])?;
        let all = v.get("settingRestrictions").ok_or("нет settingRestrictions")?;
        let activities: Vec<WaveSettingOption> = v
            .get("blocks")
            .and_then(|b| b.as_array())
            .into_iter()
            .flatten()
            .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("contexts"))
            .filter_map(|b| b.get("items")?.as_array())
            .flatten()
            .filter_map(|it| {
                Some(WaveSettingOption {
                    name: str_of(it, "name"),
                    seed: format!("{}:{}", it.pointer("/id/type")?.as_str()?, it.pointer("/id/tag")?.as_str()?),
                    any: false,
                })
            })
            .collect();
        let activity = (!activities.is_empty()).then(|| WaveSettingGroup { name: "Под занятие".into(), kind: "activity", options: activities });
        let groups = activity.into_iter().chain(["diversity", "moodEnergy", "language"]
            .iter()
            .filter_map(|&key| all.get(key).map(|g| (key, g)))
            .map(|(kind, g)| WaveSettingGroup {
                name: str_of(g, "name"),
                kind,
                options: g
                    .get("possibleValues")
                    .and_then(|a| a.as_array())
                    .map(|a| a.iter().map(|o| WaveSettingOption {
                        name: str_of(o, "name"),
                        seed: str_of(o, "serializedSeed"),
                        any: o.get("unspecified").and_then(|u| u.as_bool()).unwrap_or(false),
                    }).collect())
                    .unwrap_or_default(),
            }))
            .collect();
        Ok(groups)
    }

    pub fn session_feedback(&self, session: &str, body: &Value) -> Res<()> {
        self.session_req(&format!("/rotor/session/{session}/feedback/"), body).map(|_| ())
    }

    pub fn feedback(&self, station: &str, kind: &str, track: Option<&str>, played: Option<f64>, batch_id: &str, from: &str) -> Res<()> {
        let mut body = json!({ "type": kind, "timestamp": now().as_secs_f64() });
        if kind == "radioStarted" {
            body["from"] = json!(from);
        }
        if let Some(t) = track {
            body["trackId"] = json!(t);
        }
        if let Some(p) = played {
            body["totalPlayedSeconds"] = json!(p);
        }
        let mut rb = self.req(Method::POST, &format!("/rotor/station/{station}/feedback")).json(&body);
        if !batch_id.is_empty() {
            rb = rb.query(&[("batch-id", batch_id)]);
        }
        self.send(rb).map(|_| ())
    }


    pub fn liked_ids(&self, uid: &str) -> Res<Vec<String>> {
        let v = self.get(&format!("/users/{uid}/likes/tracks"), &[])?;
        Ok(v.pointer("/library/tracks")
            .and_then(|t| t.as_array())
            .map(|a| a.iter().filter_map(|x| s(x.get("id"))).collect())
            .unwrap_or_default())
    }

    pub fn liked_tracks(&self, uid: &str) -> Res<Vec<Track>> {
        let ids = self.liked_ids(uid)?;
        let mut tracks = self.tracks(&ids)?;
        let pos: std::collections::HashMap<&str, usize> = ids.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
        tracks.sort_by_key(|t| pos.get(t.id.as_str()).copied().unwrap_or(usize::MAX));
        Ok(tracks)
    }

    pub fn like(&self, uid: &str, track_full_id: &str, remove: bool) -> Res<()> {
        let action = if remove { "remove" } else { "add-multiple" };
        self.send(self.req(Method::POST, &format!("/users/{uid}/likes/tracks/{action}")).form(&[("track-ids", track_full_id)]))
            .map(|_| ())
    }

    pub fn dislike(&self, uid: &str, track_full_id: &str, remove: bool) -> Res<()> {
        let action = if remove { "remove" } else { "add-multiple" };
        self.send(
            self.req(Method::POST, &format!("/users/{uid}/dislikes/tracks/{action}"))
                .form(&[("track-ids", track_full_id)]),
        )
        .map(|v| crate::config::log(format!("dislike {action} {track_full_id}: {v}")))
    }

    pub fn dislike_artist(&self, uid: &str, id: &str, remove: bool) -> Res<()> {
        let action = if remove { "remove" } else { "add-multiple" };
        self.send(self.req(Method::POST, &format!("/users/{uid}/dislikes/artists/{action}")).form(&[("artist-ids", id)]))
            .map(|_| ())
    }

    pub fn disliked_artists(&self, uid: &str) -> Res<Vec<Artist>> {
        let v = self.get(&format!("/users/{uid}/dislikes/artists"), &[("with-timestamps", "false")])?;
        Ok(v.as_array()
            .map(|a| a.iter().filter_map(|x| parse_artist(x.get("artist").unwrap_or(x))).collect())
            .unwrap_or_default())
    }

    pub fn disliked_ids(&self, uid: &str) -> Res<Vec<String>> {
        let v = self.get(&format!("/users/{uid}/dislikes/tracks"), &[])?;
        Ok(v.pointer("/library/tracks")
            .and_then(|t| t.as_array())
            .map(|a| a.iter().filter_map(|x| s(x.get("id"))).collect())
            .unwrap_or_default())
    }


    pub fn search(&self, text: &str, kind: &str) -> Res<Search> {
        let v = self.get("/search", &[("text", text), ("type", kind), ("page", "0"), ("nocorrect", "false")])?;
        Ok(Search {
            tracks: results(&v, "tracks", parse_track),
            artists: results(&v, "artists", parse_artist),
            albums: results(&v, "albums", parse_album),
            playlists: results(&v, "playlists", parse_playlist),
        })
    }

    pub fn artist_familiar(&self, id: &str) -> Res<Vec<Track>> {
        let v = self.get_raw(&format!("/artists/{id}/familiar-you?waveTracksLimit=100&collectionTracksLimit=100&collectionAlbumsLimit=20"))?;
        let mut seen = std::collections::HashSet::new();
        let tracks = ["/collection/tracks", "/wave/tracks"]
            .iter()
            .filter_map(|p| v.pointer(p).and_then(|t| t.as_array()))
            .flatten()
            .filter_map(|x| parse_track(x.get("track").unwrap_or(x)))
            .filter(|t| seen.insert(t.id.clone()))
            .collect();
        Ok(tracks)
    }

    pub fn artist_tracks(&self, id: &str) -> Res<Vec<Track>> {
        collect_artist_tracks(|page| self.get_raw(&format!("/artists/{id}/tracks?page={page}&page-size=100")))
    }

    pub fn album(&self, id: &str) -> Res<(Album, Vec<Track>)> {
        let v = self.get(&format!("/albums/{id}/with-tracks"), &[])?;
        let album = parse_album(&v).ok_or("нет данных об альбоме")?;
        Ok((album, album_tracks(&v)))
    }

    pub fn playlist(&self, uid: &str, kind: &str) -> Res<(Playlist, Vec<Track>)> {
        let v = self.get(&format!("/users/{uid}/playlists/{kind}"), &[])?;
        let pl = parse_playlist(&v).ok_or("нет данных о плейлисте")?;
        let items = v.get("tracks").and_then(|t| t.as_array()).cloned().unwrap_or_default();
        let revision = v.get("revision").and_then(Value::as_u64);
        let mut tracks: Vec<Track> = items.iter().enumerate().filter_map(|(index, i)| Some(playlist_entry_track(i, parse_track(i.get("track")?)?, revision, index))).collect();
        if tracks.is_empty() && !items.is_empty() {
            let ids: Vec<String> = items.iter().filter_map(|i| s(i.get("id"))).collect();
            let found: std::collections::HashMap<_, _> = self.tracks(&ids)?.into_iter().map(|t| (t.id.clone(), t)).collect();
            tracks = items.iter().enumerate().filter_map(|(index, item)| {
                let track = found.get(&s(item.get("id"))?)?;
                Some(playlist_entry_track(item, track.clone(), revision, index))
            }).collect();
        }
        Ok((pl, tracks))
    }

    pub fn playlists(&self, uid: &str) -> Res<Vec<Playlist>> {
        let v = self.get(&format!("/users/{uid}/playlists/list"), &[])?;
        Ok(v.as_array().map(|a| a.iter().filter_map(parse_playlist).collect()).unwrap_or_default())
    }

    pub fn playlists_with_track(&self, uid: &str, kinds: &[String], track_id: &str) -> Res<Vec<String>> {
        let v = self.get(&format!("/users/{uid}/playlists"), &[("kinds", kinds.join(",").as_str()), ("rich-tracks", "false")])?;
        let has = |p: &&Value| {
            p.get("tracks").and_then(Value::as_array).is_some_and(|ts| ts.iter().any(|t| s(t.get("id")).as_deref() == Some(track_id)))
        };
        Ok(v.as_array().map(|a| a.iter().filter(has).filter_map(|p| s(p.get("kind"))).collect()).unwrap_or_default())
    }

    pub fn create_playlist(&self, uid: &str, title: &str) -> Res<Playlist> {
        let v = self.send(
            self.req(Method::POST, &format!("/users/{uid}/playlists/create"))
                .form(&[("title", title), ("visibility", "private")]),
        )?;
        parse_playlist(&v).ok_or_else(|| "Яндекс не вернул новый плейлист".into())
    }

    pub fn add_to_playlist(&self, uid: &str, kind: &str, tracks: &[Track]) -> Res<()> {
        let v = self.get(&format!("/users/{uid}/playlists/{kind}"), &[])?;
        let revision = v.get("revision").and_then(|r| r.as_u64()).unwrap_or(1).to_string();
        let items: Vec<_> = tracks
            .iter()
            .map(|t| {
                let mut item = json!({ "id": t.id });
                if let Some(a) = &t.album_id {
                    item["albumId"] = json!(a);
                }
                item
            })
            .collect();
        let at = if ADD_TO_END.load(std::sync::atomic::Ordering::Relaxed) {
            v.get("trackCount").and_then(|n| n.as_u64()).unwrap_or(0)
        } else {
            0
        };
        let diff = json!([{ "op": "insert", "at": at, "tracks": items }]).to_string();
        self.send(
            self.req(Method::POST, &format!("/users/{uid}/playlists/{kind}/change-relative"))
                .form(&[("kind", kind), ("revision", revision.as_str()), ("diff", diff.as_str())]),
        )
        .map(|_| ())
    }

    pub fn remove_from_playlist(&self, uid: &str, kind: &str, t: &Track) -> Res<()> {
        let v = self.get(&format!("/users/{uid}/playlists/{kind}"), &[])?;
        let revision = v.get("revision").and_then(Value::as_u64).ok_or("нет ревизии плейлиста")?.to_string();
        let at = playlist_remove_index(&v, t)?;
        let mut item = json!({ "id": t.id });
        if let Some(a) = s(v.pointer(&format!("/tracks/{at}/albumId"))).or_else(|| t.album_id.clone()) {
            item["albumId"] = json!(a);
        }
        let diff = json!([{ "op": "delete", "from": at, "to": at + 1, "tracks": [item] }]).to_string();
        self.send(
            self.req(Method::POST, &format!("/users/{uid}/playlists/{kind}/change-relative"))
                .form(&[("kind", kind), ("revision", revision.as_str()), ("diff", diff.as_str())]),
        )
        .map(|_| ())
    }

    pub fn set_playlist_field(&self, uid: &str, kind: &str, field: &str, value: &str) -> Res<()> {
        self.send(self.req(Method::POST, &format!("/users/{uid}/playlists/{kind}/{field}")).form(&[("value", value)])).map(|_| ())
    }

    pub fn delete_playlist(&self, uid: &str, kind: &str) -> Res<()> {
        self.send(self.req(Method::POST, &format!("/users/{uid}/playlists/{kind}/delete"))).map(|_| ())
    }

    pub fn upload_playlist_cover(&self, uid: &str, kind: &str, file: &str, bytes: Vec<u8>) -> Res<String> {
        let boundary = format!("----yml{:x}", now().as_nanos());
        let mime = if file.to_lowercase().ends_with(".png") { "image/png" } else { "image/jpeg" };
        let name = file.rsplit(['\\', '/']).next().unwrap_or("cover.jpg").replace('"', "");
        let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n").into_bytes();
        body.extend(bytes);
        body.extend(format!("\r\n--{boundary}--\r\n").into_bytes());
        let v = self.send(
            self.req(Method::POST, &format!("/users/{uid}/playlists/{kind}/cover/upload"))
                .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
                .body(body),
        )?;
        Ok(v.pointer("/cover/uri").and_then(|u| u.as_str()).unwrap_or("").to_string())
    }

    pub fn lyrics(&self, track_id: &str) -> Res<Lyrics> {
        let mut out = Lyrics::default();
        for format in ["LRC", "TEXT"] {
            let ts = now().as_secs().to_string();
            let sg = sign(&format!("{track_id}{ts}"))?;
            let v = match self.get(&format!("/tracks/{track_id}/lyrics"), &[("format", format), ("timeStamp", &ts), ("sign", &sg)]) {
                Ok(v) => v,
                Err(_) if format == "LRC" => continue,
                Err(e) if e.starts_with("HTTP 404") => return Ok(out),
                Err(e) => return Err(e),
            };
            let url = v.get("downloadUrl").and_then(|u| u.as_str()).ok_or("нет ссылки на текст")?;
            let (status, text) = self.send_text(self.http.get(self.content_url(url)?))?;
            if !status.is_success() {
                return Err(format!("текст: HTTP {status}"));
            }
            out.writers = v
                .get("writers")
                .and_then(|w| w.as_array())
                .map(|w| w.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            out.source = v.pointer("/major/prettyName").and_then(|m| m.as_str()).unwrap_or("").to_string();
            if format == "LRC" {
                out.synced = parse_lrc(&text);
                if !out.synced.is_empty() {
                    return Ok(out);
                }
            } else {
                out.text = text.lines().map(|l| l.trim_end().to_string()).collect();
            }
        }
        Ok(out)
    }

    pub fn track_credits(&self, id: &str) -> Res<Vec<(String, String)>> {
        Ok(parse_credits(&self.get(&format!("/tracks/{id}/credits"), &[])?))
    }

    pub fn track_full_info(&self, id: &str, album: Option<&str>) -> Res<TrackInfo> {
        let path = match album {
            Some(a) => format!("/tracks/{id}:{a}/full-info"),
            None => format!("/tracks/{id}/full-info"),
        };
        let v = self.get(&path, &[])?;
        let t = v.get("track").unwrap_or(&v);
        let album = t.pointer("/albums/0");
        Ok(TrackInfo {
            short_description: str_of(t, "shortDescription"),
            album_id: album.and_then(|a| s(a.get("id"))),
            album_title: album.map(|a| str_of(a, "title")).unwrap_or_default(),
        })
    }

    pub fn track_supplement(&self, id: &str) -> Res<String> {
        let v = self.get(&format!("/tracks/{id}/supplement"), &[])?;
        Ok(plain_text(&str_of(&v, "description")))
    }


    pub(crate) fn stream_url(&self, track_id: &str, quality: u8) -> Res<StreamUrl> {
        if self.guest { return self.stream_url_legacy(track_id, quality); }
        if quality == 0 {
            match self.file_info(track_id, "lossless", "flac-mp4,flac") {
                Ok((codec, url)) if codec.starts_with("flac") => {
                    return Ok(StreamUrl { url, format: "FLAC".into(), again: Again::File { quality: "lossless", codec } });
                }
                Ok(_) => {}
                Err(e) => crate::config::log(format!("flac {track_id}: {e}")),
            }
        }
        self.mp3_url(track_id, quality)
    }

    pub(crate) fn mp3_url(&self, track_id: &str, quality: u8) -> Res<StreamUrl> {
        if self.guest { return self.stream_url_legacy(track_id, quality); }
        match self.stream_url_legacy(track_id, quality) {
            Ok(u) => Ok(u),
            Err(e1) => self
                .file_info(track_id, "nq", "mp3,aac,he-aac")
                .map(|(codec, url)| StreamUrl {
                    format: codec.replace("he-", "HE-").to_uppercase(),
                    url,
                    again: Again::File { quality: "nq", codec },
                })
                .map_err(|e2| format!("download-info: {e1}; get-file-info: {e2}")),
        }
    }

    pub fn stream_again(&self, track_id: &str, link: &StreamUrl) -> Res<String> {
        match &link.again {
            Again::Variant(key) => {
                let v = self.get(&format!("/tracks/{track_id}/download-info"), &[])?;
                let arr = v.as_array().ok_or("пустой download-info")?;
                let pick = find_variant(arr, key).ok_or("вариант файла больше не отдаётся")?;
                let info_url = pick.get("downloadInfoUrl").and_then(|u| u.as_str()).ok_or("нет downloadInfoUrl")?;
                self.mp3_from_info(info_url)
            }
            Again::File { quality, codec } => {
                let codecs = if codec.is_empty() { "mp3,aac,he-aac" } else { codec.as_str() };
                let (got, url) = self.file_info(track_id, quality, codecs)?;
                if !codec.is_empty() && !got.eq_ignore_ascii_case(codec) {
                    return Err(format!("докачка получила кодек {got}"));
                }
                Ok(url)
            }
        }
    }

    pub fn flac_url(&self, track_id: &str) -> Res<Option<String>> {
        let (codec, url) = self.file_info(track_id, "lossless", "flac-mp4,flac")?;
        Ok(codec.starts_with("flac").then_some(url))
    }

    fn stream_url_legacy(&self, track_id: &str, quality: u8) -> Res<StreamUrl> {
        let v = self.get(&format!("/tracks/{track_id}/download-info"), &[])?;
        let arr = v.as_array().ok_or("пустой download-info")?;
        let pick = if self.guest {
            pick_preview(arr).ok_or("Фрагмент недоступен. Войдите в Яндекс ID")?
        } else {
            pick_variant(arr, quality).ok_or("нет вариантов загрузки")?
        };
        let key = variant_key(pick);
        let codec = key.codec.to_uppercase();
        let format = match key.bitrate {
            0 => codec,
            kbps => format!("{codec} {kbps}"),
        };
        let info_url = pick.get("downloadInfoUrl").and_then(|u| u.as_str()).ok_or("нет downloadInfoUrl")?;
        let format = if key.preview { format!("Фрагмент · {format}") } else { format };
        Ok(StreamUrl { url: self.mp3_from_info(info_url)?, format, again: Again::Variant(key) })
    }

    fn mp3_from_info(&self, info_url: &str) -> Res<String> {
        if !reqwest::Url::parse(info_url).is_ok_and(|u| token_allowed(&u)) {
            return Err("download-info: адрес не на сервере Яндекса".into());
        }
        let (status, xml) = self.send_text(self.req(Method::GET, info_url))?;
        if !status.is_success() {
            return Err(format!("download-info HTTP {status}"));
        }
        direct_mp3(&xml)
    }

    fn file_info(&self, track_id: &str, quality: &str, codecs: &str) -> Res<(String, String)> {
        if self.guest { return Err("Для загрузки нужен вход".into()); }
        let ts = now().as_secs().to_string();
        let transports = "raw";
        let mut sg = sign(&format!("{ts}{track_id}{quality}{codecs}{transports}").replace(',', ""))?;
        sg.pop();
        let v = self.get(
            "/get-file-info",
            &[
                ("ts", ts.as_str()),
                ("trackId", track_id),
                ("quality", quality),
                ("codecs", codecs),
                ("transports", transports),
                ("sign", sg.as_str()),
            ],
        )?;
        let di = v.get("downloadInfo").ok_or("нет downloadInfo")?;
        let url = di
            .get("url")
            .and_then(|u| u.as_str())
            .or_else(|| di.get("urls")?.get(0)?.as_str())
            .ok_or("нет url в downloadInfo")?;
        Ok((str_of(di, "codec"), url.to_string()))
    }

    pub fn download_to(&self, url: &str, path: &std::path::Path, stop: &std::sync::atomic::AtomicBool) -> Res<u64> {
        use std::io::{Read as _, Write as _};
        let mut resp = self.http.get(self.content_url(url)?).send()
            .map_err(|e| format!("сеть: {}", crate::config::chain(&e.without_url())))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let expected = resp.content_length();
        if expected.is_some_and(|len| len > MAX_AUDIO_BYTES) {
            return Err(AUDIO_TOO_LARGE.into());
        }
        let mut f = std::fs::File::create(path).map_err(|e| format!("файл: {e}"))?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut n = 0u64;
        loop {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(STOPPED.into());
            }
            let k = resp.read(&mut buf).map_err(|e| format!("загрузка прервалась: {e}"))?;
            if k == 0 {
                break;
            }
            n += k as u64;
            if n > MAX_AUDIO_BYTES {
                return Err(AUDIO_TOO_LARGE.into());
            }
            f.write_all(&buf[..k]).map_err(|e| format!("файл: {e}"))?;
        }
        f.sync_all().map_err(|e| format!("файл: {e}"))?;
        if expected.is_some_and(|e| e != n) {
            return Err(format!("загрузка оборвалась: {n} из {} байт", expected.unwrap_or(0)));
        }
        Ok(n)
    }

    pub fn open_from(&self, url: &str, from: u64) -> Res<reqwest::blocking::Response> {
        let mut req = self.http.get(self.content_url(url)?).header(reqwest::header::ACCEPT_ENCODING, "identity").timeout(STREAM_TIMEOUT);
        if from > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={from}-"));
        }
        let resp = req.send().map_err(|e| format!("сеть: {}", crate::config::chain(&e.without_url())))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        if from > 0 && resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err("сервер не отдаёт файл с середины".into());
        }
        Ok(resp)
    }

    pub fn fetch_cover(&self, url: &str) -> Res<Vec<u8>> {
        crate::client::download_cover(&self.http, url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_limits_apply_even_without_a_trustworthy_content_length() {
        let data = b"test";
        assert_eq!(read_metadata(&data[..], None, 4).unwrap(), "test");
        assert!(read_metadata(&data[..], Some(5), 4).is_err());
        assert!(read_metadata(&data[..], Some(2), 3).is_err());
        assert!(read_metadata(&data[..], None, 3).is_err());
        assert!(read_metadata(&[255][..], None, 4).is_err());
    }

    #[test]
    fn only_preview_streams_use_a_bounded_duration_hint() {
        let variant = |preview, bitrate| StreamUrl {
            url: String::new(),
            format: String::new(),
            again: Again::Variant(VariantKey { codec: "mp3".into(), preview, bitrate }),
        };
        assert_eq!(variant(false, 128).preview_duration(Some(160_000)), None);
        assert_eq!(variant(true, 128).preview_duration(Some(160_000)), Some(Duration::from_secs(10)));
        assert_eq!(variant(true, 0).preview_duration(None), Some(Duration::from_secs(30)));
        assert_eq!(variant(true, 1).preview_duration(Some(u64::MAX)), Some(Duration::from_secs(30)));
    }

    #[test]
    fn guest_requires_an_explicit_preview_and_cannot_modify_an_account() {
        let choices = [
            json!({"codec":"mp3","bitrateInKbps":320,"preview":false}),
            json!({"codec":"mp3","bitrateInKbps":320}),
            json!({"codec":"mp3","bitrateInKbps":64,"preview":true}),
        ];
        assert!(pick_preview(&choices[..2]).is_none());
        assert_eq!(pick_preview(&choices), Some(&choices[2]));
        let guest = Api::guest();
        assert!(guest.token().is_empty());
        assert_eq!(guest.send_text(guest.req(Method::POST, "/account/settings")).unwrap_err(), "Для этого действия нужен вход");
        let req = guest.req(Method::GET, "/account/status").header("Authorization", "unwanted");
        assert!(guest.send_text(req).is_err());
    }


    #[test]
    fn search_keeps_reachable_shelves_and_reports_a_total_outage() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = Api::local_server(format!("http://{}", server.local_addr().unwrap()));
        let worker = std::thread::spawn(move || {
            for _ in 0..6 {
                let (mut stream, _) = server.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut lines = BufReader::new(&stream).lines();
                let request = lines.next().unwrap().unwrap();
                for line in lines {
                    if line.unwrap().is_empty() { break; }
                }
                let (status, body) = if request.starts_with("GET /search/suggestions/q2v ") {
                    ("200 OK", r#"{"items":[{"query":"Chopin"}]}"#)
                } else {
                    ("503 Service Unavailable", "")
                };
                write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let result = api.search_landing().unwrap();
        worker.join().unwrap();
        assert_eq!(result.suggestions, ["Chopin"]);
        assert!(result.mixes.is_empty());
        assert!(api.search_landing().is_err());
    }

    #[test]
    fn artist_catalog_stops_on_a_page_cycle_even_when_metadata_changes() {
        let tracks = collect_artist_tracks(|page| {
            assert!(page < 3, "unbounded pagination");
            Ok(json!({"tracks":[{"id":page % 2 + 1, "title":format!("page {page}")}],"pager":{"total":100}}))
        }).unwrap();
        assert_eq!(tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["1", "2"]);
    }

    #[test]
    fn artist_catalog_keeps_server_order_beyond_ten_pages() {
        let tracks = collect_artist_tracks(|page| {
            let first = page * 100;
            let tracks: Vec<_> = (first..(first + 100).min(1002))
                .map(|i| serde_json::json!({"id": 2000 - i, "title": "Track"}))
                .collect();
            Ok(serde_json::json!({"tracks": tracks, "pager": {"total": 1002}}))
        }).unwrap();
        assert_eq!(tracks.len(), 1002);
        assert!(tracks.iter().enumerate().all(|(i, t)| t.id == (2000 - i).to_string()));
    }

    #[test]
    fn liked_waves_are_keyed_by_sorted_unique_seeds() {
        let v = serde_json::json!({ "values": { "likedWaves": { "info": { "revision": 7 }, "values": { "liked": [
            { "seeds": ["genre:rock"], "timestamp": "2026-11-01T00:00:00Z" },
            { "seeds": ["mood:calm", "activity:road-trip", "mood:calm"], "timestamp": "2026-11-02T00:00:00Z" },
            { "timestamp": "2026-11-03T00:00:00Z" }
        ] } } } });
        let keys = parse_liked_waves(&v).unwrap();
        assert_eq!(keys.len(), 2);
        assert!(keys.contains("genre:rock"));
        assert!(keys.contains("activity:road-trip,mood:calm"));
        assert_eq!(wave_key(&["mood:calm".into(), "activity:road-trip".into()]), "activity:road-trip,mood:calm");
        assert!(parse_liked_waves(&serde_json::json!({ "values": {} })).is_none());
    }

    #[test]
    fn experiments_on_are_those_in_group_on() {
        let v = serde_json::json!({
            "WebNextWaveLikesAndShares": { "group": "on", "value": { "title": "on" } },
            "WebNextVibeDescription": { "group": "default", "value": { "title": "default" } },
            "WebNextOther": { "value": { "title": "on" } }
        });
        let on = experiments_on(&v);
        assert!(on.contains("WebNextWaveLikesAndShares"));
        assert_eq!(on.len(), 1);
        assert!(experiments_on(&serde_json::json!([])).is_empty());
    }

    #[test]
    fn album_label_link_requires_a_numeric_id() {
        let mut data = serde_json::json!({
            "id": 1, "title": "Album", "labels": [{"id": 12, "name": "Label"}]
        });
        for (id, expected) in [
            (serde_json::json!(12), Some(12)),
            (serde_json::json!("12"), Some(12)),
            (Value::Null, None),
            (serde_json::json!(0), None),
            (serde_json::json!("12/other"), None),
        ] {
            data["labels"][0]["id"] = id;
            let album = parse_album(&data).unwrap();
            assert_eq!(album.label, "Label");
            assert_eq!(album.label_id.map(NonZeroU64::get), expected);
        }
    }

    #[test]
    fn lrc() {
        let l = parse_lrc("[00:04.64] Uh, check\n[00:05.99] \n[01:15.26] Are you listening?\n[01:20.00]");
        assert_eq!(l.len(), 3);
        assert!((l[2].from - 75.26).abs() < 0.01);
        assert_eq!(l[2].to, Some(80.0));
        assert_eq!(l[0].to, Some(5.99));
        assert_eq!(l[1].text, "");
    }

    #[test]
    fn decomposed_artist() {
        let t = parse_track(&json!({"id": 1, "title": "A", "artists": [
            {"id": 3, "name": "A & B", "decomposed": [{"id": 9, "name": "без разделителя"}, " & ", {"id": 4, "name": "B"}, ", "]},
            {"id": 5, "name": "C"}
        ]})).unwrap();
        assert_eq!(t.artists, "A & B, C");
        let parts: Vec<&str> = t.artist_list[0].decomposed.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(parts, ["B"]);
        assert!(t.artist_list[1].decomposed.is_empty());
    }

    #[test]
    fn pic_size() {
        assert_eq!(pic("avatars.yandex.net/a/%%", 200), "https://avatars.yandex.net/a/200x200");
        let promo = "avatars.yandex.net/get-music-feed-promotion/1/a-landing.image/%%";
        assert_eq!(pic(promo, 356), "https://avatars.yandex.net/get-music-feed-promotion/1/a-landing.image/400x400");
        assert_eq!(pic(promo, 445), "https://avatars.yandex.net/get-music-feed-promotion/1/a-landing.image/800x800");
        let nested = "avatars.yandex.net/get-music-feed-promotion/https://avatars.yandex.net/get-music-misc/2419084/promo-landing-image-123/orig/%%";
        assert_eq!(pic(nested, 445), "https://avatars.yandex.net/get-music-misc/2419084/promo-landing-image-123/orig");
        let foreign = "avatars.yandex.net/get-music-feed-promotion/https://example.com/image/orig/%%";
        assert_eq!(pic(foreign, 445), "https://avatars.yandex.net/get-music-feed-promotion/https://example.com/image/orig/800x800");
    }

    #[test]
    fn credits_and_html() {
        let v = json!({"credits": [
            {"title": "Исполнитель", "value": "почтисчастье"},
            {"title": "Автор музыки", "value": ""},
            {"title": "Лейбл", "value": "Свет и Тени"}]});
        assert_eq!(
            parse_credits(&v),
            vec![("Исполнитель".to_string(), "почтисчастье".to_string()), ("Лейбл".to_string(), "Свет и Тени".to_string())]
        );
        assert!(parse_credits(&json!({})).is_empty());
        assert_eq!(plain_text("<p>Гость &laquo;А&raquo;</p><p>Ведущие: <b>Б</b> &amp; В<br/>Слушайте</p>"), "Гость «А»\nВедущие: Б & В\nСлушайте");
        assert_eq!(plain_text("просто текст"), "просто текст");
    }

    #[test]
    fn album_disks() {
        let disks = |v: Value| album_tracks(&v).iter().map(|t| t.disk).collect::<Vec<_>>();
        let t = |id: u32, vol: u32| json!({"id": id, "title": "t", "albums": [{"id": 1, "trackPosition": {"volume": vol, "index": 1}}]});
        assert_eq!(disks(json!({"volumes": [[t(1, 1), t(2, 1)]]})), vec![None, None]);
        assert_eq!(disks(json!({"volumes": [[t(1, 1), t(2, 1)], [t(3, 2)], [t(4, 3), t(5, 3)]]})), vec![Some(1), None, Some(2), Some(3), None]);
        assert_eq!(disks(json!({"volumes": [[t(1, 3)], [t(2, 2), t(3, 2)], [t(4, 1)]]})), vec![Some(3), Some(2), None, Some(1)]);
        let bare = |id: u32| json!({"id": id, "title": "t"});
        assert_eq!(disks(json!({"volumes": [[bare(1)], [], [bare(2)]]})), vec![Some(1), Some(3)]);
    }

    #[test]
    fn track_kind() {
        let t = |kind: &str| parse_track(&json!({"id": 1, "title": "A", "type": kind})).unwrap();
        assert!(t("podcast-episode").is_episode());
        assert!(t("audiobook").is_chapter() && !t("audiobook").is_episode());
        assert!(!t("fairy-tale").is_chapter() && !t("fairy-tale").is_episode());
        assert!(!t("music").is_episode() && !t("music").is_chapter());
        let plain = parse_track(&json!({"id": 1, "title": "A"})).unwrap();
        assert!(!plain.is_episode() && !plain.is_chapter());
    }

    #[test]
    fn podcast_about_and_dates() {
        let a = parse_album(&json!({"id": 1, "title": "P", "type": "podcast", "description": "Раз&laquo;два&raquo;<br>три",
            "contentWarning": "explicit", "labels": [{"id": 7, "name": "L"}, "Без id"]})).unwrap();
        let about = a.about.unwrap();
        assert_eq!(about.description, "Раз«два»\nтри");
        assert!(about.explicit);
        assert_eq!(about.labels, vec![(NonZeroU64::new(7), "L".to_string()), (None, "Без id".to_string())]);
        assert!(parse_album(&json!({"id": 1, "title": "A", "type": "album"})).unwrap().about.is_none());
        let day = |d: &str| parse_track(&json!({"id": 1, "title": "A", "pubDate": d})).unwrap().pub_date;
        assert_eq!(day("2026-11-24"), chrono::NaiveDate::from_ymd_opt(2026, 11, 24));
        let local = chrono::DateTime::parse_from_rfc3339("2026-11-24T12:00:00+00:00").unwrap().with_timezone(&chrono::Local).date_naive();
        assert_eq!(day("2026-11-24T12:00:00+00:00"), Some(local));
        assert_eq!(day("вчера"), None);
    }

    #[test]
    fn cutout_like_vibe_page() {
        let artist = json!({"id": 2, "name": "B", "cutoutCover": {"uri": "avatars.yandex.net/artist/%%"}});
        let release = parse_track(&json!({"id": 1, "title": "A", "artists": [artist], "cutoutCover": {"uri": "avatars.yandex.net/release/%%"}})).unwrap();
        assert_eq!(release.cutout_url().as_deref(), Some("https://avatars.yandex.net/release/orig"));
        let own = parse_track(&json!({"id": 1, "title": "A", "artists": [artist]})).unwrap();
        assert_eq!(own.cutout_url().as_deref(), Some("https://avatars.yandex.net/artist/orig"));
        let none = parse_track(&json!({"id": 1, "title": "A", "cutoutCover": {"uri": "avatars.yandex.net/release/%%"}})).unwrap();
        assert_eq!(none.cutout_url(), None);
    }

    fn variants() -> Vec<Value> {
        vec![
            json!({"codec": "mp3", "bitrateInKbps": 320, "preview": true, "downloadInfoUrl": "https://storage.mds.yandex.net/preview"}),
            json!({"codec": "mp3", "bitrateInKbps": 64, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/low"}),
            json!({"codec": "mp3", "bitrateInKbps": 192, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/mid"}),
            json!({"codec": "mp3", "bitrateInKbps": 320, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/high"}),
        ]
    }

    #[test]
    fn quality_picks_bitrate_and_resume_keeps_that_variant() {
        let arr = variants();
        assert_eq!(pick_variant(&arr, 0).unwrap()["downloadInfoUrl"], "https://storage.mds.yandex.net/high");
        assert_eq!(pick_variant(&arr, 1).unwrap()["downloadInfoUrl"], "https://storage.mds.yandex.net/mid");
        assert_eq!(pick_variant(&arr, 2).unwrap()["downloadInfoUrl"], "https://storage.mds.yandex.net/low");
        let key = variant_key(pick_variant(&arr, 0).unwrap());
        let later = [
            json!({"codec": "mp3", "bitrateInKbps": 64, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/low-2"}),
            json!({"codec": "mp3", "bitrateInKbps": 320, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/high-2"}),
            json!({"codec": "aac", "bitrateInKbps": 320, "preview": false, "downloadInfoUrl": "https://storage.mds.yandex.net/aac"}),
        ];
        let again = find_variant(&later, &key).unwrap();
        assert_eq!(again["bitrateInKbps"], 320);
        assert_eq!(again["codec"], "mp3");
        assert_eq!(pick_variant(&later, 2).unwrap()["downloadInfoUrl"], "https://storage.mds.yandex.net/low-2");
        assert!(find_variant(&later[..1], &key).is_none());
    }

    #[test]
    fn direct_mp3_keeps_host_path_and_ts() {
        let xml = "<download-info><host>storage.mds.yandex.net</host><path>/x/y</path><ts>1700000000</ts><s>abc</s></download-info>";
        let url = direct_mp3(xml).unwrap();
        assert!(url.starts_with("https://storage.mds.yandex.net/get-mp3/"), "{url}");
        assert!(url.ends_with("/1700000000/x/y"), "{url}");
        assert_eq!(url, direct_mp3(xml).unwrap());
    }
}

#[test]
fn account_rejection_is_distinct_from_malformed_and_temporary_responses() {
    use reqwest::StatusCode as Code;
    assert_eq!(Api::parse_account(Code::UNAUTHORIZED, "").err().as_deref(), Some(LOGIN_REQUIRED));
    assert_eq!(Api::parse_account(Code::FORBIDDEN, "").err().as_deref(), Some(ACCOUNT_DENIED));
    for (status, body) in [(Code::OK, "bad"), (Code::OK, r#"{"result":{"account":{}}}"#), (Code::BAD_GATEWAY, "")] {
        let err = Api::parse_account(status, body).err().unwrap();
        assert_ne!(err, LOGIN_REQUIRED);
        assert_ne!(err, ACCOUNT_DENIED);
    }
    let body = r#"{"result":{"account":{"uid":12345},"plus":{"hasPlus":true}}}"#;
    let account = Api::parse_account(Code::OK, body).unwrap();
    assert_eq!(account.uid, "12345");
    assert!(account.has_plus);
}
