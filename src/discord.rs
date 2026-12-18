//! Discord Rich Presence через локальный IPC Discord (именованные каналы
//! `\\.\pipe\discord-ipc-N`). Без сторонних библиотек: только std и serde_json.
//!
//! Работает в отдельном потоке. Интерфейс присылает «желаемый» статус
//! (`Cmd::Update`), а поток сам подключается к Discord, шлёт handshake и
//! `SET_ACTIVITY`, переподключается после перезапуска Discord и очищает
//! статус при выключении настройки или выходе из приложения.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub enum Cmd {
    /// Показать статус (`Some`) или очистить его (`None`).
    Update(Option<Presence>),
    /// Выход из приложения.
    Quit,
}

/// Что показывать в Discord: тип «слушает», трек, исполнитель и таймер.
#[derive(Clone, PartialEq, Eq)]
pub struct Presence {
    pub client_id: String,
    pub details: String,
    pub state: String,
    pub start: Option<u64>,
    pub end: Option<u64>,
}

impl Presence {
    /// Статус «слушает spotylite» для трека. `pos_ms` — текущая позиция,
    /// `playing` — идёт ли воспроизведение (на паузе таймер не показываем).
    pub fn new(
        client_id: &str,
        title: &str,
        artist: &str,
        duration_ms: u32,
        pos_ms: u32,
        playing: bool,
    ) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let (start, end) = if playing && duration_ms > 0 {
            let pos_s = (pos_ms.min(duration_ms) / 1000) as u64;
            let dur_s = (duration_ms / 1000).max(1) as u64;
            let start = now.saturating_sub(pos_s);
            (Some(start), Some(start + dur_s))
        } else {
            (None, None)
        };
        let details = if title.trim().is_empty() {
            "spotylite".to_string()
        } else {
            title.trim().to_string()
        };
        let state = if artist.trim().is_empty() {
            "spotylite".to_string()
        } else {
            artist.trim().to_string()
        };
        Self {
            client_id: client_id.trim().to_string(),
            details,
            state,
            start,
            end,
        }
    }
}

/// Запустить фоновый поток Discord RPC и вернуть канал команд.
pub fn start() -> Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("discord-rpc".into())
        .spawn(move || run(rx));
    tx
}

fn run(rx: Receiver<Cmd>) {
    let mut desired: Option<Presence> = None;
    let mut stream: Option<File> = None;
    let mut connected_client = String::new();
    let mut sent: Option<Presence> = None;
    let mut retry_at = Instant::now();
    let mut nonce: u64 = 1;

    loop {
        // Есть ли работа прямо сейчас: подключиться или отправить новый статус.
        let busy = match (&desired, &stream) {
            (None, None) => false,
            (None, Some(_)) => true,
            (Some(_), None) => true,
            (Some(want), Some(_)) => {
                connected_client != want.client_id || sent.as_ref() != Some(want)
            }
        };
        let wait = if busy {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(400)
        };
        match rx.recv_timeout(wait) {
            Ok(Cmd::Update(p)) => {
                desired = p.filter(|p| !p.client_id.is_empty());
            }
            Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }

        let Some(want) = desired.clone() else {
            // Настройка выключена или трека нет — убираем статус и закрываем канал.
            if let Some(mut f) = stream.take() {
                if sent.is_some() {
                    let _ = send_activity(&mut f, &serde_json::Value::Null, nonce);
                }
            }
            connected_client.clear();
            sent = None;
            continue;
        };

        // Сменился Application ID — старое соединение больше не подходит.
        if stream.is_some() && connected_client != want.client_id {
            stream = None;
            sent = None;
            connected_client.clear();
            retry_at = Instant::now();
        }
        if stream.is_none() {
            if Instant::now() < retry_at {
                continue;
            }
            match connect(&want.client_id) {
                Some(f) => {
                    stream = Some(f);
                    connected_client = want.client_id.clone();
                    sent = None;
                }
                None => {
                    // Discord не запущен или RPC выключен — попробуем позже.
                    retry_at = Instant::now() + Duration::from_secs(4);
                    continue;
                }
            }
        }
        if sent.as_ref() != Some(&want) {
            let activity = build_activity(&want);
            let f = stream.as_mut().unwrap();
            if send_activity(f, &activity, nonce).is_ok() {
                nonce = nonce.wrapping_add(1);
                sent = Some(want);
            } else {
                // Канал закрылся (Discord перезапустили) — переподключимся.
                stream = None;
                sent = None;
                connected_client.clear();
                retry_at = Instant::now() + Duration::from_secs(3);
            }
        }
    }

    // Выход из приложения: очищаем статус, если соединение ещё живо.
    if let Some(mut f) = stream.take() {
        if sent.is_some() {
            let _ = send_activity(&mut f, &serde_json::Value::Null, nonce);
        }
    }
}

