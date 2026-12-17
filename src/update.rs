//! Автообновление через GitHub Releases.
//!
//! При запуске (и по кнопке в настройках) приложение спрашивает последний
//! релиз на GitHub, сравнивает версию с текущей и, если вышла новая, в фоне
//! скачивает приложенный `spotylite.exe`. По кнопке «Обновить и перезапустить»
//! копия текущего exe запускается как маленький установщик (`--apply-update`):
//! он ждёт выхода старого процесса, подменяет файл и запускает новый.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Текущая версия (из Cargo.toml) — с ней сравнивается тег релиза.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_API: &str =
    "https://api.github.com/repos/Tynfolz/spotylite/releases/latest";
/// Имя файла, который скачивается в папку обновления.
const NEW_EXE: &str = "spotylite-new.exe";
/// Копия приложения, которая выполняет подмену файла уже после выхода старого.
const HELPER_EXE: &str = "spotylite-updater.exe";

#[derive(Clone, Debug)]
pub struct Release {
    /// Нормализованная версия без ведущей `v` (например, `0.1.6`).
    pub version: String,
    pub html_url: String,
    pub asset_url: Option<String>,
}

pub enum Check {
    UpToDate,
    Newer(Release),
}

pub enum Evt {
    Checked(Result<Check, String>),
    Downloaded(Result<(Release, PathBuf), (Release, String)>),
}

fn api_url() -> String {
    std::env::var("SPOTYLITE_UPDATE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_API.to_string())
}

/// Папка для скачанного обновления и временного установщика.
pub fn update_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("MoyPleer").join("update")
}

fn user_agent() -> String {
    format!("spotylite/{}", CURRENT_VERSION)
}

/// Сравнение версий по числовым частям: `0.1.10` новее `0.1.9`.
pub fn is_newer(remote: &str, current: &str) -> bool {
    fn parts(s: &str) -> Vec<u64> {
        s.trim()
            .trim_start_matches(['v', 'V'])
            .split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    }
    let r = parts(remote);
    let c = parts(current);
    let n = r.len().max(c.len());
    for i in 0..n {
        let a = r.get(i).copied().unwrap_or(0);
        let b = c.get(i).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    false
}

/// Проверить последний релиз на GitHub.
pub fn check() -> Result<Check, String> {
    let cl = crate::net::client(Duration::from_secs(20));
    let resp = cl
        .get(api_url())
        .header(reqwest::header::USER_AGENT, user_agent())
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .map_err(|e| format!("Нет связи с GitHub: {e}"))?;
    let status = resp.status();
    // Релизов ещё не публиковали — обновляться некуда.
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(Check::UpToDate);
    }
    if !status.is_success() {
        return Err(format!("GitHub ответил {}", status.as_u16()));
    }
    let v: serde_json::Value = resp
        .json()
        .map_err(|e| format!("Некорректный ответ GitHub: {e}"))?;
    let tag = v
        .get("tag_name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    if tag.is_empty() {
        return Ok(Check::UpToDate);
    }
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    if !is_newer(&version, CURRENT_VERSION) {
        return Ok(Check::UpToDate);
    }
    let html_url = v
        .get("html_url")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let assets = v
        .get("assets")
        .and_then(|a| a.as_array())
        .cloned()
        .unwrap_or_default();
    let mut best: Option<&serde_json::Value> = None;
    for a in &assets {
        let name = a.get("name").and_then(|n| n.as_str()).unwrap_or("");
        if name.eq_ignore_ascii_case("spotylite.exe") {
            best = Some(a);
            break;
        }
        if best.is_none() && name.to_lowercase().ends_with(".exe") {
            best = Some(a);
        }
    }
    let asset_url = best
        .and_then(|a| a.get("browser_download_url"))
        .and_then(|u| u.as_str())
        .filter(|u| !u.is_empty())
        .map(String::from);
    Ok(Check::Newer(Release {
        version,
        html_url,
        asset_url,
    }))
}

/// Скачать новый exe в папку обновления (потоково, без загрузки в память).
pub fn download(url: &str, dest: &Path) -> Result<(), String> {
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Не создать папку обновления: {e}"))?;
    }
    let cl = crate::net::client(Duration::from_secs(600));
    let mut resp = cl
        .get(url)
        .header(reqwest::header::USER_AGENT, user_agent())
        .send()
        .map_err(|e| format!("Не скачать обновление: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Сервер обновлений ответил {}",
            resp.status().as_u16()
        ));
    }
    let mut file =
        std::fs::File::create(dest).map_err(|e| format!("Не создать файл обновления: {e}"))?;
    std::io::copy(&mut resp, &mut file).map_err(|e| format!("Не докачать обновление: {e}"))?;
    let _ = file.flush();
    drop(file);

    let meta = std::fs::metadata(dest).map_err(|e| e.to_string())?;
    // Заведомо не exe (например, HTML-страница ошибки) — не даём затереть плеер.
    if meta.len() < 100_000 {
        let _ = std::fs::remove_file(dest);
        return Err("Скачанный файл обновления слишком маленький".into());
    }
    let mut f = std::fs::File::open(dest).map_err(|e| e.to_string())?;
    let mut mz = [0u8; 2];
    f.read_exact(&mut mz).map_err(|e| e.to_string())?;
    if &mz != b"MZ" {
        drop(f);
        let _ = std::fs::remove_file(dest);
        return Err("Скачанный файл не похож на spotylite.exe".into());
    }
    Ok(())
}

/// Куда скачивается новый exe.
pub fn downloaded_path() -> PathBuf {
    update_dir().join(NEW_EXE)
}

