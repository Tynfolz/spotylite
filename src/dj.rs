//! DJ-чат: разбор русских музыкальных запросов и голосовой ввод.
//!
//! Голосовой ввод работает без внешних сервисов: микрофон пишется через WASAPI
//! (как и спектр в `visualizer.rs`), затем распознаётся локальным whisper.cpp.
//! Бинарник whisper и модель скачиваются один раз в
//! `%LOCALAPPDATA%\MoyPleer\speech`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SAMPLE_RATE: usize = 16_000;
const MAX_RECORD_MS: u32 = 25_000;
const SILENCE_STOP_MS: u32 = 1_300;
const NO_SPEECH_STOP_MS: u32 = 9_000;
/// Порог громкости микрофона, выше которого считаем, что человек говорит.
const VOICE_PEAK: f32 = 0.02;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const BIN_URL: &str =
    "https://github.com/ggerganov/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip";
const BIN_BYTES: u64 = 9_168_428;
const MODEL_FILE: &str = "ggml-base-q5_1.bin";
const MODEL_BYTES: u64 = 59_707_625;
const MODEL_URLS: [&str; 2] = [
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin",
    "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin",
];
const WHISPER_PROMPT: &str = "Команды для музыкального плеера: включи Кино, поставь песню, следующий трек, пауза, продолжи, громче, тише, мне нравится, включи похожее.";

/// Текущий уровень микрофона (f32 в битах) — для индикатора записи в чате.
pub static VOICE_LEVEL: AtomicU32 = AtomicU32::new(0);

// ======================= голосовой ввод =======================

pub enum VoiceEvt {
    /// Подпись состояния («Скачиваю модель… 42%»).
    Status(String),
    /// Микрофон пишет звук.
    Recording,
    /// Запись закончена, whisper распознаёт речь.
    Transcribing,
    /// Распознанный текст.
    Text(String),
    /// Не получилось записать или распознать.
    Error(String),
    /// Фоновый поток завершился — можно снова начинать запись.
    Done,
}

/// Запустить запись с микрофона и распознавание в фоновом потоке.
/// `stop`: запись закончится, как только флаг станет `true` (или после тишины).
pub fn start_voice(tx: Sender<VoiceEvt>, stop: Arc<AtomicBool>) {
    let _ = std::thread::Builder::new()
        .name("dj-voice".into())
        .spawn(move || {
            match transcribe_voice(&tx, &stop) {
                Ok(text) => {
                    let _ = tx.send(VoiceEvt::Text(text));
                }
                Err(e) => {
                    VOICE_LEVEL.store(0f32.to_bits(), Ordering::Relaxed);
                    let _ = tx.send(VoiceEvt::Error(e));
                }
            }
            let _ = tx.send(VoiceEvt::Done);
        });
}

fn speech_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("MoyPleer").join("speech")
}

fn whisper_exe() -> PathBuf {
    speech_dir().join("Release").join("whisper-cli.exe")
}

fn model_path() -> PathBuf {
    speech_dir().join(MODEL_FILE)
}

fn transcribe_voice(tx: &Sender<VoiceEvt>, stop: &Arc<AtomicBool>) -> Result<String, String> {
    if !whisper_exe().exists() || !model_path().exists() {
        let _ = tx.send(VoiceEvt::Status("Готовлю распознавание речи…".into()));
        ensure_assets(tx)?;
    }
    let samples = record(tx, stop)?;
    let wav = speech_dir().join("voice_in.wav");
    write_wav(&wav, &samples)?;
    let _ = tx.send(VoiceEvt::Transcribing);
    let text = run_whisper(&wav)?;
    let _ = std::fs::remove_file(&wav);
    if text.is_empty() {
        Err("Не расслышал. Попробуй сказать ещё раз.".into())
    } else {
        Ok(text)
    }
}

// ----------------------- запись с микрофона -----------------------

