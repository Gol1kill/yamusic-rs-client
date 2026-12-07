
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

pub const CROSSFADE_SECS: u32 = 6;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    #[serde(skip)]
    pub token: Option<String>,
    #[serde(skip)]
    pub refresh_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_sealed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_sealed: Option<String>,
    #[cfg_attr(windows, serde(skip_serializing))]
    #[serde(rename = "token", skip_serializing_if = "Option::is_none")]
    token_plain: Option<String>,
    pub token_expires: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_oauth_client: Option<String>,
    pub volume: f32,
    pub discord_enabled: bool,
    pub discord_app_id: String,
    pub theme: String,
    pub android_system_colors: bool,
    pub android_haptics: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub accent_color: String,
    pub quality: u8,
    pub eq_on: bool,
    pub eq_preset: usize,
    pub eq_preamp: f32,
    pub eq_gains: [f32; 10],
    pub lang: String,
    pub navbar_collapsed: bool,
    pub hide_nav_trends: bool,
    pub hide_nav_concerts: bool,
    pub hide_nav_nonmusic: bool,
    pub mode: String,
    pub download_dir: String,
    pub download_flac: bool,
    pub log_volume: bool,
    pub hidden_blocks: Vec<HiddenBlock>,
    pub check_updates: bool,
    pub update_notify_only: bool,
    pub allow_explicit: bool,
    pub add_to_end: bool,
    pub wave_motion: bool,
    pub crossfade_secs: u32,
    pub window_pos: Option<[i32; 2]>,
    pub window_size: Option<[u32; 2]>,
    pub window_maximized: bool,
    pub mini_pos: Option<[i32; 2]>,
    pub hotkeys: std::collections::BTreeMap<String, Vec<String>>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct HiddenBlock {
    pub id: String,
    pub title: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            token: None,
            refresh_token: None,
            token_sealed: None,
            refresh_sealed: None,
            token_plain: None,
            token_expires: None,
            account_oauth_client: None,
            volume: 0.6,
            discord_enabled: false,
            discord_app_id: String::new(),
            theme: "system".into(),
            android_system_colors: true,
            android_haptics: true,
            accent_color: String::new(),
            quality: 0,
            eq_on: false,
            eq_preset: 1,
            eq_preamp: 1.0,
            eq_gains: [0.0; 10],
            lang: "ru".into(),
            navbar_collapsed: false,
            hide_nav_trends: false,
            hide_nav_concerts: false,
            hide_nav_nonmusic: false,
            mode: "smooth".into(),
            download_dir: String::new(),
            download_flac: false,
            log_volume: false,
            hidden_blocks: Vec::new(),
            check_updates: false,
            update_notify_only: false,
            allow_explicit: true,
            add_to_end: false,
            wave_motion: false,
            crossfade_secs: 0,
            window_pos: None,
            window_size: None,
            window_maximized: false,
            mini_pos: None,
            hotkeys: Default::default(),
        }
    }
}

pub fn dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let base = crate::sys::config_base();
        let dir = base.join("yamusic-rs");
        if !dir.exists() {
            if let Some(old) = ["yamusic-lite", "yawave"].iter().map(|n| base.join(n)).find(|p| p.exists()) {
                if std::fs::rename(&old, &dir).is_err() {
                    return old;
                }
            }
        }
        dir
    })
    .clone()
}

pub fn cache_dir() -> PathBuf {
    #[cfg(windows)]
    return dir();
    #[cfg(not(windows))]
    return crate::sys::cache_base().join("yamusic-rs");
}

