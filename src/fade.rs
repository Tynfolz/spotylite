//! Плавные переходы между треками.
//!
//! Звук играет не наше приложение, а Spotify Soloist, поэтому «кроссфейд»
//! делаем на уровне громкости его аудиосессии: тихо гасим в конце трека и
//! поднимаем в начале следующего. Так эффект действует только на Spotify —
//! системные звуки и другие программы не трогаем.
//!
//! Если сессию найти не удалось (Soloist ещё не играл, выбран другой
//! устройство вывода), плавный переход просто не применяется.

use windows::core::Interface;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};

/// Громкость сессии Soloist, которой управляет приложение.
pub struct SessionFade {
    vol: Option<ISimpleAudioVolume>,
    pid: u32,
    /// Громкость сессии до начала затухания — её возвращаем в конце.
    base: f32,
    /// Последняя выставленная нами доля (0..1).
    gain: f32,
}

impl SessionFade {
    pub fn new() -> Self {
        // Ошибку игнорируем: eframe/winit могли уже войти в STA, и тогда
        // MTA не поднимется. COM в этом случае всё равно работает.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        Self {
            vol: None,
            pid: 0,
            base: 1.0,
            gain: 1.0,
        }
    }

    /// Привязывается к аудиосессии процесса `pid`, запоминая её громкость.
    fn attach(&mut self, pid: u32) -> bool {
        self.vol = None;
        self.pid = pid;
        let Some(vol) = find_session(pid) else {
            return false;
        };
        let base = unsafe { vol.GetMasterVolume().unwrap_or(1.0) };
        self.base = base.clamp(0.0, 1.0);
        self.vol = Some(vol);
        self.gain = 1.0;
        true
    }

    /// Выставляет громкость сессии как `base * gain`.
    ///
    /// `pid` — процесс Soloist (0, если он ещё не запущен).
    pub fn set(&mut self, pid: u32, gain: f32) {
        let gain = gain.clamp(0.0, 1.0);
        if pid == 0 {
            return;
        }
        if self.vol.is_none() || self.pid != pid {
            if !self.attach(pid) {
                return;
            }
            // Только привязались: при полной громкости ничего не меняем.
            if gain >= 1.0 {
                return;
            }
        }
        // Не дёргаем Windows зря: вызывающий код уже сглаживает шаги.
        if let Some(v) = &self.vol {
            let target = (self.base * gain).clamp(0.0, 1.0);
            unsafe {
                let _ = v.SetMasterVolume(target, std::ptr::null());
            }
            self.gain = gain;
        }
    }

    /// Возвращает громкость сессии к исходной (пауза, закрытие, конец трека).
    pub fn release(&mut self) {
        if self.gain < 1.0 {
            if let Some(v) = &self.vol {
                unsafe {
                    let _ = v.SetMasterVolume(self.base, std::ptr::null());
                }
            }
        }
        self.vol = None;
        self.gain = 1.0;
    }
}

impl Drop for SessionFade {
    fn drop(&mut self) {
        // Приложение закрыли посреди затухания — не оставляем Spotify тихим.
        self.release();
    }
}

/// Ищет аудиосессию процесса на устройстве вывода по умолчанию.
fn find_session(pid: u32) -> Option<ISimpleAudioVolume> {
    unsafe {
        let en: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None::<&windows::core::IUnknown>, CLSCTX_ALL)
                .ok()?;
        let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let mgr: IAudioSessionManager2 = dev.Activate(CLSCTX_ALL, None).ok()?;
        let list = mgr.GetSessionEnumerator().ok()?;
        let n = list.GetCount().ok()?;
        for i in 0..n {
            let Ok(ctl) = list.GetSession(i) else {
                continue;
            };
            let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            if ctl2.GetProcessId().unwrap_or(0) != pid {
                continue;
            }
            if let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() {
                return Some(vol);
            }
        }
        None
    }
}