fn record(tx: &Sender<VoiceEvt>, stop: &Arc<AtomicBool>) -> Result<Vec<i16>, String> {
    let _ = wasapi::initialize_mta();
    let mut client = wasapi::AudioClient::new_default_device_client(wasapi::Direction::Capture)
        .map_err(|e| format!("Микрофон недоступен: {e}"))?;
    let format = wasapi::WaveFormat::new(
        16,
        16,
        wasapi::SampleType::Int,
        SAMPLE_RATE,
        1,
        None,
    );
    let mode = wasapi::StreamMode::PollingShared {
        autoconvert: true,
        buffer_duration_hns: 100_000,
    };
    client
        .initialize_client(&format, wasapi::Direction::Capture, mode, None)
        .map_err(|e| format!("Микрофон не открылся: {e}"))?;
    client
        .start_stream()
        .map_err(|e| format!("Микрофон не запустился: {e}"))?;
    let cap = client
        .get_audiocaptureclient()
        .map_err(|e| format!("Микрофон не запустился: {e}"))?;

    let _ = tx.send(VoiceEvt::Recording);
    let started = Instant::now();
    let mut last_voice = Instant::now();
    let mut voiced = false;
    let mut smooth = 0f32;
    let mut samples: Vec<i16> = Vec::with_capacity(SAMPLE_RATE * 8);
    let mut bytes = vec![0u8; SAMPLE_RATE / 5 * 2];

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if started.elapsed().as_millis() as u32 >= MAX_RECORD_MS {
            break;
        }
        let mut got = false;
        loop {
            let frames = match cap.get_next_packet_size() {
                Ok(Some(0)) | Ok(None) => break,
                Ok(Some(n)) => n as usize,
                Err(e) => return Err(format!("Сбой записи: {e}")),
            };
            let need = frames * 2;
            if need == 0 || need > 2 * 1024 * 1024 {
                break;
            }
            if bytes.len() < need {
                bytes.resize(need, 0);
            }
            let (read, _info) = cap
                .read_from_device(&mut bytes)
                .map_err(|e| format!("Сбой записи: {e}"))?;
            if read == 0 {
                break;
            }
            got = true;
            let mut peak = 0f32;
            for f in 0..read as usize {
                let s = i16::from_le_bytes([bytes[f * 2], bytes[f * 2 + 1]]);
                let a = (s as f32 / 32768.0).abs();
                if a > peak {
                    peak = a;
                }
                samples.push(s);
            }
            smooth = smooth * 0.55 + peak * 0.45;
            VOICE_LEVEL.store(smooth.to_bits(), Ordering::Relaxed);
            if peak >= VOICE_PEAK {
                voiced = true;
                last_voice = Instant::now();
            }
        }
        if !got {
            std::thread::sleep(Duration::from_millis(8));
        }
        // Автостоп: после речи 1.3 с тишины; если речи так и не было — через 9 с.
        if voiced && last_voice.elapsed() >= Duration::from_millis(SILENCE_STOP_MS as u64) {
            break;
        }
        if !voiced && started.elapsed() >= Duration::from_millis(NO_SPEECH_STOP_MS as u64) {
            break;
        }
    }
    let _ = client.stop_stream();
    VOICE_LEVEL.store(0f32.to_bits(), Ordering::Relaxed);
    if !voiced {
        return Err("Ничего не расслышал — микрофон молчит. Проверь, что он не выключен кнопкой на наушниках и выбран в системе.".into());
    }
    // whisper лучше работает с фрагментом хотя бы в секунду.
    while samples.len() < SAMPLE_RATE {
        samples.push(0);
    }
    Ok(samples)
}

/// Сохранить 16 кГц моно 16 бит в WAV.
fn write_wav(path: &Path, samples: &[i16]) -> Result<(), String> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE as u32).to_le_bytes());
    out.extend_from_slice(&((SAMPLE_RATE * 2) as u32).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, out).map_err(|e| format!("Не записать звук: {e}"))
}

