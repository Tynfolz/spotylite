//! Живой спектр звука для полосы перемотки.
//!
//! Музыку играет отдельный процесс Spotify Soloist, поэтому мы захватываем
//! его аудиопоток через WASAPI loopback (и, если система не умеет loopback
//! конкретного процесса, — весь системный звук), считаем БПФ и раскладываем
//! по 64 полосам. UI-поток читает уровни из атомиков без блокировок.
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

/// Сколько частотных полос отдаём в UI.
pub const BANDS: usize = 64;
const FFT_SIZE: usize = 2048;
const SAMPLE_RATE: usize = 48_000;
const CHANNELS: usize = 2;
const BLOCK_ALIGN: usize = CHANNELS * 4;
const DB_FLOOR: f32 = -62.0;
const DB_TOP: f32 = -12.0;

pub struct Visualizer {
    data: Arc<Vec<AtomicU32>>,
    stamp: Arc<AtomicU64>,
}

impl Visualizer {
    pub fn start() -> Self {
        let data = Arc::new((0..BANDS).map(|_| AtomicU32::new(0)).collect::<Vec<_>>());
        let stamp = Arc::new(AtomicU64::new(0));
        let d = data.clone();
        let s = stamp.clone();
        let _ = std::thread::Builder::new()
            .name("visualizer".into())
            .spawn(move || run(d, s));
        Self { data, stamp }
    }

    /// Есть ли свежие данные (звук реально звучит).
    pub fn live(&self) -> bool {
        now_ms().saturating_sub(self.stamp.load(Ordering::Relaxed)) < 1200
    }

    /// Уровень полосы 0..1.
    pub fn band(&self, i: usize) -> f32 {
        let i = i.min(BANDS - 1);
        f32::from_bits(self.data[i].load(Ordering::Relaxed))
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn pid_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base)
        .join("MoyPleer")
        .join("soloist")
        .join("data")
        .join("soloist.pid")
}

