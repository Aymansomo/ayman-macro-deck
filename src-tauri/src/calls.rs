//! Call probe — diagnostic tool for the planned Call Mode.
//!
//! The probe watches the running WhatsApp and Discord processes and writes a
//! readable log to `logs/call-probe.log`. It records, every ~600 ms:
//!
//! * top-level windows of those apps: class, title, size, minimized, foreground
//! * UI Automation text and buttons of each window (what a call screen shows)
//! * WASAPI audio sessions of those apps on the default speakers and the default
//!   microphone: active / inactive
//!
//! A block is written only when something changes; otherwise a short "steady"
//! line is written every few seconds, with the app in front. This shows which
//! signal changes when a call rings, is answered and ends.
//!
//! The probe is off by default. It starts from Settings and stops on its own
//! after `MAX_RUN`, when the user presses Stop, or when the app quits.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use windows::core::{Interface, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, AudioSessionStateActive, AudioSessionStateInactive,
    IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationTreeWalker, UIA_InvokePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow,
    SW_RESTORE,
};

use crate::keyboard::KeyboardManager;
use crate::state::AppCore;

const POLL_INTERVAL: Duration = Duration::from_millis(600);
const HEARTBEAT: Duration = Duration::from_secs(5);
const MAX_RUN: Duration = Duration::from_secs(15 * 60);
const MAX_CONTROLS: usize = 200;
const MAX_DEPTH: usize = 8;
const MAX_LINE_CHARS: usize = 180;

pub const LOG_FILE: &str = "call-probe.log";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallProbeStatus {
    pub running: bool,
    pub log_path: String,
}

struct Running {
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct ProbeState {
    running: Option<Running>,
    log_path: String,
}

/// Managed Tauri state: one probe at a time.
#[derive(Default)]
pub struct CallProbe {
    state: Mutex<ProbeState>,
}

impl CallProbe {
    pub fn new() -> Self {
        Self::default()
    }

    fn status_locked(state: &ProbeState) -> CallProbeStatus {
        CallProbeStatus {
            running: state.running.is_some(),
            log_path: state.log_path.clone(),
        }
    }

    pub fn status(&self) -> CallProbeStatus {
        match self.state.lock() {
            Ok(state) => Self::status_locked(&state),
            Err(_) => CallProbeStatus {
                running: false,
                log_path: String::new(),
            },
        }
    }

    /// Starts a fresh probe; the log file is replaced each run.
    pub fn start(&self, log_dir: PathBuf) -> Result<CallProbeStatus, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "call probe state is locked".to_string())?;
        if state.running.is_some() {
            return Ok(Self::status_locked(&state));
        }

        std::fs::create_dir_all(&log_dir).map_err(|e| format!("cannot create log folder: {}", e))?;
        let path = log_dir.join(LOG_FILE);
        let file = File::create(&path).map_err(|e| format!("cannot create log file: {}", e))?;

        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker_path = path.clone();
        thread::Builder::new()
            .name("call-probe".to_string())
            .spawn(move || run_probe(file, worker_stop, &worker_path))
            .map_err(|e| format!("cannot start call probe thread: {}", e))?;

        state.running = Some(Running { stop });
        state.log_path = path.to_string_lossy().to_string();
        crate::logging::info(format!("call probe started: {}", path.display()));
        Ok(Self::status_locked(&state))
    }

    /// Asks a running probe to stop; the file is closed when the loop ends.
    pub fn stop(&self) -> CallProbeStatus {
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(_) => return self.status(),
        };
        if let Some(running) = state.running.take() {
            running.stop.store(true, Ordering::SeqCst);
            crate::logging::info("call probe stopped");
        }
        Self::status_locked(&state)
    }
}

// --------------------------------------------------------------------------
// snapshot data
// --------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct WindowSnapshot {
    hwnd: isize,
    class: String,
    title: String,
    size: String,
    minimized: bool,
    foreground: bool,
    controls: Vec<String>,
    controls_capped: bool,
    uia_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct AudioSnapshot {
    pid: u32,
    state: String,
    active: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct AppSnapshot {
    exe: String,
    pid: u32,
    windows: Vec<WindowSnapshot>,
    render: Vec<AudioSnapshot>,
    capture: Vec<AudioSnapshot>,
}

#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    apps: Vec<AppSnapshot>,
}

// --------------------------------------------------------------------------
// process / window helpers
// --------------------------------------------------------------------------

/// True for WhatsApp and Discord process names (`WhatsApp.exe`, `Discord.exe`,
/// `DiscordPTB.exe` and similar).
fn is_target_exe(exe: &str) -> bool {
    let stem = exe
        .trim()
        .trim_end_matches(".exe")
        .to_ascii_lowercase();
    stem.starts_with("whatsapp") || stem.starts_with("discord")
}

fn process_exe(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                if entry.th32ProcessID == pid {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|unit| *unit == 0)
                        .unwrap_or(entry.szExeFile.len());
                    found = Some(String::from_utf16_lossy(&entry.szExeFile[..end]));
                    break;
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        found
    }
}

fn target_processes() -> Vec<(u32, String)> {
    let mut found = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if is_target_exe(&exe) {
                    found.push((entry.th32ProcessID, exe));
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
    }
    found.sort_by(|a, b| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()).then(a.0.cmp(&b.0)));
    found
}

unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<HWND>);
    list.push(hwnd);
    BOOL(1)
}

fn all_top_windows() -> Vec<HWND> {
    let mut list: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(enum_window),
            LPARAM(&mut list as *mut Vec<HWND> as isize),
        );
    }
    list
}

fn window_text(hwnd: HWND) -> String {
    let mut buffer = [0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

fn window_rect(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut rect);
    }
    rect
}

// --------------------------------------------------------------------------
// UI Automation
// --------------------------------------------------------------------------

