
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const POLL: Duration = Duration::from_secs(30 * 60);

static RETRY_AT: AtomicU64 = AtomicU64::new(0);

const ASSET: &str = concat!(env!("CARGO_PKG_NAME"), ".exe");
const APK: &str = "yamusic-rs-arm64-v8a.apk";

pub static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

fn repository() -> Option<&'static str> {
    let repo = option_env!("YAMUSIC_UPDATE_REPOSITORY")?.trim().strip_prefix("https://github.com/")?;
    let (owner, name) = repo.split_once('/')?;
    let valid = |part: &str| !part.is_empty() && part != "." && part != ".."
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    (valid(owner) && valid(name)).then_some(repo)
}

pub fn available() -> bool {
    repository().is_some()
}

pub fn changes_url(version: &str) -> String {
    let repo = repository().unwrap_or_default();
    format!("https://github.com/{repo}/compare/v{}...v{version}", env!("CARGO_PKG_VERSION"))
}

pub const AFTER_UPDATE: &str = "--after-update";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub page: String,
    pub exe: Option<(String, u64, String)>,
}

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|hop| {
            if hop.previous().len() >= 5 || !github_url(hop.url()) {
                return hop.error("недопустимый адрес перенаправления GitHub");
            }
            hop.follow()
        }))
        .user_agent(concat!("yamusic-rs/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())
}

fn github_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(url.host_str(), Some("github.com" | "api.github.com" | "release-assets.githubusercontent.com" | "objects.githubusercontent.com"))
}

const MAX_EXE_SIZE: u64 = 256 * 1024 * 1024;

fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.trim().trim_start_matches('v').split(['.', '-']).map(|p| p.parse::<u32>());
    Some((it.next()?.ok()?, it.next()?.ok()?, it.next().unwrap_or(Ok(0)).ok()?))
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn retry_at(headers: &reqwest::header::HeaderMap, now: u64) -> Option<u64> {
    let num = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<u64>().ok();
    let at = match num("retry-after") {
        Some(secs) => now.saturating_add(secs),
        None if num("x-ratelimit-remaining") == Some(0) => num("x-ratelimit-reset")?,
        None => return None,
    };
    Some(at.max(now + 60))
}

fn limited(at: u64) -> String {
    let time = chrono::DateTime::from_timestamp(at as i64, 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default();
    format!("GitHub ограничил запросы до {time}")
}

pub fn next_check() -> Duration {
    POLL.max(Duration::from_secs(RETRY_AT.load(Ordering::Relaxed).saturating_sub(unix_now())))
}

pub fn check() -> Result<Option<Release>, String> {
    let Some(repo) = repository() else { return Ok(None) };
    let at = RETRY_AT.load(Ordering::Relaxed);
    if at > unix_now() {
        return Err(limited(at));
    }
    let resp = client()?.get(format!("https://api.github.com/repos/{repo}/releases/latest")).send().map_err(|e| crate::config::chain(&e.without_url()))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        if let Some(at) = retry_at(resp.headers(), unix_now()) {
            RETRY_AT.store(at, Ordering::Relaxed);
            return Err(format!("{} (HTTP {})", limited(at), resp.status().as_u16()));
        }
        return Err(format!("GitHub: HTTP {}", resp.status()));
    }
    const MAX_METADATA_BYTES: u64 = 2 * 1024 * 1024;
    let mut metadata = Vec::new();
    resp.take(MAX_METADATA_BYTES + 1).read_to_end(&mut metadata).map_err(|e| e.to_string())?;
    if metadata.len() as u64 > MAX_METADATA_BYTES {
        return Err("метаданные релиза слишком большие".into());
    }
    let v: serde_json::Value = serde_json::from_slice(&metadata).map_err(|e| e.to_string())?;
    let tag = v.get("tag_name").and_then(|t| t.as_str()).ok_or("в релизе нет версии")?;
    let (Some(latest), Some(current)) = (parse_version(tag), parse_version(env!("CARGO_PKG_VERSION"))) else {
        return Err(format!("непонятная версия {tag}"));
    };
    if latest <= current {
        return Ok(None);
    }
    let assets = v.get("assets").and_then(|a| a.as_array()).filter(|_| cfg!(windows));
    let exe = assets.and_then(|assets| {
        let a = assets.iter().find(|a| a.get("name").and_then(|n| n.as_str()) == Some(ASSET))?;
        let url = a.get("browser_download_url")?.as_str()?.to_string();
        let size = a.get("size")?.as_u64()?;
        let sha = a.get("digest")?.as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
        Some((url, size, sha))
    });
    let apk = v
        .get("assets")
        .and_then(|a| a.as_array())
        .filter(|_| cfg!(target_os = "android"))
        .and_then(|assets| assets.iter().find(|a| a.get("name").and_then(|n| n.as_str()) == Some(APK)))
        .and_then(|a| a.get("browser_download_url")?.as_str());
    Ok(Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        page: apk
            .or_else(|| v.get("html_url").and_then(|u| u.as_str()))
            .and_then(crate::client::browser_url)
            .unwrap_or_else(|| format!("https://github.com/{repo}/releases")),
        exe,
    }))
}