impl Config {
    pub fn crossfade(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.crossfade_secs.into())
    }

    pub fn load() -> Self {
        let path = dir().join("config.json");
        let mut c = match std::fs::read_to_string(&path) {
            Ok(s) => Self::parse(&s).unwrap_or_else(|| {
                let (c, bad) = Self::parse_by_field(&s);
                if let Ok(backup) = serde_json::from_str::<serde_json::Value>(&s) {
                    if let Some(clean) = backup_without_tokens(backup) {
                        let _ = write_private(&dir().join("config.json.bad"), clean.as_bytes());
                    }
                }
                log(format!("config.json не читается целиком, сброшены: {}", bad.join(", ")));
                c
            }),
            Err(_) => Config::default(),
        };
        c.token = c.token_sealed.as_deref().and_then(crate::secret::open);
        c.refresh_token = c.refresh_sealed.as_deref().and_then(crate::secret::open);
        if c.token.is_none() && c.token_sealed.is_some() {
            log("сохранённый токен не прочитался (другая учётная запись, связка ключей заперта или в ней нет записи?) — нужно войти заново");
        }
        if let Some(plain) = c.token_plain.take() {
            if c.token.is_none() && !plain.trim().is_empty() {
                c.token = Some(plain.trim().to_string());
            }
            #[cfg(windows)]
            c.save();
        }
        c
    }

    fn parse(s: &str) -> Option<Self> {
        serde_json::from_str(s).ok()
    }

    fn parse_by_field(s: &str) -> (Self, Vec<String>) {
        let Ok(serde_json::Value::Object(file)) = serde_json::from_str(s) else { return (Config::default(), vec!["всё".into()]) };
        let Ok(mut merged) = serde_json::to_value(Config::default()) else { return (Config::default(), vec!["всё".into()]) };
        let mut c = Config::default();
        let mut bad = Vec::new();
        for (key, value) in file {
            let mut probe = merged.clone();
            probe[key.as_str()] = value;
            if let Ok(parsed) = serde_json::from_value::<Config>(probe.clone()) {
                merged = probe;
                c = parsed;
            } else {
                bad.push(key);
            }
        }
        (c, bad)
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(dir());
        let mut disk = self.clone();
        if let Some(t) = &self.token {
            disk.token_sealed = crate::secret::seal("token", t);
        }
        if let Some(t) = &self.refresh_token {
            disk.refresh_sealed = crate::secret::seal("refresh", t);
        }
        #[cfg(not(windows))]
        {
            disk.token_plain = if disk.token_sealed.is_none() { self.token.clone() } else { None };
        }
        if let Ok(s) = serde_json::to_string_pretty(&disk) {
            let path = dir().join("config.json");
            let tmp = dir().join("config.json.tmp");
            if write_private(&tmp, s.as_bytes()).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn forget_token(&mut self) {
        self.token = None;
        self.token_sealed = None;
        self.account_oauth_client = None;
    }

    pub fn forget_refresh(&mut self) {
        self.refresh_token = None;
        self.refresh_sealed = None;
    }
}

fn backup_without_tokens(mut backup: serde_json::Value) -> Option<String> {
    let fields = backup.as_object_mut()?;
    for key in ["token", "token_sealed", "refresh_token", "refresh_sealed", "token_expires", "account_oauth_client"] {
        fields.remove(key);
    }
    serde_json::to_string_pretty(&backup).ok()
}

fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
        let _ = std::fs::remove_file(path);
    }
    o.open(path)?.write_all(data)
}

pub fn chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(x) = src {
        s.push_str(": ");
        s.push_str(&x.to_string());
        src = x.source();
    }
    s
}

pub fn log(msg: impl AsRef<str>) {
    let msg = msg.as_ref();
    #[cfg(debug_assertions)]
    eprintln!("{msg}");
    if cfg!(test) {
        return;
    }
    let _ = std::fs::create_dir_all(dir());
    let path = dir().join("log.txt");
    if std::fs::metadata(&path).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{t}] {msg}");
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}


#[cfg(test)]
#[test]
fn desktop_config_and_recovery_remove_plaintext_credentials() {
    let c = Config::parse(r#"{"token":"legacy","theme":"dark"}"#).unwrap();
    assert_eq!(c.token_plain.as_deref(), Some("legacy"));
    if cfg!(windows) {
        assert!(serde_json::to_value(c).unwrap().get("token").is_none());
    }
    let raw = serde_json::json!({"token":"access","token_sealed":"sealed","refresh_sealed":"refresh","theme":"dark"});
    let backup: serde_json::Value = serde_json::from_str(&backup_without_tokens(raw).unwrap()).unwrap();
    assert_eq!(backup, serde_json::json!({"theme":"dark"}));
}

#[cfg(test)]
#[test]
fn bad_value_resets_only_itself() {
    let s = r#"{"volume": null, "theme": "dark", "crossfade_secs": 6, "eq_gains": [1.0]}"#;
    assert!(Config::parse(s).is_none());
    let (c, mut bad) = Config::parse_by_field(s);
    bad.sort();
    assert_eq!(bad, ["eq_gains", "volume"]);
    assert_eq!(c.theme, "dark");
    assert_eq!(c.crossfade_secs, 6);
    assert_eq!(c.volume, Config::default().volume);
    assert_eq!(c.eq_gains, Config::default().eq_gains);
}

#[test]
fn accent_color_round_trips_independently_of_theme() {
    let old: Config = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
    assert!(old.accent_color.is_empty());

    let saved: Config = serde_json::from_str(r##"{"theme":"light","accent_color":"#2750AA"}"##).unwrap();
    let restored: Config = serde_json::from_value(serde_json::to_value(saved).unwrap()).unwrap();
    assert_eq!(restored.theme, "light");
    assert_eq!(restored.accent_color, "#2750AA");
}