fn run_whisper(wav: &Path) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let exe = whisper_exe();
    let model = model_path();
    let out = Command::new(&exe)
        .current_dir(exe.parent().unwrap_or_else(|| Path::new(".")))
        .arg("-m")
        .arg(&model)
        .arg("-f")
        .arg(wav)
        .arg("-l")
        .arg("auto")
        .arg("-nt")
        .arg("-np")
        .arg("-t")
        .arg("4")
        .arg("--prompt")
        .arg(WHISPER_PROMPT)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Не запустить распознавание речи: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail = err
            .lines()
            .rev()
            .filter(|l| !l.trim().is_empty())
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        return Err(format!("Распознавание не сработало: {tail}"));
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let mut text = String::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || (line.starts_with('[') && line.ends_with(']')) {
            continue;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(line);
    }
    Ok(text.trim().to_string())
}

// ----------------------- скачивание whisper -----------------------

fn ensure_assets(tx: &Sender<VoiceEvt>) -> Result<(), String> {
    let dir = speech_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Не создать папку для речи: {e}"))?;
    if !whisper_exe().exists() {
        let _ = tx.send(VoiceEvt::Status("Скачиваю распознавание речи…".into()));
        let _ = std::fs::remove_file(whisper_exe());
        let zip = dir.join("whisper-bin-x64.zip");
        download(BIN_URL, &zip, BIN_BYTES, tx, "Скачиваю распознавание речи")
            .map_err(|e| format!("Не скачать whisper.cpp: {e}"))?;
        let _ = tx.send(VoiceEvt::Status("Распаковываю…".into()));
        let res = extract_zip(&zip, &dir);
        let _ = std::fs::remove_file(&zip);
        res?;
        if !whisper_exe().exists() {
            return Err("В архиве whisper.cpp не нашёлся whisper-cli.exe".into());
        }
    }
    if !model_path().exists() {
        download_model(tx, &dir)?;
    }
    Ok(())
}

fn download_model(tx: &Sender<VoiceEvt>, dir: &Path) -> Result<(), String> {
    let dest = dir.join(MODEL_FILE);
    let mut errs = Vec::new();
    for url in MODEL_URLS {
        match download(url, &dest, MODEL_BYTES, tx, "Скачиваю модель распознавания") {
            Ok(()) => {
                if dest.metadata().map(|m| m.len() == MODEL_BYTES).unwrap_or(false) {
                    return Ok(());
                }
                let _ = std::fs::remove_file(&dest);
                errs.push(format!("{url}: неверный размер файла"));
            }
            Err(e) => {
                let _ = std::fs::remove_file(dest.with_extension("part"));
                errs.push(format!("{url}: {e}"));
            }
        }
    }
    Err(format!("Не скачать модель речи ({})", errs.join("; ")))
}

/// Скачать файл с отчётом о прогрессе в `VoiceEvt::Status`.
fn download(
    url: &str,
    dest: &Path,
    total: u64,
    tx: &Sender<VoiceEvt>,
    what: &str,
) -> Result<(), String> {
    let cl = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(900))
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = cl.get(url).send().map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("сервер ответил {}", resp.status()));
    }
    let tmp = dest.with_extension("part");
    let mut file = std::fs::File::create(&tmp).map_err(|e| format!("не создать файл: {e}"))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    loop {
        let n = resp.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("не записать файл: {e}"))?;
        done += n as u64;
        if last_emit.elapsed() >= Duration::from_millis(150) {
            last_emit = Instant::now();
            let pct = if total > 0 {
                (done.min(total) * 100 / total) as u32
            } else {
                0
            };
            let _ = tx.send(VoiceEvt::Status(format!("{what}… {pct}%")));
        }
    }
    drop(file);
    if total > 0 && done != total {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("файл скачался не полностью ({done} из {total} байт)"));
    }
    std::fs::rename(&tmp, dest).map_err(|e| format!("не сохранить файл: {e}"))?;
    Ok(())
}

