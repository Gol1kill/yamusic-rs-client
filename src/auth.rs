
use crate::client::OAUTH_BASE;
use serde_json::Value;
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

pub(crate) const SCOPE: &str = "music:content music:read music:write";

pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub interval: u64,
    pub expires_in: u64,
}

pub struct Token {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_in: Option<u64>,
}

pub enum Poll {
    Pending,
    Done(Token),
    Failed(String),
}

fn client() -> Result<&'static reqwest::blocking::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::blocking::Client, String>> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(6))
            .build()
            .map_err(|e| format!("HTTP-клиент OAuth: {e}"))
    }).as_ref().map_err(Clone::clone)
}

fn post(form: &[(&str, &str)], path: &str) -> Result<Value, String> {
    const LIMIT: u64 = 64 * 1024;
    let resp = client()?.post(format!("{OAUTH_BASE}{path}")).form(form).send().map_err(|error| {
        if error.is_timeout() { "истекло время ожидания ответа OAuth" } else { "ошибка сети OAuth" }
    })?;
    let status = resp.status();
    let mut body = Vec::new();
    resp.take(LIMIT + 1).read_to_end(&mut body).map_err(|_| "не удалось прочитать ответ OAuth".to_string())?;
    if body.len() as u64 > LIMIT {
        return Err("ответ OAuth слишком большой".into());
    }
    serde_json::from_slice(&body).map_err(|_| format!("некорректный ответ OAuth (HTTP {status})"))
}

pub fn device_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let path = crate::config::dir().join("device");
        if let Ok(id) = std::fs::read_to_string(&path) {
            let id = id.trim();
            if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return id.to_string();
            }
        }
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).expect("системный генератор случайных чисел");
        let id: String = bytes.iter().map(|x| format!("{x:02x}")).collect();
        let _ = std::fs::create_dir_all(crate::config::dir());
        let _ = std::fs::write(&path, &id);
        id
    })
}

fn device_client() -> Result<(&'static str, &'static str), String> {
    match (option_env!("YAMUSIC_OAUTH_CLIENT_ID"), option_env!("YAMUSIC_OAUTH_CLIENT_SECRET")) {
        (Some(id), Some(secret)) if !id.trim().is_empty() && !secret.trim().is_empty() => Ok((id, secret)),
        _ => Err("В этой сборке не настроен вход через Яндекс ID".into()),
    }
}

#[cfg(windows)]
pub fn device_configured() -> bool {
    device_client().is_ok()
}

pub fn device_code() -> Result<DeviceCode, String> {
    let (client_id, _) = device_client()?;
    let id = device_id();
    let v = post(
        &[("client_id", client_id), ("device_id", id), ("device_name", env!("APP_NAME")), ("scope", SCOPE)],
        "/device/code",
    )?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
    let n = |k: &str| v.get(k).and_then(|x| x.as_u64());
    match (s("device_code"), s("user_code")) {
        (Some(device_code), Some(user_code)) => Ok(DeviceCode {
            device_code,
            user_code,
            interval: n("interval").unwrap_or(5).max(1),
            expires_in: n("expires_in").unwrap_or(300),
        }),
        _ => Err("Яндекс не выдал код входа".into()),
    }
}

fn token_from(v: &Value) -> Option<Token> {
    let credential = |key| v.get(key)?.as_str()
        .filter(|value| !value.is_empty() && value.bytes().all(|b| b.is_ascii_graphic()))
        .map(str::to_owned);
    Some(Token {
        access: credential("access_token")?,
        refresh: credential("refresh_token"),
        expires_in: v.get("expires_in").and_then(|x| x.as_u64()),
    })
}

pub fn poll(device_code: &str) -> Poll {
    let (client_id, client_secret) = match device_client() {
        Ok(client) => client,
        Err(error) => return Poll::Failed(error),
    };
    let v = match post(
        &[
            ("grant_type", "device_code"),
            ("code", device_code),
            ("client_id", client_id),
            ("client_secret", client_secret),
        ],
        "/token",
    ) {
        Ok(v) => v,
        Err(_) => return Poll::Pending,
    };
    if let Some(t) = token_from(&v) {
        return Poll::Done(t);
    }
    match v.get("error").and_then(|e| e.as_str()) {
        Some("authorization_pending") | Some("slow_down") => Poll::Pending,
        Some("expired_token") => Poll::Failed("срок действия кода входа истёк".into()),
        Some("access_denied") => Poll::Failed("вход отменён в Яндекс ID".into()),
        _ => Poll::Failed("вход не удался".into()),
    }
}

pub fn revoke(access: &str) -> Result<(), String> {
    let (client_id, client_secret) = device_client()?;
    let v = post(
        &[("access_token", access), ("client_id", client_id), ("client_secret", client_secret)],
        "/revoke_token",
    )?;
    if v.get("status").and_then(|s| s.as_str()) == Some("ok") {
        Ok(())
    } else {
        Err("Яндекс не отозвал токен".into())
    }
}

#[cfg(not(target_os = "android"))]
pub(crate) fn exchange_account_code(client_id: &str, code: &str, verifier: &str) -> Result<Token, String> {
    let response = post(&[
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("code_verifier", verifier),
    ], "/token")?;
    if let Some(scope) = response.get("scope").and_then(Value::as_str) {
        if !SCOPE.split_ascii_whitespace().all(|required| scope.split_ascii_whitespace().any(|granted| granted == required)) {
            return Err("OAuth-приложению нужны права Яндекс Музыки".into());
        }
    }
    token_from(&response).ok_or_else(|| "Яндекс OAuth не выдал токен входа".into())
}

pub fn refresh(refresh_token: &str, account_client: Option<&str>) -> Result<Token, String> {
    let (client_id, client_secret) = match account_client {
        Some(client_id) => (client_id, None),
        None => {
            let (client_id, client_secret) = device_client()?;
            (client_id, Some(client_secret))
        }
    };
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", client_id),
    ];
    if let Some(client_secret) = client_secret {
        form.push(("client_secret", client_secret));
    }
    let v = post(&form, "/token")?;
    token_from(&v).ok_or_else(|| "не удалось продлить вход".to_string())
}

#[test]
fn oauth_credentials_cannot_be_empty_or_contain_controls() {
    for value in ["", " ", "part one", "part\nother"] {
        assert!(token_from(&serde_json::json!({"access_token":value})).is_none());
    }
    let raw = serde_json::json!({"access_token":"example","refresh_token":"","expires_in":3600});
    let token = token_from(&raw).unwrap();
    assert_eq!(token.access, "example");
    assert!(token.refresh.is_none());
    assert_eq!(token.expires_in, Some(3600));
}
