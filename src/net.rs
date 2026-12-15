//! HTTP-клиент с необязательным прокси.
//!
//! Spotify Web API из некоторых сетей может быть недоступен. Тогда достаточно
//! указать прокси — либо переменной окружения `SPOTYLITE_PROXY`, либо файлом
//! `%APPDATA%\MoyPleer\proxy.txt` (одна строка, например `socks5h://127.0.0.1:1080`).
//! Звук при этом идёт напрямую через Soloist и прокси не нужен.
use std::path::PathBuf;
use std::time::Duration;

pub fn client(timeout: Duration) -> reqwest::blocking::Client {
    let mut b = reqwest::blocking::Client::builder().timeout(timeout);
    if let Some(p) = proxy_url() {
        if proxy_reachable(&p) {
            match reqwest::Proxy::all(&p) {
                Ok(proxy) => {
                    eprintln!("[net] использую прокси {p}");
                    b = b.proxy(proxy);
                }
                Err(e) => eprintln!("[net] некорректный прокси {p}: {e}"),
            }
        } else {
            eprintln!("[net] прокси {p} не отвечает — иду напрямую");
        }
    }
    b.build().expect("http client")
}

/// Прокси из файла может остаться от прошлого запуска (например, VPN выключен).
/// Быстро проверяем, что на его адресе вообще кто-то слушает, иначе не ломаем
/// весь API — просто работаем напрямую.
fn proxy_reachable(p: &str) -> bool {
    let rest = p.split("://").nth(1).unwrap_or(p);
    let hostport = rest
        .rsplit('@')
        .next()
        .unwrap_or(rest)
        .split('/')
        .next()
        .unwrap_or(rest);
    let default_port = if p.starts_with("https") {
        443
    } else if p.starts_with("http") {
        80
    } else {
        1080
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, pt)) => match pt.parse::<u16>() {
            Ok(n) => (h.trim_matches(|c| c == '[' || c == ']'), n),
            Err(_) => return false,
        },
        None => (hostport, default_port),
    };
    use std::net::{TcpStream, ToSocketAddrs};
    let addrs = match (host, port).to_socket_addrs() {
        Ok(a) => a,
        Err(_) => return false,
    };
    addrs.into_iter().any(|addr| {
        TcpStream::connect_timeout(&addr, Duration::from_millis(900)).is_ok()
    })
}

fn proxy_url() -> Option<String> {
    if let Ok(p) = std::env::var("SPOTYLITE_PROXY") {
        let p = p.trim().to_string();
        if !p.is_empty() {
            return Some(p);
        }
    }
    let base = std::env::var("APPDATA").ok()?;
    let path = PathBuf::from(base).join("MoyPleer").join("proxy.txt");
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim();
    if text.is_empty() || text.starts_with('#') {
        None
    } else {
        Some(text.to_string())
    }
}
