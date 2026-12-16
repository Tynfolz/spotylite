//! Авторизация Spotify через OAuth 2.0 + PKCE (без сторонних серверов).
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CLIENT_ID: &str = "62b8073f11214b1494acbe49dbc98345";
pub const REDIRECT: &str = "http://127.0.0.1:8888/callback";
pub const PORT: u16 = 8888;

/// Встроенный client id Spotify (keymaster) больше не используется: с августа
/// 2026 Spotify отдаёт ключи дешифрования только официальным клиентам, поэтому
/// звук идёт через Spotify Soloist (см. player.rs).

const SCOPES: &str = "streaming user-read-private user-read-email \
playlist-read-private playlist-read-collaborative user-library-read \
user-library-modify user-modify-playback-state user-read-playback-state \
user-read-currently-playing playlist-modify-private playlist-modify-public \
user-follow-read user-follow-modify";

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    pub expires_at: u64, // unix ms
}

fn cfg_dir() -> std::path::PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    let dir = std::path::PathBuf::from(base).join("MoyPleer");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn file_path(name: &str) -> std::path::PathBuf {
    cfg_dir().join(name)
}

fn read_tokens(name: &str) -> Option<Tokens> {
    let s = std::fs::read_to_string(file_path(name)).ok()?;
    serde_json::from_str::<Tokens>(&s).ok().filter(|t| !t.access.is_empty())
}

fn write_tokens(name: &str, t: &Tokens) {
    if let Ok(s) = serde_json::to_string_pretty(t) {
        let _ = std::fs::write(file_path(name), s);
    }
}

pub fn load() -> Option<Tokens> {
    read_tokens("tokens.json")
}

pub fn save(t: &Tokens) {
    write_tokens("tokens.json", t);
}

pub fn clear() {
    let _ = std::fs::remove_file(file_path("tokens.json"));
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn is_fresh(t: &Tokens) -> bool {
    t.expires_at > now_ms() + 120_000
}

fn tokens_from_json(v: &serde_json::Value, old_refresh: Option<&str>) -> Result<Tokens, String> {
    let access = v
        .get("access_token")
        .and_then(|x| x.as_str())
        .ok_or_else(|| format!("Нет access_token в ответе: {v}"))?
        .to_string();
    let expires_in = v.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(3600);
    let refresh = v
        .get("refresh_token")
        .and_then(|x| x.as_str())
        .map(String::from)
        .or_else(|| old_refresh.map(String::from))
        .unwrap_or_default();
    Ok(Tokens {
        access,
        refresh,
        expires_at: now_ms() + expires_in * 1000 - 30_000,
    })
}

fn refresh_with(client_id: &str, old: &Tokens) -> Result<Tokens, String> {
    let cl = crate::net::client(std::time::Duration::from_secs(25));
    let resp = cl
        .post("https://accounts.spotify.com/api/token")
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", old.refresh.as_str()),
            ("client_id", client_id),
        ])
        .send()
        .map_err(|e| format!("Нет связи со Spotify: {e}"))?;
    let status = resp.status();
    let v: serde_json::Value = resp.json().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("Не удалось обновить токен: {v}"));
    }
    tokens_from_json(&v, Some(&old.refresh))
}

pub fn refresh(old: &Tokens) -> Result<Tokens, String> {
    let t = refresh_with(CLIENT_ID, old)?;
    save(&t);
    Ok(t)
}

/// Полный вход через браузер. Блокирующий — вызывать из отдельного потока.
pub fn login() -> Result<Tokens, String> {
    let t = flow(CLIENT_ID, PORT, "/callback", SCOPES, "Можно вернуться в плеер и закрыть эту вкладку.")?;
    save(&t);
    Ok(t)
}

fn flow(
    client_id: &str,
    port: u16,
    path: &str,
    scopes: &str,
    done_text: &str,
) -> Result<Tokens, String> {
    let mut vb = [0u8; 48];
    rand::thread_rng().fill_bytes(&mut vb);
    let verifier = URL_SAFE_NO_PAD.encode(vb);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));

    let redirect = format!("http://127.0.0.1:{port}{path}");
    let server = tiny_http::Server::http(("127.0.0.1", port)).map_err(|e| {
        format!("Не удалось занять порт {port} (возможно, запущено старое приложение): {e}")
    })?;

    let url = format!(
        "https://accounts.spotify.com/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}&code_challenge_method=S256&code_challenge={}",
        client_id,
        urlencoding::encode(&redirect),
        urlencoding::encode(scopes),
        challenge
    );
    webbrowser::open(&url).map_err(|e| format!("Не удалось открыть браузер: {e}"))?;

    // ждём возврата с ?code=...
    let code = loop {
        let req = match server.recv() {
            Ok(r) => r,
            Err(e) => return Err(e.to_string()),
        };
        let raw = req.url().to_string();
        if !raw.starts_with(path) {
            let _ = req.respond(tiny_http::Response::from_string("ok"));
            continue;
        }
        let q = raw.split_once('?').map(|x| x.1).unwrap_or("");
        let mut code: Option<String> = None;
        let mut err: Option<String> = None;
        for kv in q.split('&') {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            let v = urlencoding::decode(v).map(|c| c.to_string()).unwrap_or_default();
            match k {
                "code" => code = Some(v),
                "error" => err = Some(v),
                _ => {}
            }
        }
        let html = format!(
            "<!doctype html><html><body style=\"background:#121212;color:#eee;font-family:Segoe UI,sans-serif;text-align:center;padding-top:90px\"><div style=\"font-size:52px\">🎵</div><h1 style=\"font-weight:600\">Готово!</h1><p style=\"color:#9a9a9a\">{done_text}</p></body></html>"
        );
        let _ = req.respond(
            tiny_http::Response::from_string(html).with_header(
                tiny_http::Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap(),
            ),
        );
        if let Some(e) = err {
            return Err(format!("Spotify отказал во входе: {e}"));
        }
        if let Some(c) = code {
            break c;
        }
    };

    let cl = crate::net::client(std::time::Duration::from_secs(25));
    let resp = cl
        .post("https://accounts.spotify.com/api/token")
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("client_id", client_id),
            ("code_verifier", verifier.as_str()),
        ])
        .send()
        .map_err(|e| format!("Нет связи со Spotify: {e}"))?;
    let status = resp.status();
    let v: serde_json::Value = resp.json().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("Ошибка обмена кода: {v}"));
    }
    tokens_from_json(&v, None)
}
