//! Microphone monitor — two independent facts, polled about once a second.
//!
//! * `in_use` — a program is recording right now. Windows records every
//!   consent-store entry with a start/stop pair of FILETIMEs, so a subkey whose
//!   `LastUsedTimeStart` is newer than its `LastUsedTimeStop` is in use. The
//!   walk covers packaged apps and `NonPackaged` (classic desktop programs).
//! * `muted` — the default capture endpoint's own mute switch, read through
//!   WASAPI. This is the same switch the Windows tray slider and app mutes use.
//!
//! The poller owns its thread and stops on a flag, so quitting the app never
//! waits for a sleep to end. Everything is best effort: a key that cannot be
//! opened or a device that disappeared reports "not in use / not muted" instead
//! of failing the whole reading.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eCapture, eConsole, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    RRF_RT_REG_BINARY,
};

/// Event the header chip listens to.
pub const EVENT: &str = "mic-state";
const POLL: Duration = Duration::from_millis(1000);
const CONSENT_KEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
/// Consent store is `microphone` → `NonPackaged` → app; one level of slack.
const MAX_DEPTH: u8 = 3;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MicState {
    pub in_use: bool,
    pub muted: bool,
    /// The program Windows credits with the newest recording session, if any.
    pub app: Option<String>,
}

pub struct MicMonitor {
    app: AppHandle,
    state: Arc<Mutex<MicState>>,
    stopped: Arc<AtomicBool>,
}

impl MicMonitor {
    pub fn start(app: AppHandle) -> Arc<Self> {
        let monitor = Arc::new(Self {
            app,
            state: Arc::new(Mutex::new(MicState::default())),
            stopped: Arc::new(AtomicBool::new(false)),
        });

        let worker = monitor.clone();
        thread::Builder::new()
            .name("mic-monitor".to_string())
            .spawn(move || worker.run())
            .map(|_| ())
            .unwrap_or_else(|error| {
                crate::logging::warn(format!("mic monitor thread failed: {}", error));
            });

        monitor
    }

    /// Asks the poller to finish; called on quit so nothing outlives the window.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    pub fn state(&self) -> MicState {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    /// Writes the capture endpoint's mute switch, then reports the new state.
    pub fn set_muted(&self, muted: bool) -> Result<(), String> {
        unsafe {
            // A command runs on its own thread; COM must be ready there too.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let result = endpoint_volume().and_then(|volume| {
                volume
                    .SetMute(muted, std::ptr::null())
                    .map_err(|error| error.code().0.to_string())
            });
            CoUninitialize();
            result?;
        }

        self.refresh();

        macro_rules! label {
            ($muted:expr) => {
                if $muted {
                    "muted"
                } else {
                    "unmuted"
                }
            };
        }
        crate::logging::info(format!("microphone {}", label!(muted)));
        Ok(())
    }

    fn refresh(&self) {
        let next = read_state();
        let changed = self
            .state
            .lock()
            .map(|mut current| {
                let changed = current.in_use != next.in_use
                    || current.muted != next.muted
                    || current.app != next.app;
                *current = next.clone();
                changed
            })
            .unwrap_or(false);

        if changed {
            let _ = self.app.emit(EVENT, &next);
        }
    }

    fn run(self: Arc<Self>) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        self.refresh();

        while !self.stopped.load(Ordering::SeqCst) {
            thread::sleep(POLL);
            if self.stopped.load(Ordering::SeqCst) {
                break;
            }
            self.refresh();
        }

        unsafe { CoUninitialize() };
        crate::logging::info("mic monitor stopped");
    }
}

fn read_state() -> MicState {
    let usage = read_usage();
    MicState {
        in_use: usage.0,
        muted: read_muted().unwrap_or(false),
        app: usage.1,
    }
}

// --------------------------------------------------------------------------
// capture endpoint mute (WASAPI)
// --------------------------------------------------------------------------

/// Default capture device's volume interface. Callers own COM on their thread.
unsafe fn endpoint_volume() -> Result<IAudioEndpointVolume, String> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.message())?;
    let device = enumerator
        .GetDefaultAudioEndpoint(eCapture, eConsole)
        .map_err(|e| e.message())?;
    device
        .Activate(CLSCTX_ALL, None)
        .map_err(|e| e.message())
}

