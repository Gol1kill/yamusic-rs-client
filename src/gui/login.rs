
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use reqwest::Url;
use sha2::{Digest, Sha256};
use slint::{Image, SharedPixelBuffer};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

pub(super) const DEVICE_VERIFICATION_URL: &str = "https://oauth.yandex.ru/device";
const CALLBACK_PORT: u16 = 49173;
const CALLBACK_PATH: &str = "/oauth/callback";

pub(super) const REDIRECT_URI: &str = "http://127.0.0.1:49173/oauth/callback";

pub(super) fn public_client(input: &str) -> Option<String> {
    let id = input.trim();
    let device_id = option_env!("YAMUSIC_OAUTH_CLIENT_ID").unwrap_or_default();
    (id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()) && !id.eq_ignore_ascii_case(device_id))
        .then(|| id.to_ascii_lowercase())
}

pub(super) fn account_client() -> Option<String> {
    std::env::var("YAMUSIC_ACCOUNT_OAUTH_CLIENT_ID").ok().as_deref().and_then(public_client)
        .or_else(|| option_env!("YAMUSIC_ACCOUNT_OAUTH_CLIENT_ID").and_then(public_client))
}

pub(super) fn authorize_account(client_id: &str, cancel: &std::sync::atomic::AtomicBool) -> Result<crate::auth::Token, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, CALLBACK_PORT))
        .map_err(|e| format!("Не удалось открыть локальный адрес входа: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| format!("Не удалось подготовить вход: {e}"))?;
    let mut random = [0; 64];
    getrandom::fill(&mut random).map_err(|e| format!("Не удалось подготовить вход: {e}"))?;
    let (state, verifier) = (URL_SAFE_NO_PAD.encode(&random[..32]), URL_SAFE_NO_PAD.encode(&random[32..]));
    let url = authorization_url(client_id, &state, &verifier)?;
    crate::sys::open_url(url.as_str());

    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("Вход отменён".into());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let result = read_callback(&mut stream, &state);
                let Some(result) = result else {
                    respond(&mut stream, "400 Bad Request", "Эта ссылка не относится к текущему входу.");
                    continue;
                };
                let token = result.and_then(|code| crate::auth::exchange_account_code(client_id, &code, &verifier))
                    .and_then(|token| {
                        crate::api::Api::new(&token.access).account()
                            .map_err(|_| "Яндекс Музыка не приняла выданный OAuth-токен".to_string())?;
                        Ok(token)
                    });
                let message = if token.is_ok() { "Вход выполнен. Можно вернуться в Яндекс Музыку RS." }
                    else { "Вход не завершён. Подробности в Яндекс Музыке RS." };
                respond(&mut stream, "200 OK", message);
                return token;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("Ошибка локального входа: {e}")),
        }
    }
    Err("Время входа истекло. Проверьте зарегистрированный Redirect URI и попробуйте снова.".into())
}

fn authorization_url(client_id: &str, state: &str, verifier: &str) -> Result<Url, String> {
    let mut url = Url::parse(&format!("{}/authorize", crate::client::OAUTH_BASE)).map_err(|e| e.to_string())?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"), ("client_id", client_id), ("redirect_uri", REDIRECT_URI),
        ("scope", crate::auth::SCOPE), ("state", state), ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"), ("force_confirm", "yes"),
    ]);
    Ok(url)
}

fn read_callback(stream: &mut TcpStream, state: &str) -> Option<Result<String, String>> {
    stream.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    stream.set_write_timeout(Some(Duration::from_millis(500))).ok()?;
    let until = Instant::now() + Duration::from_secs(2);
    let mut bytes = Vec::new();
    let mut chunk = [0; 1024];
    while bytes.len() < 8192 && Instant::now() < until {
        let count = stream.read(&mut chunk).ok()?;
        if count == 0 { break; }
        bytes.extend_from_slice(&chunk[..count]);
        if bytes.windows(4).any(|end| end == b"\r\n\r\n") {
            let request = std::str::from_utf8(&bytes).ok()?;
            return callback_code(request.lines().next()?, state);
        }
    }
    None
}

fn callback_code(request: &str, state: &str) -> Option<Result<String, String>> {
    let (target, version) = request.strip_prefix("GET ")?.split_once(' ')?;
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") || target.split_once('?')?.0 != CALLBACK_PATH { return None; }
    let url = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    let query: Vec<_> = url.query_pairs().collect();
    let one = |key| {
        let mut values = query.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_ref());
        let value = values.next().filter(|v| !v.is_empty())?;
        values.next().is_none().then_some(value)
    };
    if one("state")? != state || query.iter().filter(|(k, _)| k == "code" || k == "error").count() != 1 {
        return None;
    }
    if let Some(error) = one("error") {
        let message = match error {
            "access_denied" => "Вход отменён в Яндекс ID",
            "invalid_scope" => "OAuth-приложению нужны права Яндекс Музыки",
            _ => "Яндекс ID отклонил запрос входа",
        };
        return Some(Err(message.into()));
    }
    one("code").map(|code| Ok(code.to_owned()))
}

fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}", message.len());
}

pub(super) fn device_verification_qr() -> Image {
    let Ok(code) = qrcode::QrCode::new(DEVICE_VERIFICATION_URL) else {
        return Image::default();
    };
    let pixels = code.render::<image::Rgb<u8>>().module_dimensions(6, 6).build();
    Image::from_rgb8(SharedPixelBuffer::clone_from_slice(
        pixels.as_raw(),
        pixels.width(),
        pixels.height(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_accepts_only_public_client_ids() {
        let expected = "0123456789abcdef0123456789abcdef";
        assert_eq!(public_client(&format!("  {} ", expected.to_uppercase())).as_deref(), Some(expected));
        for value in ["", "not-an-id", "https://example.org", "0123456789abcdef0123456789abcdeg", "0123456789abcdef0123456789abcdef0"] {
            assert_eq!(public_client(value), None);
        }
        assert_eq!(REDIRECT_URI, format!("http://127.0.0.1:{CALLBACK_PORT}{CALLBACK_PATH}"));
    }

    #[test]
    fn account_authorization_uses_pkce_without_device_parameters() {
        let url = authorization_url("client", "session", "verifier").unwrap();
        let query: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(url.origin().ascii_serialization(), "https://oauth.yandex.ru");
        assert_eq!(url.path(), "/authorize");
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["redirect_uri"], "http://127.0.0.1:49173/oauth/callback");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["state"], "session");
        assert!(!query.contains_key("code_verifier"));
        assert!(!query.contains_key("device_id"));
    }

    #[test]
    fn callback_requires_the_current_session() {
        let request = "GET /oauth/callback?code=example&state=session HTTP/1.1";
        assert_eq!(callback_code(request, "session"), Some(Ok("example".into())));
        assert_eq!(callback_code(request, "another-session"), None);
        assert_eq!(callback_code("GET /oauth/callback?code=example&state=session&state=other HTTP/1.1", "session"), None);
        for args in ["code=a&error=b", "code=a&code=b", "error=a&error=b&code=c", "code="] {
            let ambig = format!("GET /oauth/callback?state=session&{args} HTTP/1.1");
            assert_eq!(callback_code(&ambig, "session"), None);
        }
        assert_eq!(callback_code("GET /other?code=example&state=session HTTP/1.1", "session"), None);
        assert!(callback_code("GET /oauth/callback?error=access_denied&state=session HTTP/1.1", "session").unwrap().is_err());
    }
}