fn helper_log(msg: &str) {
    let dir = update_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("update.log"))
    {
        let _ = writeln!(f, "{msg}");
    }
}

/// Аргументы режима установщика: `updater.exe --apply-update <new> <target> [pid]`.
pub fn helper_args() -> Option<(PathBuf, PathBuf, Option<u32>)> {
    let mut args = std::env::args_os();
    let _ = args.next();
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--apply-update")) {
        return None;
    }
    let new_exe = PathBuf::from(args.next()?);
    let target = PathBuf::from(args.next()?);
    let old_pid = args.next().and_then(|a| a.to_string_lossy().parse::<u32>().ok());
    Some((new_exe, target, old_pid))
}

/// Подождать, пока завершится старый spotylite (не дольше `timeout`):
/// иначе новый Soloist может столкнуться с ещё не остановленным старым.
#[cfg(windows)]
fn wait_pid_exit(pid: u32, timeout: Duration) {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
    const SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            if WaitForSingleObject(h, timeout.as_millis() as u32) != WAIT_OBJECT_0 {
                helper_log(&format!("старый процесс {pid} не завершился вовремя"));
            }
            CloseHandle(h);
        }
    }
}

#[cfg(not(windows))]
fn wait_pid_exit(_pid: u32, _timeout: Duration) {}

/// Режим установщика: дождаться выхода старого spotylite, подменить exe
/// и запустить новую версию. Работает в отдельном процессе-копии.
pub fn run_helper(new_exe: &Path, target: &Path, old_pid: Option<u32>) {
    if let Some(pid) = old_pid {
        wait_pid_exit(pid, Duration::from_secs(20));
    }
    let backup = target.with_file_name("spotylite.old.exe");
    let mut last_err = String::new();
    for _ in 0..150 {
        let had_target = target.exists();
        if had_target {
            let _ = std::fs::remove_file(&backup);
            // Пока старый spotylite запущен, Windows не даст переименовать exe —
            // ждём, пока процесс завершится.
            if let Err(e) = std::fs::rename(target, &backup) {
                last_err = e.to_string();
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
        }
        let moved = match std::fs::rename(new_exe, target) {
            Ok(()) => Ok(()),
            // Разные диски — копируем.
            Err(e) if e.raw_os_error() == Some(17) => std::fs::copy(new_exe, target)
                .map(|_| ())
                .and_then(|_| std::fs::remove_file(new_exe)),
            Err(e) => Err(e),
        };
        match moved {
            Ok(()) => {
                let mut cmd = Command::new(target);
                if let Some(dir) = target.parent() {
                    cmd.current_dir(dir);
                }
                match cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
                {
                    Ok(_) => {
                        helper_log(&format!("ok: запущен {}", target.display()));
                        let _ = std::fs::remove_file(&backup);
                    }
                    Err(e) => {
                        helper_log(&format!("ошибка запуска {}: {e}", target.display()));
                        if target.exists() {
                            let _ = std::fs::remove_file(target);
                        }
                        if backup.exists() {
                            let _ = std::fs::rename(&backup, target);
                        }
                    }
                }
                let _ = std::fs::remove_file(new_exe);
                return;
            }
            Err(e) => {
                last_err = e.to_string();
                if had_target && !target.exists() && backup.exists() {
                    let _ = std::fs::rename(&backup, target);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    helper_log(&format!(
        "не удалось заменить {}: {}",
        target.display(),
        last_err
    ));
    if !target.exists() && backup.exists() {
        let _ = std::fs::rename(&backup, target);
    }
}

/// Запустить установщик-копию: он подменит exe после выхода приложения.
pub fn launch_installer(new_exe: &Path, target: &Path) -> Result<(), String> {
    let dir = target
        .parent()
        .ok_or_else(|| "Не определить папку программы".to_string())?;
    // Заранее проверяем, что сможем писать рядом с exe (например, не Program Files).
    let probe = dir.join("spotylite-write-test.tmp");
    std::fs::write(&probe, b"ok")
        .map_err(|e| format!("Нет прав на запись в папку программы: {e}"))?;
    let _ = std::fs::remove_file(&probe);

    let upd_dir = update_dir();
    std::fs::create_dir_all(&upd_dir).map_err(|e| format!("Не создать папку обновления: {e}"))?;
    let helper = upd_dir.join(HELPER_EXE);
    let _ = std::fs::remove_file(&helper);
    let current = std::env::current_exe().map_err(|e| format!("Не найти файл программы: {e}"))?;
    std::fs::copy(&current, &helper).map_err(|e| format!("Не подготовить установщик: {e}"))?;

    let mut cmd = Command::new(&helper);
    cmd.arg("--apply-update")
        .arg(new_exe)
        .arg(target)
        .arg(std::process::id().to_string())
        .current_dir(&upd_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.spawn()
        .map_err(|e| format!("Не запустить установщик: {e}"))?;
    Ok(())
}

/// Убрать за предыдущим обновлением: старый exe и временный установщик.
/// Запускается в фоне при старте, чтобы не задерживать окно.
pub fn cleanup_stale() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(4));
        if let Ok(exe) = std::env::current_exe() {
            let backup = exe.with_file_name("spotylite.old.exe");
            let old_enough = std::fs::metadata(&backup)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .map(|d| d >= Duration::from_secs(3))
                .unwrap_or(false);
            if old_enough {
                let _ = std::fs::remove_file(&backup);
            }
        }
        let dir = update_dir();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if name != HELPER_EXE && name != NEW_EXE {
                    continue;
                }
                let old_enough = e
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.elapsed().ok())
                    .map(|d| d >= Duration::from_secs(3))
                    .unwrap_or(false);
                if old_enough {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    });
}
