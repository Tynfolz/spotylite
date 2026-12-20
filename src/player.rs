//! Воспроизведение через официальный Spotify Soloist.
//!
//! librespot больше не может получать ключи дешифрования для аккаунтов,
//! созданных после 2024–2025 гг. (Spotify отдаёт `audio key error 0 1`).
//! Spotify Soloist — официальный headless-клиент, который работает с такими
//! аккаунтами. Здесь мы запускаем его и следим за процессом; управление
//! идёт через Web API (api.rs), поэтому WebSocket не нужен.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// Job Object: Soloist запускается скрытым дочерним процессом и живёт, пока
/// открыт spotylite. Когда процесс spotylite завершается (в том числе аварийно
/// или его сняли через диспетчер задач), Windows закрывает дескриптор задания
/// и сама гасит Soloist вместе с его потомками — «одним приложением».
#[cfg(windows)]
mod job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    static JOB: OnceLock<isize> = OnceLock::new();

    fn handle() -> HANDLE {
        let h = *JOB.get_or_init(|| unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return 0;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return 0;
            }
            job as isize
        });
        h as HANDLE
    }

    /// Привязать Soloist к заданию spotylite.
    pub fn bind(child: &Child) -> bool {
        let job = handle();
        if job.is_null() {
            return false;
        }
        unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) != 0 }
    }

    /// Завершить Soloist и всех его потомков при штатном выходе.
    pub fn terminate() {
        let job = handle();
        if !job.is_null() {
            unsafe {
                TerminateJobObject(job, 1);
            }
        }
    }
}

pub const DEVICE_NAME: &str = "Spotylite";
const SOLOIST_URL: &str =
    "https://soloist-builds.spotifycdn.com/soloist_release_windows_x86_64.zip";
pub const KEY_PAGE: &str = "https://developer.spotify.com/dashboard/soloist";

pub enum Evt {
    Started,
    NeedKey,
    Error(String),
}

pub enum Cmd {
    Shutdown,
}

fn local_base() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("MoyPleer")
}

fn app_base() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("MoyPleer")
}

pub fn bin_path() -> PathBuf {
    local_base().join("soloist").join("soloist.exe")
}

fn data_dir() -> PathBuf {
    local_base().join("soloist").join("data")
}

