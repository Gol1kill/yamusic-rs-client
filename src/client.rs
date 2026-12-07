
use std::io::Read;
use std::sync::OnceLock;

use reqwest::blocking::{Client, ClientBuilder};
use reqwest::redirect::Policy;
use reqwest::Url;

pub const API_BASE: &str = "https://api.music.yandex.net";

pub const OAUTH_BASE: &str = "https://oauth.yandex.ru";

pub const MP3_SALT: &str = "XGRlBW9FXlekgbPrRHuSiA";
pub const SIGN_KEY: &str = "p93jhgh689SBReK6ghtw62";

pub const ANDROID_CLIENT: &str = "YandexMusicAndroid/24023621";
const DESKTOP_VERSION_FALLBACK: &str = "5.126.1";

pub fn desktop_client() -> &'static str {
    static CLIENT: OnceLock<String> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let version = crate::assets::Asar::open()
            .and_then(|mut a| a.read("package.json"))
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v.get("version")?.as_str().map(String::from))
            .filter(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'))
            .unwrap_or_else(|| DESKTOP_VERSION_FALLBACK.to_string());
        format!("YandexMusicDesktopAppWindows/{version}")
    })
}

#[cfg(target_os = "android")]
pub const ANDROID_APP_CLIENT: &str = "YandexMusicAndroid/24026572";

#[cfg(target_os = "android")]
pub fn mobile_device_header() -> &'static str {
    static HEADER: OnceLock<String> = OnceLock::new();
    HEADER.get_or_init(|| device_header().replace("os=win32; os_version=", "os=Android; os_version=15"))
}

pub fn device_header() -> &'static str {
    static HEADER: OnceLock<String> = OnceLock::new();
    HEADER.get_or_init(|| {
        use sha2::{Digest, Sha256};
        let id = crate::auth::device_id();
        let uuid = format!("{}-{}-{}-{}-{}", &id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..32]);
        let device: String = Sha256::digest(id.as_bytes()).iter().map(|x| format!("{x:02x}")).collect();
        format!("manufacturer=; model=; uuid={uuid}; os=win32; os_version=; device_id={device}; clid=0")
    })
}

fn host_in(url: &Url, domain: &str) -> bool {
    url.host_str().is_some_and(|host| host == domain || host.strip_suffix(domain).is_some_and(|prefix| prefix.ends_with('.')))
}

fn safe_origin(url: &Url, scheme: &str) -> bool {
    url.scheme() == scheme && url.port().is_none() && url.username().is_empty() && url.password().is_none()
}

pub fn token_allowed(url: &Url) -> bool {
    safe_origin(url, "https") && ["yandex.net", "yandex.ru"].iter().any(|d| host_in(url, d))
}

pub fn ynison_allowed(url: &Url) -> bool {
    safe_origin(url, "wss") && ["music.yandex.net", "music.yandex.ru"].iter().any(|d| host_in(url, d))
}

fn media_allowed(url: &Url) -> bool {
    token_allowed(url) || (safe_origin(url, "https") && host_in(url, "yastatic.net"))
}

pub fn media_url(raw: &str) -> Result<Url, String> {
    Url::parse(raw).ok().filter(media_allowed).ok_or_else(|| "недопустимый адрес контента Яндекс Музыки".into())
}

pub fn media_client() -> ClientBuilder {
    let redirects = Policy::custom(|hop| {
        if hop.previous().len() >= 10 || !media_allowed(hop.url()) {
            return hop.error("недопустимое перенаправление Яндекс Музыки");
        }
        hop.follow()
    });
    Client::builder().https_only(true).referer(false).redirect(redirects)
}

