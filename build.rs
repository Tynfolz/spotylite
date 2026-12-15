// Встраиваем иконку в .exe, чтобы она была видна в проводнике,
// на панели задач и в ярлыках (в самом окне иконка ставится через eframe).

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=res/app.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("app_icon.o");
    let Some(windres) = find_windres() else {
        println!("cargo:warning=windres не найден — иконка в .exe не встроена");
        return;
    };

    let status = Command::new(&windres)
        .arg("-i")
        .arg("res/app.rc")
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&out)
        .status();

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg={}", out.display());
        }
        other => println!("cargo:warning=не удалось собрать res/app.rc: {other:?}"),
    }
}

/// Ищем windres: переменная окружения, PATH, затем типовые папки MinGW/MSYS2.
fn find_windres() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("WINDRES") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for name in ["windres.exe", "windres"] {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let home = PathBuf::from(home);
        candidates.push(home.join("mingw64").join("bin").join("windres.exe"));
        candidates.push(home.join("msys64").join("mingw64").join("bin").join("windres.exe"));
    }
    candidates.push(PathBuf::from(r"C:\msys64\mingw64\bin\windres.exe"));
    candidates.push(PathBuf::from(r"C:\mingw64\bin\windres.exe"));
    candidates.into_iter().find(|p| p.is_file())
}