/// Распаковать zip штатными средствами Windows: bsdtar, запасной путь — PowerShell.
fn extract_zip(zip: &Path, dir: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let tar = Command::new("tar")
        .arg("-xf")
        .arg(zip)
        .arg("-C")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    if let Ok(s) = tar {
        if s.success() {
            return Ok(());
        }
    }
    let ps = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Expand-Archive -LiteralPath $env:DJ_ZIP -DestinationPath $env:DJ_DIR -Force",
        ])
        .env("DJ_ZIP", zip)
        .env("DJ_DIR", dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    match ps {
        Ok(s) if s.success() => Ok(()),
        _ => Err("Не распаковать архив whisper.cpp".into()),
    }
}

// ======================= разбор запросов =======================

/// Что пользователь попросил сделать в чате с DJ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    /// Найти и включить: «включи Кино», «поставь что-нибудь весёлое».
    Play(String),
    /// Найти и добавить в очередь: «добавь в очередь …».
    Queue(String),
    Like,
    Unlike,
    Pause,
    Resume,
    Next,
    Prev,
    SetVolume(u8),
    VolumeUp,
    VolumeDown,
    ShuffleOn,
    ShuffleOff,
    SmartShuffle,
    Similar,
    Dj,
    WhatPlaying,
    Help,
    Greeting,
    Thanks,
}

/// Привести фразу к нижнему регистру без пунктуации: «Включи, Кино!» → «включи кино».
pub fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = true;
    for ch in text.chars() {
        let ch = if ch == 'ё' || ch == 'Ё' { 'е' } else { ch };
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    out.trim().to_string()
}

fn strip_prefix_word<'a>(s: &'a str, w: &str) -> Option<&'a str> {
    if s == w {
        Some("")
    } else if s.starts_with(w) && s.as_bytes().get(w.len()) == Some(&b' ') {
        Some(s[w.len()..].trim())
    } else {
        None
    }
}

fn strip_suffix_word<'a>(s: &'a str, w: &str) -> Option<&'a str> {
    if s == w {
        return Some("");
    }
    if s.ends_with(w) {
        let i = s.len() - w.len();
        if i > 0 && s.as_bytes()[i - 1] == b' ' {
            return Some(s[..i].trim());
        }
    }
    None
}

fn first_number(s: &str) -> Option<u32> {
    s.split(' ').find_map(|w| w.parse::<u32>().ok())
}

fn any_word_starts(s: &str, prefix: &str) -> bool {
    s.split(' ').any(|w| w.starts_with(prefix))
}