/// Flips the default capture device's mute switch for a button action. The
/// poller notices the change on its next tick (within a second) and updates the
/// header chip, so the key and the chip always agree.
///
/// Returns the new state. Works whether or not the calling thread already has
/// COM, without unbalancing the apartment that was there before.
pub fn toggle_muted() -> Result<bool, String> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result = endpoint_volume().and_then(|volume| {
            let muted = volume.GetMute().map_err(|error| error.message())?.as_bool();
            volume
                .SetMute(!muted, std::ptr::null())
                .map_err(|error| error.message())?;
            Ok(!muted)
        });
        if com {
            CoUninitialize();
        }
        let muted = result?;
        crate::logging::info(format!(
            "microphone {}",
            if muted { "muted" } else { "unmuted" }
        ));
        Ok(muted)
    }
}

fn read_muted() -> Option<bool> {
    unsafe {
        let volume = endpoint_volume().ok()?;
        volume.GetMute().ok().map(|muted| muted.as_bool())
    }
}

// --------------------------------------------------------------------------
// consent store (who is recording)
// --------------------------------------------------------------------------

fn read_usage() -> (bool, Option<String>) {
    let Some(root) = open_key(HKEY_CURRENT_USER, CONSENT_KEY) else {
        return (false, None);
    };

    let mut newest: Option<(u64, String)> = None;
    walk(root, 0, &mut newest);
    unsafe {
        let _ = RegCloseKey(root);
    }

    match newest {
        Some((_, raw)) => (true, Some(friendly_name(&raw))),
        None => (false, None),
    }
}

fn walk(key: HKEY, depth: u8, newest: &mut Option<(u64, String)>) {
    if depth > MAX_DEPTH {
        return;
    }

    let mut index = 0u32;
    loop {
        let mut buffer = [0u16; 512];
        let mut length = buffer.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(windows::core::PWSTR(buffer.as_mut_ptr())),
                &mut length,
                None,
                None,
                None,
                None,
            )
        };
        if status != ERROR_SUCCESS {
            break;
        }
        index += 1;

        let name = String::from_utf16_lossy(&buffer[..length as usize]);
        let Some(child) = open_key(key, &name) else {
            continue;
        };
        note_usage(child, &name, newest);
        walk(child, depth + 1, newest);
        unsafe {
            let _ = RegCloseKey(child);
        }
    }
}

/// Records this subkey when its start time is newer than its stop time; a zero
/// stop time means the session has not ended yet.
fn note_usage(key: HKEY, name: &str, newest: &mut Option<(u64, String)>) {
    let start = value_filetime(key, "LastUsedTimeStart");
    let stop = value_filetime(key, "LastUsedTimeStop");
    if start == 0 || (stop != 0 && stop >= start) {
        return;
    }

    let better = newest.as_ref().map(|(best, _)| start > *best).unwrap_or(true);
    if better {
        *newest = Some((start, name.to_string()));
    }
}

fn value_filetime(key: HKEY, value: &str) -> u64 {
    let value = wide(value);
    let mut bytes = [0u8; 8];
    let mut length = bytes.len() as u32;

    let status = unsafe {
        RegGetValueW(
            key,
            PCWSTR::null(),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_BINARY,
            None,
            Some(bytes.as_mut_ptr() as *mut _),
            Some(&mut length),
        )
    };
    if status != ERROR_SUCCESS || length < 8 {
        return 0;
    }
    u64::from_le_bytes(bytes)
}

fn open_key(parent: HKEY, path: &str) -> Option<HKEY> {
    let path = wide(path);
    let mut key = HKEY::default();
    let status = unsafe { RegOpenKeyExW(parent, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) };
    if status == ERROR_SUCCESS && !key.is_invalid() {
        Some(key)
    } else {
        None
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `C:#Program Files#Discord#Discord.exe` → `Discord`.
fn friendly_name(raw: &str) -> String {
    let tail = raw.rsplit(['#', '\\', '/']).next().unwrap_or(raw);
    let trimmed = match tail.to_ascii_lowercase().strip_suffix(".exe") {
        Some(_) => &tail[..tail.len() - 4],
        None => tail,
    };
    let name = trimmed.trim();
    if name.is_empty() {
        raw.to_string()
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_name_takes_the_executable() {
        assert_eq!(
            friendly_name(r"C:#Program Files#Discord#Discord.exe"),
            "Discord"
        );
        assert_eq!(friendly_name("Microsoft.Windows.ShellExperienceHost"), "Microsoft.Windows.ShellExperienceHost");
        assert_eq!(friendly_name(r"C:\Tools\obs64.EXE"), "obs64");
    }

    #[test]
    fn reading_never_panics_on_this_machine() {
        let state = read_state();
        // Values depend on the machine; the call itself must always answer.
        assert!(state.app.is_none() || !state.app.as_deref().unwrap_or("").is_empty());
    }
}