fn control_type_name(id: i32) -> String {
    match id {
        50000 => "Button".to_string(),
        50001 => "Calendar".to_string(),
        50002 => "CheckBox".to_string(),
        50003 => "ComboBox".to_string(),
        50004 => "Edit".to_string(),
        50005 => "Hyperlink".to_string(),
        50006 => "Image".to_string(),
        50007 => "ListItem".to_string(),
        50008 => "List".to_string(),
        50009 => "Menu".to_string(),
        50010 => "MenuBar".to_string(),
        50011 => "MenuItem".to_string(),
        50012 => "ProgressBar".to_string(),
        50013 => "RadioButton".to_string(),
        50014 => "ScrollBar".to_string(),
        50015 => "Slider".to_string(),
        50016 => "Spinner".to_string(),
        50017 => "StatusBar".to_string(),
        50018 => "Tab".to_string(),
        50019 => "TabItem".to_string(),
        50020 => "Text".to_string(),
        50021 => "ToolBar".to_string(),
        50022 => "ToolTip".to_string(),
        50023 => "Tree".to_string(),
        50024 => "TreeItem".to_string(),
        50025 => "Custom".to_string(),
        50026 => "Group".to_string(),
        50027 => "Thumb".to_string(),
        50028 => "DataGrid".to_string(),
        50029 => "DataItem".to_string(),
        50030 => "Document".to_string(),
        50031 => "SplitButton".to_string(),
        50032 => "Window".to_string(),
        50033 => "Pane".to_string(),
        50034 => "Header".to_string(),
        50035 => "HeaderItem".to_string(),
        50036 => "Table".to_string(),
        50037 => "TitleBar".to_string(),
        50038 => "Separator".to_string(),
        other => format!("Type{}", other),
    }
}

fn clean(text: &str) -> String {
    let one_line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = one_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > MAX_LINE_CHARS {
        let mut short: String = collapsed.chars().take(MAX_LINE_CHARS).collect();
        short.push('…');
        short
    } else {
        collapsed
    }
}

fn describe_element(element: &IUIAutomationElement) -> Option<String> {
    unsafe {
        describe_element_inner(element)
    }
}

unsafe fn describe_element_inner(element: &IUIAutomationElement) -> Option<String> {
    let control_type = element
        .CurrentControlType()
        .map(|value| value.0)
        .unwrap_or(0);
    let name = element
        .CurrentName()
        .map(|value| value.to_string())
        .unwrap_or_default();
    let automation_id = element
        .CurrentAutomationId()
        .map(|value| value.to_string())
        .unwrap_or_default();
    let class = element
        .CurrentClassName()
        .map(|value| value.to_string())
        .unwrap_or_default();
    let enabled = element
        .CurrentIsEnabled()
        .map(|value| value.as_bool())
        .unwrap_or(false);

    // Keep named controls and input fields; skip empty layout panes.
    if name.trim().is_empty()
        && automation_id.trim().is_empty()
        && control_type != 50004
        && control_type != 50030
    {
        return None;
    }

    let mut line = format!(
        "{} name=\"{}\"",
        control_type_name(control_type),
        clean(&name)
    );
    if !automation_id.trim().is_empty() {
        line.push_str(&format!(" id=\"{}\"", clean(&automation_id)));
    }
    if !class.trim().is_empty() {
        line.push_str(&format!(" class=\"{}\"", clean(&class)));
    }
    if !enabled {
        line.push_str(" disabled");
    }
    Some(line)
}

fn read_controls(
    uia: &IUIAutomation,
    walker: &IUIAutomationTreeWalker,
    hwnd: HWND,
) -> (Vec<String>, bool, Option<String>) {
    let root = match unsafe { uia.ElementFromHandle(hwnd) } {
        Ok(root) => root,
        Err(error) => return (Vec::new(), false, Some(error.message())),
    };

    let mut controls = Vec::new();
    let mut capped = false;
    let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
    queue.push_back((root, 0));

    while let Some((element, depth)) = queue.pop_front() {
        if controls.len() >= MAX_CONTROLS {
            capped = true;
            break;
        }
        if depth > 0 {
            if let Some(line) = describe_element(&element) {
                controls.push(line);
                if controls.len() >= MAX_CONTROLS {
                    capped = true;
                    break;
                }
            }
        }
        if depth >= MAX_DEPTH {
            continue;
        }
        let Ok(mut child) = (unsafe { walker.GetFirstChildElement(&element) }) else {
            continue;
        };
        loop {
            queue.push_back((child.clone(), depth + 1));
            match unsafe { walker.GetNextSiblingElement(&child) } {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
    }

    (controls, capped, None)
}

// --------------------------------------------------------------------------
// audio sessions
// --------------------------------------------------------------------------

fn audio_sessions(enumerator: &IMMDeviceEnumerator, capture: bool) -> Vec<AudioSnapshot> {
    let flow = if capture { eCapture } else { eRender };
    let mut out = Vec::new();
    unsafe {
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(flow, eConsole) else {
            return out;
        };
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return out;
        };
        let Ok(sessions) = manager.GetSessionEnumerator() else {
            return out;
        };
        let Ok(count) = sessions.GetCount() else {
            return out;
        };
        for index in 0..count {
            let Ok(control) = sessions.GetSession(index) else {
                continue;
            };
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let pid = control2.GetProcessId().unwrap_or(0);
            let state = control.GetState().unwrap_or(AudioSessionStateInactive);
            let (label, active) = if state == AudioSessionStateActive {
                ("ACTIVE", true)
            } else if state == AudioSessionStateInactive {
                ("inactive", false)
            } else {
                ("expired", false)
            };
            out.push(AudioSnapshot {
                pid,
                state: label.to_string(),
                active,
            });
        }
    }
    out.sort_by_key(|item| item.pid);
    out.dedup_by_key(|item| item.pid);
    out
}

// --------------------------------------------------------------------------
// collecting and formatting
// --------------------------------------------------------------------------

struct Collectors {
    uia: Option<IUIAutomation>,
    walker: Option<IUIAutomationTreeWalker>,
    uia_error: Option<String>,
    enumerator: Option<IMMDeviceEnumerator>,
    audio_error: Option<String>,
}

impl Collectors {
    fn new() -> Self {
        let mut collectors = Collectors {
            uia: None,
            walker: None,
            uia_error: None,
            enumerator: None,
            audio_error: None,
        };

        let uia: windows::core::Result<IUIAutomation> =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) };
        match uia {
            Ok(uia) => match unsafe { uia.ControlViewWalker() } {
                Ok(walker) => {
                    collectors.walker = Some(walker);
                    collectors.uia = Some(uia);
                }
                Err(error) => collectors.uia_error = Some(error.message()),
            },
            Err(error) => collectors.uia_error = Some(error.message()),
        }

        match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            Ok(enumerator) => collectors.enumerator = Some(enumerator),
            Err(error) => collectors.audio_error = Some(error.message()),
        }

        collectors
    }
}