/// Жанр или настроение → поисковый запрос для Spotify.
fn mood_query(s: &str) -> Option<&'static str> {
    Some(match s {
        "грустное" | "грустную" | "грустный" | "грустная" | "грустные" | "грусть" | "печальное"
        | "печальную" | "тоску" | "для грусти" | "меланхолию" | "меланхоличное" => {
            "грустная музыка"
        }
        "веселое" | "веселую" | "веселый" | "веселая" | "веселые" | "веселье" | "радостное"
        | "радостную" | "позитив" | "бодрое" | "бодрую" | "бодрое настроение" => "веселая музыка",
        "для тренировки" | "на тренировку" | "спортивное" | "спортивную" | "для спорта"
        | "на спорт" | "беговое" | "для бега" | "для пробежки" => "музыка для тренировки",
        "для работы" | "на работу" | "для учебы" | "для сосредоточения" | "для фокуса" => {
            "музыка для работы"
        }
        "для сна" | "на сон" | "спокойное" | "спокойную" | "успокаивающее" | "для отдыха"
        | "расслабляющее" | "расслабляющую" | "для медитации" | "медитацию" | "релакс" => {
            "спокойная музыка"
        }
        "для вечеринки" | "на вечеринку" | "клубное" | "клубную" | "танцевальное"
        | "танцевальную" | "потанцевать" | "для танцев" => "танцевальная музыка",
        "новогоднее" | "новогоднюю" | "новогодние" | "праздничное" => "новогодние песни",
        "летнее" | "летнюю" | "для лета" | "летние" => "летняя музыка",
        "рок" | "русский рок" => "русский рок",
        "попсу" | "поп" | "поп музыка" => "поп музыка",
        "джаз" | "джазовое" | "джазовую" => "джаз",
        "рэп" | "реп" | "хип хоп" | "хип-хоп" => "рэп",
        "классику" | "классика" | "классическую музыку" | "классическое" => "классическая музыка",
        "шансон" => "шансон",
        "электронную музыку" | "электронику" | "электронная музыка" | "техно" | "хаус" => {
            "электронная музыка"
        }
        "фонк" | "фанк" => "фонк",
        "кантри" => "кантри",
        "инди" => "инди музыка",
        "регги" => "регги",
        "блюз" => "блюз",
        "метал" | "металл" | "тяжелое" | "тяжелую" => "метал",
        "русское" | "русскую" | "русские песни" | "наше" | "нашенское" => "русская музыка",
        "зарубежное" | "зарубежную" | "зарубежные" | "иностранное" | "иностранную" => {
            "зарубежная музыка"
        }
        "хиты" | "хиты года" | "популярное" | "популярные" => "хиты",
        "ретро" | "старое" | "старые песни" | "восьмидесятые" | "девяностые" | "из 90 х" => {
            "ретро хиты"
        }
        _ => return None,
    })
}