/// Подключиться к первому свободному каналу Discord и отправить handshake.
fn connect(client_id: &str) -> Option<File> {
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        let Ok(mut f) = OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        let handshake = serde_json::json!({ "v": 1, "client_id": client_id }).to_string();
        if write_frame(&mut f, 0, &handshake).is_ok() {
            return Some(f);
        }
    }
    None
}

fn write_frame(f: &mut File, op: u32, json: &str) -> std::io::Result<()> {
    let len = json.len() as u32;
    let mut buf = Vec::with_capacity(8 + json.len());
    buf.extend_from_slice(&op.to_le_bytes());
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(json.as_bytes());
    f.write_all(&buf)?;
    f.flush()
}

fn read_frame(f: &mut File) -> std::io::Result<(u32, String)> {
    let mut hdr = [0u8; 8];
    f.read_exact(&mut hdr)?;
    let op = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
    if len > 4 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "слишком длинный кадр Discord IPC",
        ));
    }
    let mut body = vec![0u8; len];
    f.read_exact(&mut body)?;
    Ok((op, String::from_utf8_lossy(&body).into_owned()))
}

/// Отправить `SET_ACTIVITY` и дождаться ответа на него (Discord присылает
/// также READY и события — пропускаем всё, кроме ответа с нашим nonce).
fn send_activity(
    f: &mut File,
    activity: &serde_json::Value,
    nonce: u64,
) -> std::io::Result<()> {
    let nonce_s = format!("spotylite-{nonce}");
    let payload = serde_json::json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": std::process::id(),
            "activity": activity,
        },
        "nonce": nonce_s,
    });
    write_frame(f, 1, &payload.to_string())?;
    for _ in 0..8 {
        let (op, body) = read_frame(f)?;
        if op == 3 || op == 4 {
            // CLOSE / PING с нашей стороны не ждём ничего полезного.
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "Discord закрыл соединение",
            ));
        }
        if op != 1 {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else {
            continue;
        };
        if v.get("nonce").and_then(|n| n.as_str()) == Some(nonce_s.as_str()) {
            if v.get("evt").and_then(|e| e.as_str()) == Some("ERROR") {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    format!("Discord RPC: {body}"),
                ));
            }
            return Ok(());
        }
    }
    Ok(())
}

fn build_activity(p: &Presence) -> serde_json::Value {
    let mut a = serde_json::Map::new();
    // 2 — «Listening to …»: «слушает spotylite».
    a.insert("type".into(), serde_json::json!(2));
    a.insert(
        "details".into(),
        serde_json::json!(truncate_chars(&p.details, 128)),
    );
    a.insert(
        "state".into(),
        serde_json::json!(truncate_chars(&p.state, 128)),
    );
    if let (Some(start), Some(end)) = (p.start, p.end) {
        if end > start {
            a.insert(
                "timestamps".into(),
                serde_json::json!({ "start": start, "end": end }),
            );
        }
    }
    serde_json::Value::Object(a)
}

/// Discord принимает details/state длиной 2–128 символов.
fn truncate_chars(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.is_empty() {
        return "spotylite".to_string();
    }
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}