fn collect(collectors: &Collectors) -> Snapshot {
    let processes = target_processes();
    let pids: HashMap<u32, String> = processes.iter().cloned().collect();

    let render = collectors
        .enumerator
        .as_ref()
        .map(|e| audio_sessions(e, false))
        .unwrap_or_default();
    let capture = collectors
        .enumerator
        .as_ref()
        .map(|e| audio_sessions(e, true))
        .unwrap_or_default();

    let foreground = unsafe { GetForegroundWindow() };
    let mut per_pid: HashMap<u32, Vec<WindowSnapshot>> = HashMap::new();
    for hwnd in all_top_windows() {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid as *mut u32)) };
        if !pids.contains_key(&pid) {
            continue;
        }
        let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
        let title = window_text(hwnd);
        if !visible && title.trim().is_empty() {
            continue;
        }
        let class = window_class(hwnd);
        let rect = window_rect(hwnd);
        let size = format!(
            "{}x{}",
            (rect.right - rect.left).max(0),
            (rect.bottom - rect.top).max(0)
        );
        let minimized = unsafe { IsIconic(hwnd).as_bool() };

        let (mut controls, mut capped, mut uia_error) = (Vec::new(), false, None);
        if visible && !title.trim().is_empty() {
            match (&collectors.uia, &collectors.walker) {
                (Some(uia), Some(walker)) if min_size(&rect) => {
                    let (list, was_capped, error) = read_controls(uia, walker, hwnd);
                    controls = list;
                    capped = was_capped;
                    uia_error = error;
                }
                _ => {
                    uia_error = collectors.uia_error.clone().or_else(|| {
                        Some("window is too small for UI Automation".to_string())
                    });
                }
            }
        }

        per_pid.entry(pid).or_default().push(WindowSnapshot {
            hwnd: hwnd.0 as isize,
            class,
            title,
            size,
            minimized,
            foreground: hwnd.0 == foreground.0,
            controls,
            controls_capped: capped,
            uia_error,
        });
    }

    let apps = processes
        .iter()
        .map(|(pid, exe)| AppSnapshot {
            exe: exe.clone(),
            pid: *pid,
            windows: per_pid.remove(pid).unwrap_or_default(),
            render: render
                .iter()
                .filter(|session| session.pid == *pid)
                .cloned()
                .collect(),
            capture: capture
                .iter()
                .filter(|session| session.pid == *pid)
                .cloned()
                .collect(),
        })
        .collect();

    Snapshot { apps }
}

/// Tiny or hidden helper windows confuse UI Automation and waste time.
fn min_size(rect: &RECT) -> bool {
    (rect.right - rect.left) >= 40 && (rect.bottom - rect.top) >= 40
}

fn audio_text(sessions: &[AudioSnapshot]) -> String {
    if sessions.is_empty() {
        "(no session)".to_string()
    } else {
        sessions
            .iter()
            .map(|s| format!("pid={} {}", s.pid, s.state))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn write_change(file: &mut File, snapshot: &Snapshot, foreground: &str) {
    let mut text = format!("[{}] CHANGE\n", clock());
    if snapshot.apps.is_empty() {
        text.push_str("  WhatsApp and Discord are not running\n");
    }
    for app in &snapshot.apps {
        text.push_str(&format!("  {} pid={}\n", app.exe, app.pid));
        if app.windows.is_empty() {
            text.push_str("    windows: (none visible)\n");
        }
        for window in &app.windows {
            text.push_str(&format!(
                "    window hwnd=0x{:X} class=\"{}\" title=\"{}\" size={}{}{}\n",
                window.hwnd,
                clean(&window.class),
                clean(&window.title),
                window.size,
                if window.minimized { " minimized" } else { "" },
                if window.foreground { " FOREGROUND" } else { "" }
            ));
            if let Some(error) = &window.uia_error {
                text.push_str(&format!("      UI Automation error: {}\n", clean(error)));
            }
            if !window.controls.is_empty() {
                text.push_str(&format!(
                    "      UI Automation ({} controls{}):\n",
                    window.controls.len(),
                    if window.controls_capped { ", list capped" } else { "" }
                ));
                for control in &window.controls {
                    text.push_str(&format!("        {}\n", control));
                }
            }
        }
        text.push_str(&format!(
            "    audio speakers: {}\n    audio microphone: {}\n",
            audio_text(&app.render),
            audio_text(&app.capture)
        ));
    }
    text.push_str(&format!("  app in front: {}\n", clean(foreground)));
    let _ = file.write_all(text.as_bytes());
    let _ = file.flush();
}

fn write_steady(file: &mut File, snapshot: &Snapshot, foreground: &str) {
    let mut parts = Vec::new();
    if snapshot.apps.is_empty() {
        parts.push("WhatsApp and Discord are not running".to_string());
    }
    for app in &snapshot.apps {
        let controls: usize = app.windows.iter().map(|w| w.controls.len()).sum();
        let has = |sessions: &[AudioSnapshot]| -> String {
            if sessions.iter().any(|s| s.active) {
                "ACTIVE".to_string()
            } else if sessions.is_empty() {
                "-".to_string()
            } else {
                "inactive".to_string()
            }
        };
        parts.push(format!(
            "{} pid={} windows={} controls={} speakers={} microphone={}",
            app.exe,
            app.pid,
            app.windows.len(),
            controls,
            has(&app.render),
            has(&app.capture)
        ));
    }
    let _ = writeln!(
        file,
        "[{}] steady | {} | front: {}",
        clock(),
        parts.join(" | "),
        clean(foreground)
    );
    let _ = file.flush();
}

fn foreground_text() -> String {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return "(none)".to_string();
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid as *mut u32)) };
    let exe = process_exe(pid).unwrap_or_else(|| format!("pid {}", pid));
    let title = window_text(hwnd);
    if title.trim().is_empty() {
        exe
    } else {
        format!("{} \"{}\"", exe, clean(&title))
    }
}

