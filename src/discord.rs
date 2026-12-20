//! Discord Rich Presence через локальный IPC Discord (именованные каналы
//! `\\.\pipe\discord-ipc-N`). Без сторонних библиотек: только std и serde_json.
//!
//! Работает в отдельном потоке. Интерфейс присылает «желаемый» статус
//! (`Cmd::Update`), а поток сам подключается к Discord, шлёт handshake,
//! дожидается `READY`, отправляет `SET_ACTIVITY`, переподключается после
//! перезапуска Discord и очищает статус при выключении настройки или выходе
//! из приложения.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Сколько ждём ответа Discord на handshake или `SET_ACTIVITY`.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

#[link(name = "kernel32")]
extern "system" {
    fn PeekNamedPipe(
        pipe: *mut c_void,
        buffer: *mut c_void,
        buffer_size: u32,
        bytes_read: *mut u32,
        total_bytes_avail: *mut u32,
        bytes_left_this_message: *mut u32,
    ) -> i32;
}

pub enum Cmd {
    /// Показать статус (`Some`) или очистить его (`None`).
    Update(Option<Presence>),
    /// Выход из приложения.
    Quit,
}

/// Что показывать в Discord: тип «слушает», трек, исполнитель, обложка и таймер.
#[derive(Clone, PartialEq, Eq)]
pub struct Presence {
    pub client_id: String,
    pub details: String,
    pub state: String,
    /// Обложка трека (URL): Discord сам проксирует её в `mp:external/...`.
    pub image: Option<String>,
    /// Подсказка при наведении на обложку (альбом или название плеера).
    pub image_text: String,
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
        album: &str,
        image: Option<&str>,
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
        // Обложку отдаём как есть (обычно https://i.scdn.co/image/...):
        // Discord при получении сам заменяет URL на проксированный
        // `mp:external/...`, так что заранее её резолвить не нужно.
        let image = image
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let image_text = if album.trim().is_empty() {
            "spotylite".to_string()
        } else {
            album.trim().to_string()
        };
        Self {
            client_id: client_id.trim().to_string(),
            details,
            state,
            image,
            image_text,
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
            Err(RecvTimeoutError::Timeout) => {
                // Пока статус не меняется, присматриваем за соединением:
                // ответить на PING и заметить, что Discord перезапустили.
                if let Some(f) = stream.as_mut() {
                    if poll_connection(f).is_err() {
                        stream = None;
                        sent = None;
                        connected_client.clear();
                        retry_at = Instant::now() + Duration::from_secs(2);
                    }
                }
            }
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

/// Подключиться к первому свободному каналу Discord, отправить handshake
/// и дождаться `READY`.
fn connect(client_id: &str) -> Option<File> {
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        let Ok(mut f) = OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        let handshake = serde_json::json!({ "v": 1, "client_id": client_id }).to_string();
        if write_frame(&mut f, 0, &handshake).is_err() {
            continue;
        }
        if wait_ready(&mut f) {
            return Some(f);
        }
    }
    None
}

/// Дождаться `READY` после handshake. Discord не обрабатывает `SET_ACTIVITY`,
/// отправленный вдогонку handshake: пока handshake не завершён, такой кадр
/// теряется, и активность не появляется.
fn wait_ready(f: &mut File) -> bool {
    let deadline = Instant::now() + IO_TIMEOUT;
    loop {
        let Ok((op, body)) = read_frame(f, deadline) else {
            return false;
        };
        match op {
            1 => {
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else {
                    continue;
                };
                match v.get("evt").and_then(|e| e.as_str()) {
                    Some("READY") => return true,
                    Some("ERROR") => return false,
                    _ => {}
                }
            }
            2 => return false,
            3 => {
                // PING — отвечаем PONG.
                let _ = write_frame(f, 4, &body);
            }
            _ => {}
        }
    }
}

/// Проверить соединение, пока статус не меняется: дочитать и обработать
/// накопившиеся кадры (PING → PONG). Ошибка означает, что канал закрыт.
fn poll_connection(f: &mut File) -> std::io::Result<()> {
    while readable(f)? {
        let deadline = Instant::now() + Duration::from_secs(1);
        let (op, body) = read_frame(f, deadline)?;
        if op == 3 {
            write_frame(f, 4, &body)?;
        }
    }
    Ok(())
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

/// Есть ли в канале непрочитанные данные. Не блокируется; ошибка означает,
/// что канал закрыт.
fn readable(f: &File) -> std::io::Result<bool> {
    let mut avail: u32 = 0;
    let ok = unsafe {
        PeekNamedPipe(
            f.as_raw_handle() as *mut c_void,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut avail,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(avail > 0)
}

/// Дождаться данных в канале до `deadline`.
fn wait_readable(f: &File, deadline: Instant) -> std::io::Result<()> {
    loop {
        if readable(f)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "Discord IPC не отвечает",
            ));
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn read_exact_until(f: &mut File, buf: &mut [u8], deadline: Instant) -> std::io::Result<()> {
    let mut pos = 0;
    while pos < buf.len() {
        wait_readable(f, deadline)?;
        match f.read(&mut buf[pos..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "Discord закрыл соединение",
                ));
            }
            Ok(n) => pos += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn read_frame(f: &mut File, deadline: Instant) -> std::io::Result<(u32, String)> {
    let mut hdr = [0u8; 8];
    read_exact_until(f, &mut hdr, deadline)?;
    let op = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
    if len > 4 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "слишком длинный кадр Discord IPC",
        ));
    }
    let mut body = vec![0u8; len];
    read_exact_until(f, &mut body, deadline)?;
    Ok((op, String::from_utf8_lossy(&body).into_owned()))
}

/// Отправить `SET_ACTIVITY` и дождаться ответа на него (Discord присылает
/// также события и PING — отвечаем PONG и пропускаем всё, кроме ответа
/// с нашим nonce).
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
    let deadline = Instant::now() + IO_TIMEOUT;
    loop {
        let (op, body) = read_frame(f, deadline)?;
        match op {
            3 => {
                // PING от Discord — отвечаем PONG с тем же телом.
                write_frame(f, 4, &body)?;
            }
            2 => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    "Discord закрыл соединение",
                ));
            }
            1 => {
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
            _ => {}
        }
    }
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
    // Обложка трека: Discord принимает URL или ключ ассета (до 313 символов)
    // и сам проксирует внешнюю картинку. Слишком длинный адрес не шлём,
    // чтобы не сломать весь статус.
    if let Some(image) = p.image.as_deref() {
        if image.chars().count() <= 313 {
            a.insert(
                "assets".into(),
                serde_json::json!({
                    "large_image": image,
                    "large_text": truncate_chars(&p.image_text, 128),
                }),
            );
        }
    }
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