/// Разобрать русскую фразу в намерение. Неизвестное считаем поисковым запросом.
pub fn parse(text: &str) -> Intent {
    let norm = normalize(text);
    if norm.is_empty() {
        return Intent::Help;
    }
    let mut s: &str = norm.as_str();
    let mut dj_addr = false;
    loop {
        let mut changed = false;
        for p in [
            "привет",
            "приветик",
            "здравствуй",
            "здравствуйте",
            "хай",
            "салют",
            "доброе утро",
            "добрый день",
            "добрый вечер",
            "слушай",
            "слышь",
            "эй",
            "пожалуйста",
            "будь добр",
            "будь добра",
        ] {
            if let Some(r) = strip_prefix_word(s, p) {
                s = r;
                changed = true;
            }
        }
        for p in ["диджей", "джей", "dj"] {
            if let Some(r) = strip_prefix_word(s, p) {
                s = r;
                dj_addr = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    while let Some(r) = strip_suffix_word(s, "пожалуйста") {
        s = r;
    }
    if s.is_empty() {
        return if dj_addr {
            Intent::Dj
        } else {
            Intent::Greeting
        };
    }

    let padded = format!(" {s} ");
    let has = |p: &str| -> bool {
        if p.contains(' ') {
            padded.contains(&format!(" {p} "))
        } else {
            s.split(' ').any(|w| w == p)
        }
    };

    // Благодарность.
    if has("спасибо") || has("благодарю") || has("спс") || has("пасиб") || has("сенкс")
        || has("thanks")
    {
        if s.split(' ').count() <= 4 {
            return Intent::Thanks;
        }
    }

    // Помощь.
    if matches!(
        s,
        "помощь" | "помоги" | "хелп" | "help" | "команды" | "что ты умеешь" | "что умеешь"
            | "как тобой пользоваться" | "как пользоваться" | "что ты можешь" | "что можешь"
            | "как это работает" | "что мне делать"
    ) || s.starts_with("что ты умеешь")
        || s.starts_with("что умеешь")
        || s.starts_with("что ты можешь")
        || s.starts_with("что можешь")
    {
        return Intent::Help;
    }

    // «Что сейчас играет?»
    if s == "что сейчас"
        || s.starts_with("что играет")
        || s.starts_with("что сейчас играет")
        || s.starts_with("что за трек")
        || s.starts_with("что за песня")
        || s.starts_with("что за музыка")
        || s.starts_with("какой трек")
        || s.starts_with("какая песня")
        || s.starts_with("кто поет")
        || s.starts_with("кто сейчас поет")
        || s.starts_with("назови трек")
        || s.starts_with("название трека")
        || s.starts_with("как называется песня")
        || s.starts_with("как называется трек")
    {
        return Intent::WhatPlaying;
    }

    // Громкость: точное значение, максимум, mute, громче/тише.
    if has("громкость") || padded.contains(" звук на ") {
        if let Some(n) = first_number(s) {
            return Intent::SetVolume(n.min(100) as u8);
        }
    }
    if (has("громкость") || has("звук")) && (has("максимум") || has("максимальную")) {
        return Intent::SetVolume(100);
    }
    if padded.contains(" выключи звук ")
        || padded.contains(" без звука ")
        || padded.contains(" выключи громкость ")
        || s == "мут"
        || has("mute")
        || s == "тишина"
    {
        return Intent::SetVolume(0);
    }
    let louder = has("громче")
        || has("погромче")
        || has("louder")
        || padded.contains(" volume up ")
        || ((has("прибавь") || has("добавь") || has("увеличь") || has("подними")
            || has("сделай"))
            && (has("громкость") || has("звук")));
    if louder {
        return Intent::VolumeUp;
    }
    let quieter = has("тише")
        || has("потише")
        || has("quieter")
        || padded.contains(" volume down ")
        || ((has("убавь") || has("уменьши") || has("сбавь") || has("опусти"))
            && (has("громкость") || has("звук")));
    if quieter {
        return Intent::VolumeDown;
    }

    // Пауза и продолжение.
    if has("пауза") || has("паузу") || has("приостанови")
        || matches!(
            s,
            "стоп"
                | "останови"
                | "остановись"
                | "останови музыку"
                | "останови трек"
                | "выключи"
                | "выключи музыку"
                | "выключи плеер"
                | "выключи песню"
                | "хватит"
                | "перестань"
                | "стоп музыка"
                | "pause"
                | "stop"
                | "замри"
        )
    {
        return Intent::Pause;
    }
    if matches!(
        s,
        "продолжи" | "продолжай" | "продолжить" | "возобнови" | "возобнови музыку"
            | "продолжи музыку" | "продолжи трек" | "продолжаем" | "сними с паузы"
            | "убери паузу" | "убери с паузы" | "верни музыку" | "играй дальше"
            | "дальше играй" | "плей" | "play" | "поехали" | "погнали"
    ) || s.starts_with("продолжи")
        || s.starts_with("продолжай")
        || s.starts_with("возобнови")
        || s.starts_with("сними с паузы")
        || s.starts_with("убери с паузы")
    {
        return Intent::Resume;
    }

    // Следующий / предыдущий.
    if s == "дальше"
        || s == "переключи"
        || padded.contains(" переключи трек ")
        || padded.contains(" переключи песню ")
        || has("следующий")
        || has("следующую")
        || has("следующая")
        || has("след")
        || has("некст")
        || has("next")
        || s.starts_with("пропусти")
    {
        return Intent::Next;
    }
    if s == "назад"
        || has("предыдущий")
        || has("предыдущую")
        || has("предыдущая")
        || has("пред")
        || has("prev")
        || has("back")
        || s.starts_with("верни")
        || padded.contains(" перемотай назад ")
    {
        return Intent::Prev;
    }

    // Перемешивание.
    if has("шафл")
        || has("шаффл")
        || has("shuffle")
        || has("перемешай")
        || has("перемешать")
        || has("перемешивание")
        || has("перемешивай")
        || has("вразброс")
        || has("случайном")
        || has("рандом")
        || has("рандомно")
    {
        if has("выключи") || has("отключи") || has("убери") || has("без") || has("выкл")
            || has("стоп")
        {
            return Intent::ShuffleOff;
        }
        if any_word_starts(s, "умн") || any_word_starts(s, "похож") {
            return Intent::SmartShuffle;
        }
        return Intent::ShuffleOn;
    }

    // Включить Spotify DJ.
    if matches!(
        s,
        "диджей" | "джей" | "dj" | "spotify dj" | "спотифай дж" | "режим дж" | "режим диджея"
    ) || ((has("включи")
        || has("поставь")
        || has("вруби")
        || has("запусти")
        || has("позови")
        || has("давай")
        || has("хочу"))
        && (has("диджей")
            || has("диджея")
            || has("диджею")
            || has("дж")
            || has("dj")
            || padded.contains(" spotify dj ")))
    {
        return Intent::Dj;
    }

    // Лайк / дизлайк.
    if padded.contains(" не нравится ")
        || has("дизлайк")
        || padded.contains(" убери лайк ")
        || padded.contains(" убери из любимых ")
        || padded.contains(" убери из избранного ")
        || padded.contains(" удали из любимых ")
        || padded.contains(" удали из избранного ")
        || has("разлюби")
    {
        return Intent::Unlike;
    }
    if padded.contains(" мне нравится ")
        || padded.contains(" мне очень нравится ")
        || padded.contains(" поставь лайк ")
        || has("лайкни")
        || s == "лайк"
        || s == "нравится"
        || s.starts_with("добавь в любимые")
        || s.starts_with("добавь в избранное")
        || s.starts_with("сохрани в любимые")
        || s.starts_with("сохрани трек")
        || s.starts_with("сохрани песню")
        || padded.contains(" в любимые ")
        || padded.contains(" в избранное ")
    {
        return Intent::Like;
    }

    // Похожие треки (как умное перемешивание, но разовый запрос).
    if s.starts_with("похож")
        || any_word_starts(s, "похож")
        || padded.contains(" такое же ")
        || padded.contains(" такого же ")
        || padded.contains(" то же самое ")
        || padded.contains(" в том же духе ")
        || padded.contains(" в этом духе ")
    {
        return Intent::Similar;
    }

    // Поисковый запрос: снимаем ведущие глаголы и вежливые слова.
    const VERBS: &[&str] = &[
        "хочу послушать",
        "хочу услышать",
        "давай послушаем",
        "давай включим",
        "включи пожалуйста",
        "поставь пожалуйста",
        "найди пожалуйста",
        "включи мне",
        "поставь мне",
        "найди мне",
        "включить",
        "включай",
        "включи",
        "врубай",
        "вруби",
        "поставь",
        "ставь",
        "сыграй",
        "играй",
        "запусти",
        "заведи",
        "найди",
        "поищи",
        "поискать",
        "послушаем",
        "послушать",
        "поиграй",
        "давай",
        "хочу",
        "можно",
        "мне",
    ];
    let mut rest = s;
    for _ in 0..12 {
        let mut changed = false;
        for v in VERBS {
            if let Some(r) = strip_prefix_word(rest, v) {
                rest = r;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    if rest.is_empty() {
        return Intent::Resume;
    }
    const FILLERS: &[&str] = &[
        "пожалуйста",
        "немного",
        "что нибудь",
        "что то",
        "какую нибудь",
        "какой нибудь",
        "какую то",
        "какой то",
        "музыку",
        "музыка",
        "песню",
        "песня",
        "песни",
        "трек",
        "треки",
        "группу",
        "группы",
        "исполнителя",
        "артиста",
        "альбом",
        "плейлист",
    ];
    for _ in 0..6 {
        let mut changed = false;
        for f in FILLERS {
            if let Some(r) = strip_prefix_word(rest, f) {
                rest = r;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    if rest.is_empty() {
        return Intent::Resume;
    }
    if let Some(q) = mood_query(rest) {
        return Intent::Play(q.to_string());
    }
    Intent::Play(rest.to_string())
}

/// «Добавь в очередь …» — отдельная просьба, которую ловим до общего разбора.
pub fn parse_queue(text: &str) -> Option<Intent> {
    let norm = normalize(text);
    let mut s: &str = norm.as_str();
    for p in [
        "добавь в очередь",
        "поставь в очередь",
        "закинь в очередь",
        "в очередь",
        "добавь",
        "поставь следующим",
        "сыграй следующим",
        "поставь следующей",
        "поставь следующую",
    ] {
        if let Some(r) = strip_prefix_word(s, p) {
            s = r;
            break;
        }
    }
    if s == norm {
        return None;
    }
    for p in ["пожалуйста", "мне", "трек", "песню", "музыку"] {
        while let Some(r) = strip_prefix_word(s, p) {
            s = r;
        }
    }
    while let Some(r) = strip_suffix_word(s, "пожалуйста") {
        s = r;
    }
    if s.is_empty() {
        None
    } else {
        Some(Intent::Queue(s.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_queries() {
        assert_eq!(parse("Включи Кино"), Intent::Play("кино".into()));
        assert_eq!(parse("поставь, пожалуйста, песню «Группа крови»!"), Intent::Play("группа крови".into()));
        assert_eq!(parse("Включи песню группы Кино"), Intent::Play("кино".into()));
        assert_eq!(parse("поставь что-нибудь для тренировки"), Intent::Play("музыка для тренировки".into()));
        assert_eq!(parse("включи что нибудь веселое"), Intent::Play("веселая музыка".into()));
        assert_eq!(parse("Кино"), Intent::Play("кино".into()));
        assert_eq!(parse("привет, включи джаз"), Intent::Play("джаз".into()));
        assert_eq!(parse("диджей, включи кино"), Intent::Play("кино".into()));
    }

    #[test]
    fn controls() {
        assert_eq!(parse("пауза"), Intent::Pause);
        assert_eq!(parse("поставь на паузу"), Intent::Pause);
        assert_eq!(parse("продолжи"), Intent::Resume);
        assert_eq!(parse("следующий трек"), Intent::Next);
        assert_eq!(parse("дальше"), Intent::Next);
        assert_eq!(parse("предыдущий"), Intent::Prev);
        assert_eq!(parse("назад"), Intent::Prev);
        assert_eq!(parse("сделай громче"), Intent::VolumeUp);
        assert_eq!(parse("потише"), Intent::VolumeDown);
        assert_eq!(parse("громкость 40"), Intent::SetVolume(40));
        assert_eq!(parse("громкость на 150 процентов"), Intent::SetVolume(100));
        assert_eq!(parse("выключи звук"), Intent::SetVolume(0));
        assert_eq!(parse("перемешай"), Intent::ShuffleOn);
        assert_eq!(parse("выключи шафл"), Intent::ShuffleOff);
        assert_eq!(parse("включи умное перемешивание"), Intent::SmartShuffle);
        assert_eq!(parse("включи похожее"), Intent::Similar);
        assert_eq!(parse("включи диджея"), Intent::Dj);
        assert_eq!(parse("диджей"), Intent::Dj);
        assert_eq!(parse("мне нравится"), Intent::Like);
        assert_eq!(parse("убери из любимых"), Intent::Unlike);
        assert_eq!(parse("что играет"), Intent::WhatPlaying);
        assert_eq!(parse("что ты умеешь"), Intent::Help);
        assert_eq!(parse("спасибо"), Intent::Thanks);
        assert_eq!(parse("привет"), Intent::Greeting);
        assert_eq!(parse("включи"), Intent::Resume);
        assert_eq!(parse("включи музыку"), Intent::Resume);
    }

    #[test]
    fn queue_phrases() {
        assert_eq!(parse_queue("добавь в очередь Кино"), Some(Intent::Queue("кино".into())));
        assert_eq!(parse_queue("поставь в очередь песню группа крови"), Some(Intent::Queue("группа крови".into())));
        assert_eq!(parse_queue("включи кино"), None);
        assert_eq!(parse_queue("добавь в очередь"), None);
    }
}