pub fn download_cover(http: &Client, url: &str) -> Result<Vec<u8>, String> {
    const LIMIT: u64 = 16 * 1024 * 1024;
    const TOO_LARGE: &str = "обложка превышает лимит размера";
    let url = media_url(url)?;
    let redact = |error: reqwest::Error| crate::config::chain(&error.without_url());
    let mut response = http.get(url.clone()).send().map_err(redact)?;
    if matches!(response.status(), reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::NOT_FOUND) {
        if let Some(original) = original_cover_url(url) {
            drop(response);
            response = http.get(original).send().map_err(redact)?;
        }
    }
    let response = response.error_for_status().map_err(redact)?;
    if response.content_length().is_some_and(|len| len > LIMIT) {
        return Err(TOO_LARGE.into());
    }
    let mut bytes = Vec::new();
    response.take(LIMIT + 1).read_to_end(&mut bytes).map_err(|e| format!("чтение обложки: {e}"))?;
    if bytes.len() as u64 > LIMIT {
        return Err(TOO_LARGE.into());
    }
    Ok(bytes)
}

fn original_cover_url(mut url: Url) -> Option<Url> {
    if !matches!(url.host_str(), Some("avatars.yandex.net" | "avatars.mds.yandex.net"))
        || !url.path().starts_with("/get-music-")
    {
        return None;
    }
    let (parent, size) = url.path().rsplit_once('/')?;
    let (width, height) = size.split_once('x')?;
    if width.parse::<u32>().ok()? == 0 || height.parse::<u32>().ok()? == 0 {
        return None;
    }
    let path = format!("{parent}/orig");
    url.set_path(&path);
    Some(url)
}

pub fn browser_url(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url.trim()).ok()?;
    let ok = u.scheme() == "https" && u.host_str().is_some_and(|h| !h.is_empty()) && u.username().is_empty() && u.password().is_none();
    ok.then(|| u.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_urls() {
        assert_eq!(browser_url("https://music.yandex.ru/promo").as_deref(), Some("https://music.yandex.ru/promo"));
        assert!(browser_url(" https://github.com/a/b/releases/tag/v1.2.0 ").is_some());
        assert!(browser_url("http://music.yandex.ru/").is_none());
        assert!(browser_url("file:///C:/Windows/System32/calc.exe").is_none());
        assert!(browser_url(r"\\evil.com\share\x.exe").is_none());
        assert!(browser_url("ms-msdt:/id PCWDiagnostic").is_none());
        assert!(browser_url("search-ms:query=x").is_none());
        assert!(browser_url("javascript:alert(1)").is_none());
        assert!(browser_url("httpx://music.yandex.ru/").is_none());
        assert!(browser_url("https://music.yandex.ru@evil.com/").is_none());
        assert!(browser_url("").is_none());
    }

    #[test]
    fn hosts() {
        let ok = |s: &str| token_allowed(&reqwest::Url::parse(s).unwrap());
        assert!(ok("https://api.music.yandex.net/account/status"));
        assert!(ok("https://storage.mds.yandex.net/download-info/1"));
        assert!(!ok("http://api.music.yandex.net/"));
        assert!(!ok("https://evil.com/yandex.net"));
        assert!(!ok("https://yandex.net.evil.com/"));
        assert!(!ok("https://notyandex.ru/"));
    }

    #[test]
    fn media_hosts_require_trusted_https() {
        assert!(media_url("https://avatars.mds.yandex.net/get-music-content/42/400x400").is_ok());
        assert!(media_url("https://s1.strm.yandex.ru/audio").is_ok());
        assert!(media_url("https://yastatic.net/cover.png").is_ok());
        for url in ["https://127.0.0.1/", "https://[::1]/", "http://avatars.yandex.net/", "https://avatars.yandex.net:1234/", "https://user@avatars.yandex.net/", "https://yastatic.net.example.com/"] {
            assert!(media_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn cover_fallback_preserves_the_avatar_origin_and_asset() {
        let cover = media_url("https://avatars.yandex.net/get-music-feed-promotion/1/art/800x800").unwrap();
        assert_eq!(
            original_cover_url(cover).unwrap().as_str(),
            "https://avatars.yandex.net/get-music-feed-promotion/1/art/orig"
        );
        for uri in [
            "https://avatars.yandex.net/get-music-feed-promotion/1/art/orig",
            "https://avatars.yandex.net/get-afishanew/1/art/800x800",
            "https://yastatic.net/get-music-content/1/art/200x200",
        ] {
            assert!(original_cover_url(media_url(uri).unwrap()).is_none(), "{uri}");
        }
    }
}