/// Прочитать состояние/очередь Soloist через его CLI (`soloist ctl`).
/// Используется только для чтения: управление воспроизведением идёт через Web API.
pub fn ctl_json(args: &[&str]) -> Result<serde_json::Value, String> {
    let exe = bin_path();
    let data = data_dir();
    let mut cmd = Command::new(&exe);
    cmd.arg("ctl").arg("-D").arg(&data).args(args);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = cmd.output().map_err(|e| format!("ctl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "ctl: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .ok_or("ctl: пустой ответ")?;
    serde_json::from_str(line.trim()).map_err(|e| format!("ctl json: {e}"))
}

/// Выполнить команду Soloist, которая не возвращает JSON (например, activate).
pub fn ctl(args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new(bin_path());
    cmd.arg("ctl").arg("-D").arg(data_dir()).args(args);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = cmd.output().map_err(|e| format!("ctl: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "ctl: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Трек из очереди воспроизведения.
pub struct QueueItem {
    pub uri: String,
    pub name: String,
    pub artists: String,
    pub album: String,
    /// Обложка для списков (средний размер).
    pub image: Option<String>,
    /// Крупная обложка — та же, что отдаёт Web API для «Сейчас играет».
    pub image_big: Option<String>,
    pub duration_ms: u32,
}

/// Ближайшие треки очереди (панель «Очередь»).
pub fn queue_upcoming(limit: usize) -> Result<Vec<QueueItem>, String> {
    let v = ctl_json(&["queue", &limit.to_string(), "--json"])?;
    let arr = v
        .get("upcoming")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::with_capacity(arr.len());
    for it in arr {
        let Some(item) = it.get("item") else { continue };
        let uri = item
            .get("uri")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if uri.is_empty() {
            continue;
        }
        // В конце очереди Spotify держит служебную заглушку «spotify:media:…»
        // с пустым названием — в списке она выглядит пустой строкой.
        let kind = item
            .get("entity_type")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if kind == "unknown" || uri.starts_with("spotify:media:") {
            continue;
        }
        let dec = item.get("decorations");
        // В очереди Soloist кладёт parent/creators/playback внутрь decorations,
        // а в состоянии воспроизведения — на уровень выше. Поддерживаем оба вида.
        let attr = |key: &str| {
            dec.and_then(|d| d.get(key))
                .or_else(|| item.get(key))
        };
        let name = dec
            .and_then(|d| d.get("identity"))
            .and_then(|i| i.get("name"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let artists = attr("creators")
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        c.get("entity")
                            .and_then(|e| e.get("decorations"))
                            .and_then(|d| d.get("identity"))
                            .and_then(|i| i.get("name"))
                            .and_then(|x| x.as_str())
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let album = attr("parent")
            .and_then(|p| p.get("entity"))
            .and_then(|e| e.get("decorations"))
            .and_then(|d| d.get("identity"))
            .and_then(|i| i.get("name"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let covers = dec
            .and_then(|d| d.get("visual_identity"))
            .and_then(|v| v.get("cover"))
            .and_then(|c| c.as_array());
        let cover = |size: &str| -> Option<String> {
            covers?
                .iter()
                .find(|c| c.get("size").and_then(|s| s.as_str()) == Some(size))
                .and_then(|c| c.get("url"))
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
        };
        let image = cover("default").or_else(|| {
            covers
                .and_then(|a| a.first())
                .and_then(|c| c.get("url"))
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
        });
        let image_big = cover("xlarge")
            .or_else(|| cover("large"))
            .or_else(|| image.clone());
        let duration_ms = attr("playback")
            .and_then(|p| p.get("duration_ms"))
            .and_then(|x| x.as_u64())
            .unwrap_or(0) as u32;
        // Служебные вставки DJ («Up next», «Welcome») приходят с нулевой
        // длительностью и без обложки — в очереди они только мешают.
        if duration_ms == 0 {
            continue;
        }
        out.push(QueueItem {
            uri,
            name,
            artists,
            album,
            image,
            image_big,
            duration_ms,
        });
    }
    Ok(out)
}

/// Текущий трек и его настоящая длительность воспроизведения по данным
/// Soloist (`item.decorations.playback.duration_ms` в `now --json`, с
/// запасным путём `item.playback.duration_ms`). Она может быть меньше
/// `duration_ms` из Web API (на несколько секунд) — тогда трек кончается
/// раньше, чем показывает плеер Web API, и рассчитывать конец трека для
/// предзагрузки нужно именно по ней.
pub fn now_playback() -> Option<(String, u32)> {
    let v = ctl_json(&["now", "--json"]).ok()?;
    let item = v.get("item")?;
    let uri = item.get("uri")?.as_str()?.to_string();
    let dur = item
        .get("decorations")
        .and_then(|d| d.get("playback"))
        .or_else(|| item.get("playback"))
        .and_then(|p| p.get("duration_ms"))
        .and_then(|x| x.as_u64())? as u32;
    if uri.is_empty() || dur == 0 {
        return None;
    }
    Some((uri, dur))
}

fn cache_dir() -> PathBuf {
    local_base().join("soloist").join("cache")
}

fn log_path() -> PathBuf {
    local_base().join("soloist").join("soloist.log")
}

fn key_path() -> PathBuf {
    app_base().join("soloist.key")
}

pub fn load_key() -> Option<String> {
    let s = std::fs::read_to_string(key_path()).ok()?;
    let s = s.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

pub fn save_key(key: &str) -> Result<(), String> {
    let p = key_path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Не создать папку настроек: {e}"))?;
    }
    std::fs::write(&p, key.trim()).map_err(|e| format!("Не сохранить ключ: {e}"))
}

/// Скачивает Soloist с официального адреса, если его ещё нет.
fn ensure_binary() -> Result<PathBuf, String> {
    let exe = bin_path();
    if exe.exists() {
        return Ok(exe);
    }
    let dir = exe.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Не создать папку: {e}"))?;
    let zip = dir.join("soloist.zip");

    eprintln!("[soloist] скачиваю официальный клиент…");
    let cl = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = cl
        .get(SOLOIST_URL)
        .send()
        .map_err(|e| format!("Не скачать Spotify Soloist: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Не скачать Spotify Soloist: сервер ответил {}",
            resp.status()
        ));
    }
    let bytes = resp.bytes().map_err(|e| e.to_string())?;
    std::fs::write(&zip, &bytes).map_err(|e| format!("Не сохранить архив: {e}"))?;

    // В Windows 10/11 есть tar, он умеет распаковывать zip.
    let status = Command::new("tar")
        .arg("-xf")
        .arg(&zip)
        .arg("-C")
        .arg(&dir)
        .status()
        .map_err(|e| format!("Не распаковать архив: {e}"))?;
    if !status.success() {
        return Err("Не удалось распаковать архив Spotify Soloist".into());
    }
    let _ = std::fs::remove_file(&zip);
    if !exe.exists() {
        return Err("В архиве Spotify Soloist не найден soloist.exe".into());
    }
    Ok(exe)
}

fn tail_log() -> String {
    let text = std::fs::read_to_string(log_path()).unwrap_or_default();
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let tail = lines
        .iter()
        .rev()
        .take(3)
        .rev()
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    tail.chars().take(500).collect()
}

pub fn start(ev: Sender<Evt>, ctx: egui::Context) -> Sender<Cmd> {
    let (tx, rx) = channel::<Cmd>();
    std::thread::spawn(move || run(ev, rx, ctx));
    tx
}

fn run(ev: Sender<Evt>, rx: std::sync::mpsc::Receiver<Cmd>, ctx: egui::Context) {
    let Some(_key) = load_key() else {
        let _ = ev.send(Evt::NeedKey);
        ctx.request_repaint();
        return;
    };
    let exe = match ensure_binary() {
        Ok(e) => e,
        Err(e) => {
            let _ = ev.send(Evt::Error(e));
            ctx.request_repaint();
            return;
        }
    };
    let mut child = match spawn_soloist(&exe) {
        Ok(c) => c,
        Err(e) => {
            let _ = ev.send(Evt::Error(e));
            ctx.request_repaint();
            return;
        }
    };
    eprintln!("[soloist] запущен, pid {}", child.id());
    let _ = ev.send(Evt::Started);
    ctx.request_repaint();

    let mut restarted = false;
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Cmd::Shutdown) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code();
                // Сборка Soloist живёт 90 дней: скачиваем свежую и пробуем ещё раз.
                if code == Some(10) && !restarted {
                    restarted = true;
                    eprintln!("[soloist] сборка истекла, скачиваю новую");
                    let _ = std::fs::remove_file(&exe);
                    match ensure_binary().and_then(|e| spawn_soloist(&e)) {
                        Ok(c) => {
                            child = c;
                            let _ = ev.send(Evt::Started);
                            ctx.request_repaint();
                            continue;
                        }
                        Err(e) => {
                            let _ = ev.send(Evt::Error(format!(
                                "Сборка Spotify Soloist истекла, а скачать новую не вышло: {e}"
                            )));
                            ctx.request_repaint();
                            return;
                        }
                    }
                }
                let msg = if code == Some(10) {
                    "Сборка Spotify Soloist истекла (90 дней). Перезапусти плеер — он скачает свежую."
                        .to_string()
                } else {
                    let tail = tail_log();
                    if tail.is_empty() {
                        format!("Spotify Soloist остановился (код {code:?})")
                    } else {
                        format!("Spotify Soloist остановился (код {code:?}): {tail}")
                    }
                };
                let _ = ev.send(Evt::Error(msg));
                ctx.request_repaint();
                return;
            }
            Ok(None) => {}
            Err(e) => {
                let _ = ev.send(Evt::Error(format!("Сбой процесса Soloist: {e}")));
                ctx.request_repaint();
                return;
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    // Job Object добивает и Soloist, и всех его потомков, без PowerShell.
    #[cfg(windows)]
    job::terminate();
    eprintln!("[soloist] остановлен");
}

/// Гасит осиротевшие процессы Soloist, которые держат нашу папку данных.
/// Они остаются, если плеер закрыли принудительно или он упал.
#[cfg(windows)]
fn kill_stale(exe: &Path) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let path = exe.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$p='{path}'; Get-Process soloist -ErrorAction SilentlyContinue | \
         Where-Object {{ try {{ $_.Path -eq $p }} catch {{ $false }} }} | \
         Stop-Process -Force -ErrorAction SilentlyContinue"
    );
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn spawn_soloist(exe: &Path) -> Result<Child, String> {
    #[cfg(windows)]
    {
        // Без этого после падения/принудительного закрытия плеера остаётся
        // живой Soloist, и новый запуск падает с «another session is running».
        kill_stale(exe);
        std::thread::sleep(Duration::from_millis(300));
    }
    let data = data_dir();
    let cache = cache_dir();
    std::fs::create_dir_all(&data).map_err(|e| format!("Не создать папку данных: {e}"))?;
    std::fs::create_dir_all(&cache).map_err(|e| format!("Не создать кэш: {e}"))?;
    if let Some(dir) = log_path().parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let log = std::fs::File::create(log_path()).map_err(|e| format!("Лог: {e}"))?;
    let log_err = log.try_clone().map_err(|e| format!("Лог: {e}"))?;

    let key = load_key().ok_or("Нет ключа Spotify Soloist")?;

    // Ключ передаём через stdin-команду, чтобы не светить его в списке процессов.
    let mut setup = Command::new(exe)
        .arg("setup-api-key")
        .arg("--data-dir")
        .arg(&data)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| format!("Не запустить Spotify Soloist: {e}"))?;
    if let Some(mut stdin) = setup.stdin.take() {
        let _ = stdin.write_all(key.as_bytes());
        let _ = stdin.write_all(b"\n");
    }
    let _ = setup.wait();

    let child = Command::new(exe)
        .arg("-n")
        .arg(DEVICE_NAME)
        .arg("-D")
        .arg(&data)
        .arg("-C")
        .arg(&cache)
        .arg("-i")
        .arg("70")
        .arg("-w")
        .arg("127.0.0.1:0")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| format!("Не запустить Spotify Soloist: {e}"))?;
    #[cfg(windows)]
    {
        if !job::bind(&child) {
            eprintln!("[soloist] не удалось привязать процесс к заданию spotylite");
        }
    }
    Ok(child)
}