fn read_pid() -> u32 {
    std::fs::read_to_string(pid_path())
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// PID запущенного Soloist (0 — ещё не запущен). Нужен, чтобы менять
/// громкость только его аудиосессии при плавных переходах.
pub fn soloist_pid() -> u32 {
    read_pid()
}

fn silence(data: &[AtomicU32]) {
    for a in data {
        a.store(0f32.to_bits(), Ordering::Relaxed);
    }
}

fn run(data: Arc<Vec<AtomicU32>>, stamp: Arc<AtomicU64>) {
    let _ = wasapi::initialize_mta();
    let mut last_pid = 0u32;
    loop {
        let pid = read_pid();
        if pid == 0 {
            silence(&data);
            std::thread::sleep(Duration::from_millis(600));
            continue;
        }
        if pid != last_pid {
            last_pid = pid;
            silence(&data);
        }
        match capture(pid, &data, &stamp) {
            Ok(()) => {
                // Soloist перезапустился или закрылся — начинаем заново.
                silence(&data);
                std::thread::sleep(Duration::from_millis(400));
            }
            Err(e) => {
                eprintln!("[vis] захват звука: {e}");
                last_pid = 0;
                silence(&data);
                std::thread::sleep(Duration::from_millis(1500));
            }
        }
    }
}

fn make_client(pid: u32) -> Result<wasapi::AudioClient, wasapi::WasapiError> {
    let format = wasapi::WaveFormat::new(
        32,
        32,
        wasapi::SampleType::Float,
        SAMPLE_RATE,
        CHANNELS,
        None,
    );
    let mode = wasapi::StreamMode::PollingShared {
        autoconvert: true,
        buffer_duration_hns: 100_000,
    };
    match wasapi::AudioClient::new_application_loopback_client(pid, true) {
        Ok(mut c) => {
            c.initialize_client(&format, wasapi::Direction::Capture, mode, None)?;
            Ok(c)
        }
        Err(e) => {
            eprintln!("[vis] loopback процесса недоступен ({e}), беру системный звук");
            let mut c =
                wasapi::AudioClient::new_default_device_client(wasapi::Direction::Render)?;
            c.initialize_client(&format, wasapi::Direction::Capture, mode, None)?;
            Ok(c)
        }
    }
}

/// Частотные границы полос (логарифмическая шкала 35 Гц … 16 кГц).
fn band_edges() -> Vec<(usize, usize)> {
    let bin_hz = SAMPLE_RATE as f32 / FFT_SIZE as f32;
    let f_lo = 35.0f32;
    let f_hi = 16_000.0f32;
    (0..BANDS)
        .map(|b| {
            let f0 = f_lo * (f_hi / f_lo).powf(b as f32 / BANDS as f32);
            let f1 = f_lo * (f_hi / f_lo).powf((b + 1) as f32 / BANDS as f32);
            let i0 = ((f0 / bin_hz).floor() as usize).max(1);
            let i1 = ((f1 / bin_hz).ceil() as usize).min(FFT_SIZE / 2);
            (i0, i1.max(i0 + 1))
        })
        .collect()
}

struct Analyzer {
    fft: Arc<dyn Fft<f32>>,
    buffer: Vec<Complex<f32>>,
    window: Vec<f32>,
    edges: Vec<(usize, usize)>,
    smooth: Vec<f32>,
}

impl Analyzer {
    fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let buffer = vec![Complex::new(0.0, 0.0); FFT_SIZE];
        let window = (0..FFT_SIZE)
            .map(|i| {
                let x = std::f32::consts::TAU * i as f32 / (FFT_SIZE - 1) as f32;
                0.5 - 0.5 * x.cos()
            })
            .collect();
        Self {
            fft,
            buffer,
            window,
            edges: band_edges(),
            smooth: vec![0.0; BANDS],
        }
    }

    fn process(
        &mut self,
        acc: &VecDeque<f32>,
        data: &[AtomicU32],
        stamp: &AtomicU64,
    ) {
        if acc.len() < FFT_SIZE {
            return;
        }
        let start = acc.len() - FFT_SIZE;
        for i in 0..FFT_SIZE {
            self.buffer[i] = Complex::new(acc[start + i] * self.window[i], 0.0);
        }
        self.fft.process(&mut self.buffer);
        for b in 0..BANDS {
            let (i0, i1) = self.edges[b];
            let mut peak = 0f32;
            for k in i0..i1 {
                let c = self.buffer[k];
                let v = (c.re * c.re + c.im * c.im).sqrt();
                if v > peak {
                    peak = v;
                }
            }
            // усиление окна Ханна ≈ N/4
            let amp = peak / (FFT_SIZE as f32 * 0.25);
            let db = 20.0 * amp.max(1e-7).log10();
            let mut target = ((db - DB_FLOOR) / (DB_TOP - DB_FLOOR)).clamp(0.0, 1.0);
            // высокие частоты в музыке тише — слегка поднимаем
            target = (target * (0.55 + 0.75 * b as f32 / BANDS as f32)).min(1.0);
            let a = if target > self.smooth[b] { 0.6 } else { 0.18 };
            self.smooth[b] += a * (target - self.smooth[b]);
            data[b].store(self.smooth[b].to_bits(), Ordering::Relaxed);
        }
        stamp.store(now_ms(), Ordering::Relaxed);
    }
}

fn capture(
    pid: u32,
    data: &[AtomicU32],
    stamp: &AtomicU64,
) -> Result<(), wasapi::WasapiError> {
    let client = make_client(pid)?;
    client.start_stream()?;
    let capture = client.get_audiocaptureclient()?;
    let mut analyzer = Analyzer::new();

    let mut bytes = vec![0u8; SAMPLE_RATE / 10 * BLOCK_ALIGN];
    let mut acc: VecDeque<f32> = VecDeque::with_capacity(FFT_SIZE * 2);
    let mut ticks = 0u32;

    loop {
        // раз в ~0.5 с проверяем, тот ли это процесс
        if ticks % 60 == 0 && read_pid() != pid {
            return Ok(());
        }
        ticks = ticks.wrapping_add(1);

        loop {
            let frames = match capture.get_next_packet_size()? {
                Some(0) | None => break,
                Some(n) => n as usize,
            };
            let need = frames * BLOCK_ALIGN;
            if need == 0 || need > 4 * 1024 * 1024 {
                break;
            }
            if bytes.len() < need {
                bytes.resize(need, 0);
            }
            let (read, _info) = capture.read_from_device(&mut bytes)?;
            for f in 0..read as usize {
                let o = f * BLOCK_ALIGN;
                let l = f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
                let r =
                    f32::from_le_bytes([bytes[o + 4], bytes[o + 5], bytes[o + 6], bytes[o + 7]]);
                acc.push_back((l + r) * 0.5);
            }
            while acc.len() > FFT_SIZE * 2 {
                acc.pop_front();
            }
            analyzer.process(&acc, data, stamp);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
