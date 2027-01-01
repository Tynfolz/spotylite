//! Папки с данными и настройками приложения.
//!
//! Раньше они назывались `MoyPleer`. При первом запуске новой версии старый
//! каталог один раз переименовывается в `spotylite`, чтобы сохранить вход,
//! настройки, историю, кэш, Soloist и модель распознавания речи. Если папку
//! сейчас нельзя переименовать (например, она занята другим процессом),
//! приложение продолжает работать со старой и повторит попытку при следующем
//! запуске.
use std::path::PathBuf;
use std::sync::OnceLock;

const APP_DIR: &str = "spotylite";
const LEGACY_DIR: &str = "MoyPleer";

static ROAMING: OnceLock<PathBuf> = OnceLock::new();
static LOCAL: OnceLock<PathBuf> = OnceLock::new();

fn base(var: &str) -> PathBuf {
    let base = std::env::var(var).unwrap_or_else(|_| ".".into());
    PathBuf::from(base)
}

fn resolve(cache: &OnceLock<PathBuf>, var: &str) -> PathBuf {
    cache
        .get_or_init(|| {
            let base = base(var);
            let new = base.join(APP_DIR);
            let old = base.join(LEGACY_DIR);
            if !new.exists() && old.exists() {
                match std::fs::rename(&old, &new) {
                    Ok(()) => {
                        eprintln!("[paths] папка {LEGACY_DIR} переименована в {APP_DIR}");
                        return new;
                    }
                    Err(e) => {
                        eprintln!(
                            "[paths] не удалось переименовать {LEGACY_DIR} в {APP_DIR}: {e}"
                        );
                        return old;
                    }
                }
            }
            new
        })
        .clone()
}

/// `%APPDATA%\spotylite` — настройки, токены, история, ключ Soloist, прокси.
pub fn roaming_dir() -> PathBuf {
    resolve(&ROAMING, "APPDATA")
}

/// `%LOCALAPPDATA%\spotylite` — кэш, Soloist, обновления, распознавание речи.
pub fn local_dir() -> PathBuf {
    resolve(&LOCAL, "LOCALAPPDATA")
}