fn old_path(exe: &Path) -> PathBuf {
    exe.with_extension("old.exe")
}

pub fn install(r: &Release) -> Result<PathBuf, String> {
    let (url, size, sha) = r.exe.as_ref().ok_or("у релиза нет exe")?;
    let repo = repository().ok_or("источник обновлений не настроен")?;
    let url = reqwest::Url::parse(url).map_err(|_| "некорректный адрес обновления")?;
    if !github_url(&url) || url.host_str() != Some("github.com")
        || !url.path().starts_with(&format!("/{repo}/releases/download/"))
        || !(1..=MAX_EXE_SIZE).contains(size) || sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("недопустимые метаданные обновления".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut download = client()?
        .get(url)
        .timeout(Duration::from_secs(600))
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("загрузка: {}", crate::config::chain(&e.without_url())))?;
    if download.content_length().is_some_and(|length| length != *size) {
        return Err("размер файла отличается от указанного в релизе".into());
    }
    let new = exe.with_extension("new.exe");
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&new)
        .map_err(|e| format!("не удалось создать временный файл обновления: {e}"))?;
    let verified = download_verified(&mut download, &mut file, *size, sha)
        .and_then(|()| file.sync_all().map_err(|e| e.to_string()));
    drop(file);
    if let Err(e) = verified {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    let old = old_path(&exe);
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(&exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(format!("не удалось заменить exe: {e}"));
    }
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe);
        let _ = std::fs::remove_file(&new);
        return Err(format!("не удалось заменить exe: {e}"));
    }
    Ok(exe)
}

fn download_verified(reader: &mut impl Read, file: &mut impl Write, size: u64, sha: &str) -> Result<(), String> {
    let mut remain = size;
    let mut digest = Sha256::new();
    let mut buf = [0; 32 * 1024];
    while remain > 0 {
        let limit = remain.min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..limit]).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("файл скачался не целиком".into());
        }
        digest.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        remain -= n as u64;
    }
    if reader.read(&mut buf[..1]).map_err(|e| e.to_string())? != 0 {
        return Err("размер файла отличается от указанного в релизе".into());
    }
    let got: String = digest.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != sha {
        return Err("контрольная сумма не совпала".into());
    }
    Ok(())
}

pub fn relaunch(exe: &Path) -> Result<(), String> {
    std::process::Command::new(exe)
        .arg(AFTER_UPDATE)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("новая версия не запустилась: {e}"))
}

pub fn cleanup() {
    let Ok(exe) = std::env::current_exe() else { return };
    let old = old_path(&exe);
    if !old.exists() {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..10 {
            if std::fs::remove_file(&old).is_ok() || !old.exists() {
                return;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_version("1.10"), Some((1, 10, 0)));
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("latest"), None);
    }

    #[test]
    fn streamed_update_checks_size_and_digest() {
        let payload = b"release-data";
        let size = payload.len() as u64;
        let hash = format!("{:x}", Sha256::digest(payload));
        let mut out = Vec::new();
        assert!(download_verified(&mut payload.as_slice(), &mut out, size, &hash).is_ok());
        assert_eq!(out, payload);
        assert!(download_verified(&mut payload.as_slice(), &mut Vec::new(), size - 1, &hash).is_err());
        assert!(download_verified(&mut payload.as_slice(), &mut Vec::new(), size + 1, &hash).is_err());
        assert!(download_verified(&mut payload.as_slice(), &mut Vec::new(), size, &"0".repeat(64)).is_err());
    }

    #[test]
    fn github_download_origins() {
        let url = |s: &str| reqwest::Url::parse(s).unwrap();
        assert!(github_url(&url("https://release-assets.githubusercontent.com/asset")));
        assert!(github_url(&url("https://github.com/Gol1kill/yamusic-rs/releases")));
        assert!(!github_url(&url("http://github.com/")));
        assert!(!github_url(&url("https://github.com.example.com/")));
    }

    #[test]
    fn rate_limit() {
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut h = reqwest::header::HeaderMap::new();
            for (name, value) in pairs {
                h.insert(*name, value.parse().unwrap());
            }
            h
        };
        assert_eq!(retry_at(&headers(&[("retry-after", "120")]), 1000), Some(1120));
        assert_eq!(retry_at(&headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "4600")]), 1000), Some(4600));
        assert_eq!(retry_at(&headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "900")]), 1000), Some(1060));
        assert_eq!(retry_at(&headers(&[("x-ratelimit-remaining", "41"), ("x-ratelimit-reset", "4600")]), 1000), None);
        assert_eq!(retry_at(&headers(&[]), 1000), None);
    }

    #[test]
    fn paths() {
        assert_eq!(old_path(Path::new(r"C:\a\yamusic-rs.exe")), Path::new(r"C:\a\yamusic-rs.old.exe"));
        assert_eq!(ASSET, "yamusic-rs.exe");
    }
}