fn run_probe(mut file: File, stop: Arc<AtomicBool>, path: &std::path::Path) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let _ = writeln!(
        file,
        "=== CALL PROBE {} (UTC) ===",
        clock()
    );
    let _ = writeln!(
        file,
        "watching: WhatsApp and Discord processes"
    );
    let _ = writeln!(
        file,
        "log: {}",
        path.display()
    );
    let _ = writeln!(
        file,
        "leave this running, make a test call (ring, answer, hang up), then press Stop"
    );
    let _ = writeln!(file);
    let _ = file.flush();

    let collectors = Collectors::new();
    if let Some(error) = &collectors.uia_error {
        let _ = writeln!(file, "UI Automation not available: {}", clean(error));
    }
    if let Some(error) = &collectors.audio_error {
        let _ = writeln!(file, "audio sessions not available: {}", clean(error));
    }
    if collectors.uia_error.is_some() || collectors.audio_error.is_some() {
        let _ = writeln!(file);
        let _ = file.flush();
    }

    let started = Instant::now();
    let mut last: Option<Snapshot> = None;
    let mut last_heartbeat = Instant::now();

    loop {
        if stop.load(Ordering::SeqCst) {
            let _ = writeln!(file, "[{}] probe stopped by user", clock());
            break;
        }
        if started.elapsed() >= MAX_RUN {
            let _ = writeln!(file, "[{}] probe stopped (time limit reached)", clock());
            break;
        }

        let snapshot = collect(&collectors);
        let foreground = foreground_text();

        if last.as_ref() != Some(&snapshot) {
            write_change(&mut file, &snapshot, &foreground);
            last = Some(snapshot);
            last_heartbeat = Instant::now();
        } else if last_heartbeat.elapsed() >= HEARTBEAT {
            if let Some(snapshot) = &last {
                write_steady(&mut file, snapshot, &foreground);
            }
            last_heartbeat = Instant::now();
        }

        // Sleep in short steps so Stop answers quickly.
        let mut waited = Duration::ZERO;
        while waited < POLL_INTERVAL {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let step = Duration::from_millis(100);
            thread::sleep(step);
            waited += step;
        }
    }

    let _ = file.flush();
    unsafe {
        CoUninitialize();
    }
    crate::logging::info("call probe finished");
}

/// UTC `HH:MM:SS` for the probe log.
fn clock() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let seconds_of_day = secs % 86_400;
    format!(
        "{:02}:{:02}:{:02}",
        seconds_of_day / 3600,
        (seconds_of_day % 3600) / 60,
        seconds_of_day % 60
    )
}

// ==========================================================================
// Call Mode — detector, profile switch and call buttons
// ==========================================================================
//
// WhatsApp (Microsoft Store app): a separate small window of WhatsApp.Root.exe
// shows the call. Its buttons say `Accept call` / `Decline call` while it rings,
// `End call` while a call is in progress, and the text `CallStatusText` holds
// the timer or `Call ended`. The microphone session is ACTIVE during the call.
//
// Discord (Electron): its UI Automation tree is closed, so the call is read
// from its audio sessions: an active microphone means a call in progress, and
// an active speaker (the ringtone) with no microphone use means ringing. If
// Discord ever exposes its buttons to UI Automation, those are used first.

const WATCH_INTERVAL: Duration = Duration::from_millis(600);
/// Consecutive readings that must agree before the call state changes.
const CONFIRM_TICKS: u8 = 2;
const CALL_MAX_DEPTH: usize = 10;
const CALL_MAX_NODES: usize = 500;
/// Discord has no readable ring window: its ringtone must play this long.
const DISCORD_RING_WAIT: Duration = Duration::from_millis(1500);

/// Call Mode settings, kept in `settings.general` so old configs keep working.
#[derive(Clone, Debug)]
pub struct CallSettings {
    /// Call Mode master switch.
    pub enabled: bool,
    /// Profile shown while a call rings or is in progress; empty = none.
    pub profile_id: String,
    /// Return to the profile that was active before the call when it ends.
    pub go_back: bool,
    /// `second` (monitor 2, or the main one), `none`, or a monitor name.
    pub move_monitor: String,
    pub whatsapp: bool,
    pub discord: bool,
    /// Discord keybinds the user set in Discord → Settings → Keybinds. The
    /// deck sends these keys for Answer, Decline and Hang up, because Discord
    /// does not let the deck press its call buttons directly.
    pub discord_answer: String,
    pub discord_decline: String,
    pub discord_hangup: String,
}

impl Default for CallSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            profile_id: String::new(),
            go_back: true,
            move_monitor: "second".to_string(),
            whatsapp: true,
            discord: true,
            discord_answer: String::new(),
            discord_decline: String::new(),
            discord_hangup: String::new(),
        }
    }
}

impl CallSettings {
    pub(crate) fn from_general(general: Option<&serde_json::Value>) -> Self {
        let defaults = Self::default();
        let Some(general) = general else {
            return defaults;
        };
        let flag = |key: &str, fallback: bool| {
            general
                .get(key)
                .and_then(|value| value.as_bool())
                .unwrap_or(fallback)
        };
        let text = |key: &str, fallback: &str| {
            general
                .get(key)
                .and_then(|value| value.as_str())
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| fallback.to_string())
        };
        Self {
            enabled: flag("callMode", defaults.enabled),
            profile_id: general
                .get("callProfileId")
                .and_then(|value| value.as_str())
                .map(|value| value.trim().to_string())
                .unwrap_or_default(),
            go_back: flag("callGoBack", defaults.go_back),
            move_monitor: text("callMonitor", &defaults.move_monitor),
            whatsapp: flag("callWhatsapp", defaults.whatsapp),
            discord: flag("callDiscord", defaults.discord),
            discord_answer: text("callDiscordAnswer", ""),
            discord_decline: text("callDiscordDecline", ""),
            discord_hangup: text("callDiscordHangup", ""),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CallApp {
    WhatsApp,
    Discord,
}

impl CallApp {
    fn label(self) -> &'static str {
        match self {
            CallApp::WhatsApp => "WhatsApp",
            CallApp::Discord => "Discord",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            CallApp::WhatsApp => "whatsapp",
            CallApp::Discord => "discord",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CallPhase {
    Ringing,
    InCall,
}

#[derive(Clone, Debug)]
struct Observed {
    app: CallApp,
    phase: CallPhase,
    hwnd: isize,
    caller: String,
}

/// The call the deck sees right now, shared with the call buttons.
#[derive(Clone, Debug)]
struct ActiveCall {
    app: CallApp,
    phase: CallPhase,
    hwnd: isize,
    caller: String,
}

static ACTIVE: Mutex<Option<ActiveCall>> = Mutex::new(None);

/// Discord keybinds for Answer, Decline and Hang up, refreshed by the watcher.
#[derive(Clone, Default)]
struct DiscordKeys {
    answer: String,
    decline: String,
    hangup: String,
}

static DISCORD_KEYS: Mutex<Option<DiscordKeys>> = Mutex::new(None);

fn discord_keys() -> DiscordKeys {
    DISCORD_KEYS
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .unwrap_or_default()
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallStatus {
    /// `idle`, `ringing` or `in_call`.
    pub phase: String,
    /// `WhatsApp` or `Discord` while a call is seen.
    pub app: Option<String>,
    pub caller: Option<String>,
}

/// Current call state for the Settings page and the phone remote.
pub fn status() -> CallStatus {
    let call = ACTIVE.lock().ok().and_then(|guard| guard.clone());
    match call {
        Some(call) => CallStatus {
            phase: match call.phase {
                CallPhase::Ringing => "ringing",
                CallPhase::InCall => "in_call",
            }
            .to_string(),
            app: Some(call.app.label().to_string()),
            caller: (!call.caller.trim().is_empty()).then_some(call.caller),
        },
        None => CallStatus {
            phase: "idle".to_string(),
            app: None,
            caller: None,
        },
    }
}

fn publish(current: Option<&Observed>) {
    if let Ok(mut active) = ACTIVE.lock() {
        *active = current.map(|call| ActiveCall {
            app: call.app,
            phase: call.phase,
            hwnd: call.hwnd,
            caller: call.caller.clone(),
        });
    }
}

struct CallWindowInfo {
    phase: CallPhase,
    caller: String,
}

/// Reads the buttons and text of one call window. Returns `None` when the
/// window is not a ringing or active call (for example `Call ended`).
unsafe fn inspect_call_window(
    uia: &IUIAutomation,
    walker: &IUIAutomationTreeWalker,
    hwnd: HWND,
) -> Option<CallWindowInfo> {
    let root = uia.ElementFromHandle(hwnd).ok()?;
    let mut accept = false;
    let mut decline = false;
    let mut end = false;
    let mut caller = String::new();
    let mut status = String::new();
    let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
    queue.push_back((root, 0));
    let mut visited = 0usize;

    while let Some((element, depth)) = queue.pop_front() {
        visited += 1;
        if visited > CALL_MAX_NODES {
            break;
        }
        if depth > 0 {
            let control_type = element.CurrentControlType().map(|value| value.0).unwrap_or(0);
            let name = element
                .CurrentName()
                .map(|value| value.to_string())
                .unwrap_or_default();
            let automation_id = element
                .CurrentAutomationId()
                .map(|value| value.to_string())
                .unwrap_or_default();
            let enabled = element
                .CurrentIsEnabled()
                .map(|value| value.as_bool())
                .unwrap_or(false);
            let lower = name.trim().to_ascii_lowercase();

            if control_type == 50000 && enabled {
                match lower.as_str() {
                    "accept" | "accept call" | "answer" | "answer call" => accept = true,
                    "decline" | "decline call" | "reject" | "reject call" => decline = true,
                    "end call" | "hang up" | "hangup" | "leave call" | "disconnect" => end = true,
                    _ => {}
                }
            }
            if automation_id == "ConvoName" || automation_id == "CallerTextBlock" {
                if !name.trim().is_empty() {
                    caller = name.clone();
                }
            } else if automation_id == "CallStatusText" {
                status = lower;
            }
        }
        if depth >= CALL_MAX_DEPTH {
            continue;
        }
        let Ok(mut child) = walker.GetFirstChildElement(&element) else {
            continue;
        };
        loop {
            queue.push_back((child.clone(), depth + 1));
            match walker.GetNextSiblingElement(&child) {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
    }

    if status == "call ended" {
        return None;
    }
    let phase = if accept || (decline && !end) {
        CallPhase::Ringing
    } else if end {
        CallPhase::InCall
    } else {
        return None;
    };
    Some(CallWindowInfo { phase, caller })
}

struct WindowEntry {
    hwnd: HWND,
    title: String,
    class: String,
    width: i32,
    height: i32,
}

fn process_windows(pids: &[u32]) -> Vec<WindowEntry> {
    let mut out = Vec::new();
    for hwnd in all_top_windows() {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid as *mut u32)) };
        if !pids.contains(&pid) {
            continue;
        }
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            continue;
        }
        let title = window_text(hwnd);
        if title.trim().is_empty() {
            continue;
        }
        let class = window_class(hwnd);
        let rect = window_rect(hwnd);
        out.push(WindowEntry {
            hwnd,
            title,
            class,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        });
    }
    out
}

/// One look at WhatsApp and Discord. `discord_sound_since` remembers when
/// Discord started playing sound, so a short notification blip is not a ring.
fn observe(
    collectors: &Collectors,
    settings: &CallSettings,
    discord_sound_since: &mut Option<Instant>,
) -> Option<Observed> {
    let processes = target_processes();
    let pids_for = |app: CallApp| -> Vec<u32> {
        processes
            .iter()
            .filter(|(_, exe)| {
                let stem = exe.trim().trim_end_matches(".exe").to_ascii_lowercase();
                stem.starts_with(app.prefix())
            })
            .map(|(pid, _)| *pid)
            .collect()
    };

    // WhatsApp: the call lives in its own window of the Store app.
    if settings.whatsapp {
        if let (Some(uia), Some(walker)) = (&collectors.uia, &collectors.walker) {
            let pids = pids_for(CallApp::WhatsApp);
            if !pids.is_empty() {
                for window in process_windows(&pids) {
                    if window.class != "WinUIDesktopWin32WindowClass" {
                        continue;
                    }
                    let title = window.title.to_ascii_lowercase();
                    let small = (300..=820).contains(&window.width)
                        && (300..=820).contains(&window.height);
                    // The ring window briefly says "WhatsApp for Windows" before
                    // its title becomes "Voice call", so a small window counts too.
                    let main_title = title.trim() == "whatsapp";
                    if !title.contains("call") && !(small && !main_title) {
                        continue;
                    }
                    if let Some(info) = unsafe { inspect_call_window(uia, walker, window.hwnd) } {
                        return Some(Observed {
                            app: CallApp::WhatsApp,
                            phase: info.phase,
                            hwnd: window.hwnd.0 as isize,
                            caller: info.caller,
                        });
                    }
                }
            }
        }
    }

    // Discord: buttons if UI Automation ever shows them, then audio sessions.
    if settings.discord {
        let pids = pids_for(CallApp::Discord);
        if pids.is_empty() {
            *discord_sound_since = None;
        } else {
            let windows = process_windows(&pids);
            if let (Some(uia), Some(walker)) = (&collectors.uia, &collectors.walker) {
                for window in &windows {
                    if !window.class.starts_with("Chrome_WidgetWin") {
                        continue;
                    }
                    if let Some(info) = unsafe { inspect_call_window(uia, walker, window.hwnd) } {
                        return Some(Observed {
                            app: CallApp::Discord,
                            phase: info.phase,
                            hwnd: window.hwnd.0 as isize,
                            caller: info.caller,
                        });
                    }
                }
            }

            let main_hwnd = windows
                .iter()
                .find(|window| window.class.starts_with("Chrome_WidgetWin_1"))
                .map(|window| window.hwnd.0 as isize)
                .unwrap_or(0);
            let active = |capture: bool| -> bool {
                collectors
                    .enumerator
                    .as_ref()
                    .map(|enumerator| {
                        audio_sessions(enumerator, capture)
                            .iter()
                            .any(|session| session.active && pids.contains(&session.pid))
                    })
                    .unwrap_or(false)
            };

            if active(true) {
                *discord_sound_since = None;
                return Some(Observed {
                    app: CallApp::Discord,
                    phase: CallPhase::InCall,
                    hwnd: main_hwnd,
                    caller: String::new(),
                });
            }
            if active(false) {
                let since = *discord_sound_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= DISCORD_RING_WAIT {
                    return Some(Observed {
                        app: CallApp::Discord,
                        phase: CallPhase::Ringing,
                        hwnd: main_hwnd,
                        caller: String::new(),
                    });
                }
            } else {
                *discord_sound_since = None;
            }
        }
    }

    None
}

/// Presses a button in the call window by its name.
unsafe fn invoke_call_button(hwnd: isize, names: &[&str]) -> bool {
    if hwnd == 0 {
        return false;
    }
    let uia: windows::core::Result<IUIAutomation> =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) };
    let Ok(uia) = uia else {
        return false;
    };
    let Ok(walker) = uia.ControlViewWalker() else {
        return false;
    };
    let root = match uia.ElementFromHandle(HWND(hwnd as *mut core::ffi::c_void)) {
        Ok(root) => root,
        Err(_) => return false,
    };

    let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
    queue.push_back((root, 0));
    let mut visited = 0usize;
    while let Some((element, depth)) = queue.pop_front() {
        visited += 1;
        if visited > CALL_MAX_NODES {
            break;
        }
        if depth > 0 {
            let control_type = element.CurrentControlType().map(|value| value.0).unwrap_or(0);
            let enabled = element
                .CurrentIsEnabled()
                .map(|value| value.as_bool())
                .unwrap_or(false);
            if control_type == 50000 && enabled {
                let name = element
                    .CurrentName()
                    .map(|value| value.to_string())
                    .unwrap_or_default();
                if names.contains(&name.trim().to_ascii_lowercase().as_str()) {
                    if let Ok(pattern) = element.GetCurrentPattern(UIA_InvokePatternId) {
                        if let Ok(invoke) = pattern.cast::<IUIAutomationInvokePattern>() {
                            if invoke.Invoke().is_ok() {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        if depth >= CALL_MAX_DEPTH {
            continue;
        }
        let Ok(mut child) = walker.GetFirstChildElement(&element) else {
            continue;
        };
        loop {
            queue.push_back((child.clone(), depth + 1));
            match walker.GetNextSiblingElement(&child) {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
    }
    false
}

/// Answers, declines or hangs up the call that is ringing or in progress.
/// Used by the `call_control` action.
pub fn control(command: &str) -> Result<String, String> {
    let command = command.trim().to_ascii_lowercase();
    let call = ACTIVE
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .ok_or_else(|| "No call is ringing or active".to_string())?;

    let names: &[&str] = match command.as_str() {
        "answer" | "accept" => &["accept call", "accept", "answer call", "answer"],
        "decline" | "reject" => &["decline call", "decline", "reject call", "reject"],
        "hangup" | "hang_up" | "hang up" | "end" => {
            if call.phase == CallPhase::Ringing {
                &["decline call", "decline", "reject call", "reject"]
            } else {
                &["end call", "hang up", "hangup", "leave call", "disconnect"]
            }
        }
        other => {
            return Err(format!(
                "\"{}\" is not a call command (use answer, decline or hangup)",
                other
            ))
        }
    };

    let pressed = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let pressed = invoke_call_button(call.hwnd, names);
        CoUninitialize();
        pressed
    };

    if pressed {
        let verb = match command.as_str() {
            "answer" | "accept" => "Answered",
            "decline" | "reject" => "Declined",
            _ if call.phase == CallPhase::Ringing => "Declined",
            _ => "Ended",
        };
        let line = format!("{} {} call", verb, call.app.label());
        crate::logging::info(format!("call control: {}", line));
        return Ok(line);
    }

    // Discord keeps its screen closed to UI Automation: send the keybind the
    // user set for this call button instead.
    if call.app == CallApp::Discord {
        let keys = discord_keys();
        let (binding, label) = match command.as_str() {
            "answer" | "accept" => (keys.answer, "Answered Discord call"),
            "decline" | "reject" => (keys.decline, "Declined Discord call"),
            _ if call.phase == CallPhase::Ringing => (keys.decline, "Declined Discord call"),
            _ => (keys.hangup, "Ended Discord call"),
        };
        let label = label.to_string();
        if binding.is_empty() {
            return Err(format!(
                "{}: set the Discord keybind for this button in Settings → Calls (and the same keys in Discord → Settings → Keybinds)",
                label
            ));
        }
        // Bring Discord to the front so its keybind fires, then give the
        // window the user was in its focus back.
        let line = crate::actions::press_discord_call_keys(&binding, &label)?;
        crate::logging::info(format!("call control: {}", line));
        return Ok(line);
    }

    // No readable button: bring the call window to the front so the button can
    // be pressed by hand.
    if call.hwnd != 0 {
        unsafe {
            let hwnd = HWND(call.hwnd as *mut core::ffi::c_void);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
    Err(format!(
        "Could not press the {} button in {} — the app window is now in front",
        command,
        call.app.label()
    ))
}

fn switch_profile(
    core: &Arc<AppCore>,
    keyboard: &Arc<KeyboardManager>,
    profile_id: &str,
    profile_name: &str,
    why: &str,
) {
    core.apply_profile_switch(profile_id);
    if let Err(error) = core.persist() {
        crate::logging::warn(format!("call mode: cannot persist switch: {}", error));
    }
    if let Err(error) = keyboard.reload() {
        crate::logging::warn(format!("call mode: cannot refresh shortcuts: {}", error));
    }
    crate::logging::info(format!(
        "call mode: {} -> {} ({})",
        why, profile_name, profile_id
    ));
    core.emit_state(&keyboard.status());
}

fn enter_call_profile(
    core: &Arc<AppCore>,
    keyboard: &Arc<KeyboardManager>,
    settings: &CallSettings,
    switched_from: &mut Option<String>,
) {
    if settings.profile_id.trim().is_empty() {
        return;
    }
    let config = core.config();
    let Some(profile) = config.profile(&settings.profile_id) else {
        return;
    };
    if config.active_profile_id == profile.id {
        return;
    }
    if switched_from.is_none() {
        *switched_from = Some(config.active_profile_id.clone());
    }
    let (id, name) = (profile.id.clone(), profile.name.clone());
    drop(config);
    switch_profile(core, keyboard, &id, &name, "switched to the Call profile");
}

fn target_monitor(choice: &str) -> Option<crate::apps::Monitor> {
    let choice = choice.trim();
    if choice.eq_ignore_ascii_case("none") || choice.eq_ignore_ascii_case("keep") {
        return None;
    }
    let list = crate::apps::monitors();
    if list.is_empty() {
        return None;
    }
    if choice.is_empty() || choice.eq_ignore_ascii_case("second") {
        return Some(if list.len() > 1 {
            list[1].clone()
        } else {
            list.iter()
                .find(|monitor| monitor.primary)
                .unwrap_or(&list[0])
                .clone()
        });
    }
    crate::apps::monitor_for(choice)
}

/// Moves the call window to the chosen monitor (full screen) after answering.
fn move_call_window(choice: &str, call: &Observed) {
    let Some(monitor) = target_monitor(choice) else {
        return;
    };
    if call.hwnd == 0 {
        return;
    }
    let hwnd = call.hwnd;
    let label = call.app.label();
    thread::spawn(move || {
        let window = HWND(hwnd as *mut core::ffi::c_void);
        match crate::apps::move_app_window(window, &monitor, "full") {
            Some(where_) => crate::logging::info(format!(
                "call mode: moved {} call window to {}",
                label, where_
            )),
            None => crate::logging::warn(format!(
                "call mode: could not move the {} call window",
                label
            )),
        }
    });
}

fn on_transition(
    core: &Arc<AppCore>,
    keyboard: &Arc<KeyboardManager>,
    settings: &CallSettings,
    from: Option<&Observed>,
    to: Option<&Observed>,
    switched_from: &mut Option<String>,
) {
    let Some(now) = to else {
        if let Some(previous) = switched_from.take() {
            if settings.go_back {
                let config = core.config();
                if let Some(profile) = config.profile(&previous) {
                    if config.active_profile_id != profile.id {
                        let (id, name) = (profile.id.clone(), profile.name.clone());
                        drop(config);
                        switch_profile(
                            core,
                            keyboard,
                            &id,
                            &name,
                            "call ended, back to the previous profile",
                        );
                    }
                }
            } else {
                crate::logging::info("call mode: staying on the Call profile");
            }
        }
        if let Some(before) = from {
            crate::logging::info(format!("call mode: {} call ended", before.app.label()));
        }
        return;
    };

    let caller = if now.caller.trim().is_empty() {
        String::new()
    } else {
        format!(" ({})", clean(&now.caller))
    };
    match now.phase {
        CallPhase::Ringing => {
            crate::logging::info(format!(
                "call mode: {} is ringing{}",
                now.app.label(),
                caller
            ));
            if settings.enabled {
                enter_call_profile(core, keyboard, settings, switched_from);
            }
        }
        CallPhase::InCall => {
            crate::logging::info(format!(
                "call mode: {} call in progress{}",
                now.app.label(),
                caller
            ));
            if from.is_none() && settings.enabled {
                enter_call_profile(core, keyboard, settings, switched_from);
            }
            if settings.enabled {
                move_call_window(&settings.move_monitor, now);
            }
        }
    }
}

fn run_watcher(core: Arc<AppCore>, keyboard: Arc<KeyboardManager>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let collectors = Collectors::new();
    if let Some(error) = &collectors.uia_error {
        crate::logging::warn(format!("call mode: UI Automation not available: {}", error));
    }
    if let Some(error) = &collectors.audio_error {
        crate::logging::warn(format!("call mode: audio sessions not available: {}", error));
    }

    let mut current: Option<Observed> = None;
    let mut candidate: Option<Option<(CallApp, CallPhase)>> = None;
    let mut candidate_ticks = 0u8;
    let mut discord_sound_since: Option<Instant> = None;
    let mut switched_from: Option<String> = None;

    loop {
        thread::sleep(WATCH_INTERVAL);
        let settings = core.call_settings();
        if let Ok(mut guard) = DISCORD_KEYS.lock() {
            *guard = Some(DiscordKeys {
                answer: settings.discord_answer.clone(),
                decline: settings.discord_decline.clone(),
                hangup: settings.discord_hangup.clone(),
            });
        }
        let observed = observe(&collectors, &settings, &mut discord_sound_since);
        let key = observed.as_ref().map(|call| (call.app, call.phase));
        let current_key = current.as_ref().map(|call| (call.app, call.phase));

        if key == current_key {
            candidate = None;
            candidate_ticks = 0;
            continue;
        }
        if candidate == Some(key) {
            candidate_ticks = candidate_ticks.saturating_add(1);
        } else {
            candidate = Some(key);
            candidate_ticks = 1;
        }
        if candidate_ticks < CONFIRM_TICKS {
            continue;
        }

        on_transition(
            &core,
            &keyboard,
            &settings,
            current.as_ref(),
            observed.as_ref(),
            &mut switched_from,
        );
        current = observed;
        candidate = None;
        candidate_ticks = 0;
        publish(current.as_ref());
    }
}

/// Starts the Call Mode watcher. It sleeps until a call shows up.
pub fn start_watcher(core: Arc<AppCore>, keyboard: Arc<KeyboardManager>) {
    let spawned = thread::Builder::new()
        .name("call-watch".to_string())
        .spawn(move || run_watcher(core, keyboard));
    if let Err(error) = spawned {
        crate::logging::warn(format!("call watcher thread failed: {}", error));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_settings_default_on_and_read_overrides() {
        let defaults = CallSettings::from_general(None);
        assert!(defaults.enabled);
        assert!(defaults.go_back);
        assert_eq!(defaults.move_monitor, "second");
        assert!(defaults.whatsapp && defaults.discord);
        assert!(defaults.profile_id.is_empty());

        let general = serde_json::json!({
            "callMode": false,
            "callProfileId": " p-call ",
            "callGoBack": false,
            "callMonitor": "none",
            "callDiscord": false
        });
        let custom = CallSettings::from_general(Some(&general));
        assert!(!custom.enabled);
        assert_eq!(custom.profile_id, "p-call");
        assert!(!custom.go_back);
        assert_eq!(custom.move_monitor, "none");
        assert!(custom.whatsapp);
        assert!(!custom.discord);
        assert!(custom.discord_answer.is_empty());

        let keys = serde_json::json!({
            "callDiscordAnswer": "Ctrl+Shift+A",
            "callDiscordDecline": "Ctrl+Shift+D",
            "callDiscordHangup": "Ctrl+Shift+H"
        });
        let with_keys = CallSettings::from_general(Some(&keys));
        assert_eq!(with_keys.discord_answer, "Ctrl+Shift+A");
        assert_eq!(with_keys.discord_decline, "Ctrl+Shift+D");
        assert_eq!(with_keys.discord_hangup, "Ctrl+Shift+H");
    }

    #[test]
    fn discord_without_keybinds_explains_what_to_set() {
        *ACTIVE.lock().unwrap() = Some(ActiveCall {
            app: CallApp::Discord,
            phase: CallPhase::Ringing,
            hwnd: 0,
            caller: String::new(),
        });
        *DISCORD_KEYS.lock().unwrap() = Some(DiscordKeys::default());
        let error = control("answer").unwrap_err();
        assert!(error.contains("Settings → Calls"), "unexpected: {}", error);
        let bad = crate::actions::press_discord_call_keys("Ctrl+Banana", "Answered Discord call");
        assert!(bad.is_err());
        *ACTIVE.lock().unwrap() = None;
        *DISCORD_KEYS.lock().unwrap() = None;
    }

    #[test]
    fn call_control_needs_a_command_and_a_call() {
        *ACTIVE.lock().unwrap() = None;
        assert!(control("answer").is_err());
        assert!(control("dance").is_err());
        assert_eq!(status().phase, "idle");
        assert!(status().app.is_none());
    }

    #[test]
    fn reported_call_state_shows_phase_app_and_caller() {
        *ACTIVE.lock().unwrap() = Some(ActiveCall {
            app: CallApp::WhatsApp,
            phase: CallPhase::Ringing,
            hwnd: 0,
            caller: "+212600000000 Friend".to_string(),
        });
        let state = status();
        assert_eq!(state.phase, "ringing");
        assert_eq!(state.app.as_deref(), Some("WhatsApp"));
        assert_eq!(state.caller.as_deref(), Some("+212600000000 Friend"));
        *ACTIVE.lock().unwrap() = None;
    }

    #[test]
    fn matching_whatsapp_and_discord_processes_only() {
        assert!(is_target_exe("WhatsApp.exe"));
        assert!(is_target_exe("Discord.exe"));
        assert!(is_target_exe("DiscordPTB.exe"));
        assert!(!is_target_exe("explorer.exe"));
        assert!(!is_target_exe(""));
    }

    #[test]
    fn names_common_control_types() {
        assert_eq!(control_type_name(50000), "Button");
        assert_eq!(control_type_name(50020), "Text");
        assert_eq!(control_type_name(59999), "Type59999");
    }

    #[test]
    fn control_lines_are_single_line_and_short() {
        let long = "a ".repeat(300);
        assert!(clean(&long).chars().count() <= MAX_LINE_CHARS + 1);
        assert_eq!(clean("Accept\ncall\tnow"), "Accept call now".replace('\t', " "));
    }
}
