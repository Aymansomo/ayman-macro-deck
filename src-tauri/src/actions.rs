//! ActionEngine — validates and executes button actions natively.
//!
//! No AutoHotkey is involved: applications are launched through the shell, audio
//! devices through SoundVolumeView (same tool the config already points at) and
//! system keys through `SendInput`.

use std::collections::HashMap;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command as StdCommand;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tauri::Emitter;
use windows::core::BOOL;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

use crate::models::{ButtonAction, MacroButton, Settings};
use crate::state::AppCore;

const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Upper bound for `delayAfter`, so a bad config cannot stall the worker.
pub const MAX_ACTION_DELAY_MS: u64 = 15_000;

pub const ACTION_TYPES: &[&str] = &[
    "open_application",
    "open_url",
    "switch_steam_account",
    "launch_steam_game",
    "launch_epic_game",
    "change_audio_device",
    "run_command",
    "run_ahk_script",
    "open_folder",
    "toggle_gaming_mode",
    "switch_profile",
    "keyboard_shortcut",
    "discord_mute",
    "discord_deafen",
    "discord_hotkey",
    "play_sound",
    "media_play_pause",
    "media_next",
    "media_previous",
    "media_stop",
    "media_app",
    "volume_up",
    "volume_down",
    "mute",
    "mic_mute",
    "move_window",
    "close_app",
    "stop_all_audio",
    "open_page",
    "lock_workstation",
    "sleep_pc",
    "sign_out",
    "restart_pc",
    "shutdown_pc",
    "show_desktop",
    "task_manager",
    "screenshot",
    "obs_clip",
    "obs_buffer_stop",
    "obs_record_start",
    "obs_record_stop",
    "empty_recycle_bin",
];

/// Actions that end the session, so one stray tap must not be enough.
pub fn requires_confirmation(action_type: &str) -> bool {
    matches!(action_type, "shutdown_pc" | "restart_pc")
}

/// How long a dangerous action stays armed after its first press.
pub const CONFIRM_WINDOW_SECS: u64 = 5;

fn action_label(action_type: &str) -> &'static str {
    match action_type {
        "shutdown_pc" => "Shut Down PC",
        "restart_pc" => "Restart PC",
        _ => "Action",
    }
}

/// What the deck tells the user after the first, harmless press.
pub fn confirmation_message(action_type: &str) -> String {
    format!(
        "{}: press again within {}s to confirm",
        action_label(action_type),
        CONFIRM_WINDOW_SECS
    )
}

/// Tells the deck window that a dangerous action is waiting for its second
/// press, so the window can show a countdown instead of only a result line.
fn emit_armed(app: &tauri::AppHandle, action_type: &str) {
    let _ = app.emit(
        "power-action-armed",
        serde_json::json!({
            "actionType": action_type,
            "label": action_label(action_type),
            "windowSecs": CONFIRM_WINDOW_SECS,
        }),
    );
}

/// Clears the banner once the second press actually ran the action.
pub fn emit_confirmed(app: &tauri::AppHandle, action_type: &str) {
    let _ = app.emit(
        "power-action-confirmed",
        serde_json::json!({
            "actionType": action_type,
            "label": action_label(action_type),
        }),
    );
}

fn armed_actions() -> &'static Mutex<HashMap<String, Instant>> {
    static ARMED: std::sync::OnceLock<Mutex<HashMap<String, Instant>>> = std::sync::OnceLock::new();
    ARMED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// True when a dangerous action may run now: the first press only arms it and
/// the next press inside the window confirms it.
pub fn confirm_dangerous(action_type: &str) -> bool {
    let window = Duration::from_secs(CONFIRM_WINDOW_SECS);
    let now = Instant::now();
    let Ok(mut armed) = armed_actions().lock() else {
        return false;
    };
    armed.retain(|_, started| now.duration_since(*started) <= window);
    match armed.remove(action_type) {
        Some(_) => true,
        None => {
            armed.insert(action_type.to_string(), now);
            false
        }
    }
}

/// Drops a pending confirmation, so the next press starts from scratch.
/// The deck's Cancel button calls this; returns true when something was armed.
pub fn disarm(action_type: &str) -> bool {
    let Ok(mut armed) = armed_actions().lock() else {
        return false;
    };
    armed.remove(action_type).is_some()
}

fn required_params(action_type: &str) -> &'static [&'static str] {
    match action_type {
        "open_application" => &["path"],
        "open_url" => &["url"],
        "switch_steam_account" => &["account"],
        "launch_steam_game" => &["appId"],
        "launch_epic_game" => &["uri"],
        "change_audio_device" => &["device"],
        "run_command" => &["command"],
        "run_ahk_script" => &["scriptPath"],
        "open_folder" => &["path"],
        "move_window" => &["target"],
        "close_app" => &["target"],
        "media_app" => &["target"],
        "switch_profile" => &["profile"],
        "keyboard_shortcut" => &["keys"],
        "discord_hotkey" => &["keys"],
        "play_sound" => &["path"],
        _ => &[],
    }
}

/// Structural check only (used when loading configs, including half-edited ones).
pub fn validate_type(action_type: &str) -> Result<(), String> {
    if ACTION_TYPES.contains(&action_type) {
        Ok(())
    } else {
        Err(format!("Unknown action type \"{}\"", action_type))
    }
}

/// Full check used before executing an action.
pub fn validate(action_type: &str, params: &Value) -> Result<(), String> {
    validate_type(action_type)?;

    // A key combination is checked as soon as it is filled in: the Discord
    // actions fall back to their own default when the field is left empty.
    if matches!(
        action_type,
        "keyboard_shortcut" | "discord_hotkey" | "discord_mute" | "discord_deafen"
    ) {
        let filled = params
            .as_object()
            .and_then(|object| object.get("keys"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|keys| !keys.is_empty());
        if let Some(keys) = filled {
            if parse_shortcut_keys(keys).is_none() {
                return Err(format!("\"{}\" is not a valid key combination", keys));
            }
        }
    }

    let required = required_params(action_type);
    if required.is_empty() {
        return Ok(());
    }

    let Some(object) = params.as_object() else {
        return Err(format!("Action \"{}\" needs parameters", action_type));
    };

    for key in required {
        let present = object
            .get(*key)
            .map(|value| match value {
                Value::String(text) => !text.trim().is_empty(),
                Value::Null => false,
                _ => true,
            })
            .unwrap_or(false);

        if !present {
            return Err(format!(
                "Action \"{}\" is missing \"{}\"",
                action_type, key
            ));
        }
    }

    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub enum Outcome {
    Done(String),
    ToggleGaming,
    SwitchProfile(String),
    /// Opens a deck page (folder); empty or `root` returns to the main page.
    OpenPage(String),
}

impl Outcome {
    pub fn message(&self) -> String {
        match self {
            Outcome::Done(message) => message.clone(),
            Outcome::ToggleGaming => "Toggled gaming mode".to_string(),
            Outcome::SwitchProfile(profile) => format!("Switched to {} profile", profile),
            Outcome::OpenPage(page) => format!("Opened page: {}", page),
        }
    }
}

/// Executes one action. State-changing actions are returned as an `Outcome` so
/// the caller (state manager) can apply them.
pub fn execute(action_type: &str, params: &Value) -> Result<Outcome, String> {
    match action_type {
        "open_application" => {
            let path = params["path"]
                .as_str()
                .ok_or("missing 'path' parameter")?;

            // The button may ask for the app to land on a monitor, full screen
            // or half: that path starts the app itself, waits for its window
            // and places it the way a profile's launch-on-activate app does.
            let placement = params
                .get("placement")
                .and_then(|value| value.as_str())
                .unwrap_or("keep")
                .trim()
                .to_string();
            if !placement.is_empty() && placement != "keep" {
                let monitor = params
                    .get("monitor")
                    .and_then(|value| value.as_str())
                    .unwrap_or("primary");
                let line = crate::apps::launch_and_place_async(path, monitor, &placement)?;
                return Ok(Outcome::Done(line));
            }

            open_path(path)?;
            Ok(Outcome::Done(format!("Opened: {}", path)))
        }

        "open_url" => {
            let url = params["url"].as_str().ok_or("missing 'url' parameter")?;
            open::that(url).map_err(|e| e.to_string())?;
            Ok(Outcome::Done(format!("Opened URL: {}", url)))
        }

        "switch_steam_account" => {
            let account = params["account"]
                .as_str()
                .ok_or("missing 'account' parameter")?;
            let shortcuts = params["shortcuts"].as_object();
            if let Some(shortcuts) = shortcuts {
                if let Some(path) = shortcuts.get(account).and_then(|v| v.as_str()) {
                    open_path(path)?;

                    // Ported from the old AHK engine: with waitUntilOpen the
                    // action blocks until Steam is running and loginusers.vdf
                    // marks this account as MostRecent, so a following
                    // "launch game" runs under the right profile.
                    let wait_secs = match &params["waitUntilOpen"] {
                        Value::Bool(true) => Some(120u64),
                        Value::Number(number) => number.as_u64().map(|n| n.min(300)),
                        Value::String(text) if matches!(text.as_str(), "true" | "1") => Some(120),
                        _ => None,
                    };
                    if let Some(seconds) = wait_secs {
                        let steam_exe = params["steamExecutable"]
                            .as_str()
                            .filter(|path| !path.trim().is_empty())
                            .unwrap_or(r"C:\Program Files (x86)\Steam\steam.exe");
                        wait_for_steam_account(account, steam_exe, seconds)?;
                    }

                    return Ok(Outcome::Done(format!("Switched Steam account: {}", account)));
                }
            }
            Err(format!(
                "Steam account shortcut not found for: {}",
                account
            ))
        }

        "launch_steam_game" => {
            let app_id = params["appId"]
                .as_str()
                .ok_or("missing 'appId' parameter")?;
            let uri = format!("steam://rungameid/{}", app_id);
            open::that(&uri).map_err(|e| e.to_string())?;
            Ok(Outcome::Done(format!("Launched Steam game: {}", app_id)))
        }

        "launch_epic_game" => {
            let uri = params["uri"].as_str().ok_or("missing 'uri' parameter")?;
            open::that(uri).map_err(|e| e.to_string())?;
            Ok(Outcome::Done("Launched Epic game".to_string()))
        }

        "change_audio_device" => {
            let device = params["device"]
                .as_str()
                .ok_or("missing 'device' parameter")?;
            let svv_path = params["soundVolumeViewPath"]
                .as_str()
                .ok_or("missing 'soundVolumeViewPath' parameter")?;
            for device_type in 0..=2 {
                let _ = StdCommand::new(svv_path)
                    .args(["/SetDefault", device, &device_type.to_string()])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn();
            }
            Ok(Outcome::Done(format!("Audio switched to: {}", device)))
        }

        "toggle_gaming_mode" => Ok(Outcome::ToggleGaming),

        "switch_profile" => {
            let profile = params["profile"]
                .as_str()
                .ok_or("missing 'profile' parameter")?;
            Ok(Outcome::SwitchProfile(profile.to_string()))
        }

        "open_folder" => {
            let path = params["path"].as_str().ok_or("missing 'path' parameter")?;
            open::that(path).map_err(|e| e.to_string())?;
            Ok(Outcome::Done(format!("Opened folder: {}", path)))
        }

        "run_command" => {
            let command = params["command"]
                .as_str()
                .ok_or("missing 'command' parameter")?;
            let args: Vec<String> = match &params["args"] {
                Value::Array(values) => values
                    .iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect(),
                Value::String(text) => text
                    .split(',')
                    .map(|a| a.trim().to_string())
                    .filter(|a| !a.is_empty())
                    .collect(),
                _ => vec![],
            };
            StdCommand::new(command)
                .args(&args)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| e.to_string())?;
            Ok(Outcome::Done(format!("Ran command: {}", command)))
        }

        "run_ahk_script" => {
            let script_path = params["scriptPath"]
                .as_str()
                .ok_or("missing 'scriptPath' parameter")?;
            let ahk_exe = params["ahkExecutable"]
                .as_str()
                .unwrap_or("AutoHotkey.exe");
            StdCommand::new(ahk_exe)
                .arg(script_path)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| e.to_string())?;
            Ok(Outcome::Done(format!("Ran script: {}", script_path)))
        }

        "keyboard_shortcut" => {
            let keys = params["keys"].as_str().ok_or("missing 'keys' parameter")?;
            let virtual_keys = parse_shortcut_keys(keys)
                .ok_or_else(|| format!("\"{}\" is not a valid key combination", keys))?;
            press_keys(&virtual_keys)?;
            Ok(Outcome::Done(format!("Sent shortcut: {}", keys)))
        }

        // Discord has no public API for voice state, so the deck sends the key
        // combination the user bound in Discord -> Settings -> Keybinds. Those
        // keybinds work while Discord sits in the background.
        "discord_mute" => send_discord_keys(params, "Ctrl+Shift+M", "Discord mute"),
        "discord_deafen" => send_discord_keys(params, "Ctrl+Shift+D", "Discord headset"),
        "discord_hotkey" => send_discord_keys(params, "", "Discord hotkey"),

        // Window of an app that is already open: raise it, or put it on a
        // monitor (full screen or one half) with the same rectangles a
        // profile's launch-on-activate apps use.
        "move_window" => {
            let target = params["target"]
                .as_str()
                .ok_or("missing 'target' parameter")?
                .trim()
                .to_string();
            let placement = params
                .get("placement")
                .and_then(|value| value.as_str())
                .unwrap_or("keep")
                .trim()
                .to_string();
            let monitor_reference = params
                .get("monitor")
                .and_then(|value| value.as_str())
                .unwrap_or("primary");

            let hwnd = crate::apps::window_for_target(&target).ok_or_else(|| {
                format!("\"{}\": window not found — is it open?", target)
            })?;

            let moved = if placement.is_empty() || placement == "keep" {
                None
            } else {
                let monitor = crate::apps::monitor_for(monitor_reference).ok_or_else(|| {
                    format!(
                        "Monitor \"{}\" not found — is it connected?",
                        monitor_reference.trim()
                    )
                })?;
                Some(
                    crate::apps::move_app_window(hwnd, &monitor, &placement)
                        .ok_or_else(|| format!("\"{}\" is not a valid placement", placement))?,
                )
            };
            let raised = bring_to_front(hwnd);

            Ok(Outcome::Done(match moved {
                Some(where_) => format!("Moved {} to {}", target, where_),
                None => format!(
                    "Focused {}{}",
                    target,
                    if raised {
                        ""
                    } else {
                        " (Windows refused to raise it)"
                    }
                ),
            }))
        }

        "close_app" => {
            let target = params["target"]
                .as_str()
                .ok_or("missing 'target' parameter")?
                .trim();
            if target.contains('\\') || target.contains('/') {
                return Err("Use the executable name (e.g. Discord.exe), not a path".to_string());
            }
            let exe = if target.to_ascii_lowercase().ends_with(".exe") {
                target.to_string()
            } else {
                format!("{}.exe", target)
            };
            if !crate::apps::is_running(&exe) {
                return Ok(Outcome::Done(format!("{} is not running", exe)));
            }

            let force = params
                .get("force")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            let mut command = StdCommand::new("taskkill");
            command.args(["/IM", &exe]);
            if force {
                command.arg("/F");
            }
            let output = command
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|error| error.to_string())?;

            if output.status.success() {
                return Ok(Outcome::Done(if force {
                    format!("Force-closed {}", exe)
                } else {
                    format!("Closed {}", exe)
                }));
            }

            let message = String::from_utf8_lossy(&output.stdout).trim().to_string();
            Err(if message.is_empty() {
                format!("Windows refused to close {} — try Force kill", exe)
            } else {
                format!("Could not close {}: {}", exe, message)
            })
        }

        "play_sound" => {
            let path = params["path"].as_str().ok_or("missing 'path' parameter")?;
            play_sound(path)?;
            let name = Path::new(path.trim())
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(path);
            Ok(Outcome::Done(format!("Played sound: {}", name)))
        }

        "volume_up" => {
            send_media_key(windows::Win32::UI::Input::KeyboardAndMouse::VK_VOLUME_UP);
            Ok(Outcome::Done("Volume up".to_string()))
        }

        "volume_down" => {
            send_media_key(windows::Win32::UI::Input::KeyboardAndMouse::VK_VOLUME_DOWN);
            Ok(Outcome::Done("Volume down".to_string()))
        }

        "mute" => {
            send_media_key(windows::Win32::UI::Input::KeyboardAndMouse::VK_VOLUME_MUTE);
            Ok(Outcome::Done("Mute toggled".to_string()))
        }

        // The capture device's own switch, so one key silences the microphone in
        // every app at once (Discord, the game's voice chat, a browser).
        "mic_mute" => {
            let muted = crate::mic::toggle_muted()?;
            Ok(Outcome::Done(if muted {
                "Microphone muted".to_string()
            } else {
                "Microphone unmuted".to_string()
            }))
        }

        // Media keys are handled by whichever player owns the media session
        // (Spotify, a browser, Windows Media Player…), so they control music
        // without the app knowing anything about the player.
        "media_play_pause" => {
            send_media_key(windows::Win32::UI::Input::KeyboardAndMouse::VK_MEDIA_PLAY_PAUSE);
            Ok(Outcome::Done("Play/Pause sent".to_string()))
        }

        "media_next" => {
            send_media_key(windows::Win32::UI::Input::KeyboardAndMouse::VK_MEDIA_NEXT_TRACK);
            Ok(Outcome::Done("Skipped to next track".to_string()))
        }

        "media_previous" => {
            send_media_key(windows::Win32::UI::Input::KeyboardAndMouse::VK_MEDIA_PREV_TRACK);
            Ok(Outcome::Done("Went to previous track".to_string()))
        }

        "media_stop" => {
            send_media_key(windows::Win32::UI::Input::KeyboardAndMouse::VK_MEDIA_STOP);
            Ok(Outcome::Done("Music stopped".to_string()))
        }

        // Same idea, but aimed at one app: the Windows media session owned by
        // this app alone is asked to play / pause / skip, so a browser or a
        // game's music keeps playing.
        "media_app" => {
            let target = params["target"]
                .as_str()
                .ok_or("missing 'target' parameter")?;
            let command = params
                .get("command")
                .and_then(|value| value.as_str())
                .unwrap_or("toggle");
            let line = crate::mediasessions::control(target, command)?;
            Ok(Outcome::Done(line))
        }

        // Stops everything this deck is playing *and* asks the media session to
        // stop, so one key silences music and sound effects.
        "stop_all_audio" => {
            let stopped = stop_played_sounds();
            send_media_key(windows::Win32::UI::Input::KeyboardAndMouse::VK_MEDIA_STOP);
            Ok(Outcome::Done(format!(
                "Stopped {} sound{} and music",
                stopped,
                if stopped == 1 { "" } else { "s" }
            )))
        }

        "open_page" => {
            let page = params
                .get("page")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            Ok(Outcome::OpenPage(page))
        }

        "lock_workstation" => {
            spawn_hidden("rundll32.exe", &["user32.dll,LockWorkStation"])?;
            Ok(Outcome::Done("Workstation locked".to_string()))
        }

        "sleep_pc" => {
            spawn_hidden("rundll32.exe", &["powrprof.dll,SetSuspendState", "0,1,0"])?;
            Ok(Outcome::Done("Going to sleep".to_string()))
        }

        "sign_out" => {
            spawn_hidden("shutdown.exe", &["/l"])?;
            Ok(Outcome::Done("Signing out".to_string()))
        }

        "restart_pc" => {
            spawn_hidden("shutdown.exe", &["/r", "/t", "0"])?;
            Ok(Outcome::Done("Restarting".to_string()))
        }

        "shutdown_pc" => {
            spawn_hidden("shutdown.exe", &["/s", "/t", "0"])?;
            Ok(Outcome::Done("Shutting down".to_string()))
        }

        "show_desktop" => {
            press_keys(&[0x5B, 0x44])?;
            Ok(Outcome::Done("Showing the desktop".to_string()))
        }

        "task_manager" => {
            spawn_hidden("taskmgr.exe", &[])?;
            Ok(Outcome::Done("Task Manager opened".to_string()))
        }

        "screenshot" => {
            let path = take_screenshot()?;
            Ok(Outcome::Done(format!("Screenshot saved: {}", path)))
        }

        // OBS keeps the last N seconds of gameplay in its replay buffer; saving
        // it writes a clip. The app is started first when it is not running.
        "obs_clip" => {
            let seconds = params
                .get("seconds")
                .and_then(|value| {
                    value
                        .as_u64()
                        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
                })
                .unwrap_or(30);
            let line = crate::obs::save_clip(seconds)?;
            Ok(Outcome::Done(line))
        }

        "obs_buffer_stop" => {
            let line = crate::obs::stop_replay_buffer()?;
            Ok(Outcome::Done(line))
        }

        "obs_record_start" => {
            let line = crate::obs::start_recording()?;
            Ok(Outcome::Done(line))
        }

        "obs_record_stop" => {
            let line = crate::obs::stop_recording()?;
            Ok(Outcome::Done(line))
        }

        "empty_recycle_bin" => {
            spawn_hidden_powershell("Clear-RecycleBin -Force -ErrorAction SilentlyContinue")?;
            Ok(Outcome::Done("Recycle Bin emptied".to_string()))
        }

        other => Err(format!("Unknown action type: {}", other)),
    }
}

/// Plays an audio file in the background so the next chained action can run
/// immediately. WAV, MP3, M4A and WMA are played by the Windows MediaPlayer
/// object that ships with Windows, so nothing extra has to be installed.
fn play_sound(path: &str) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("missing sound file".to_string());
    }
    if !Path::new(trimmed).is_file() {
        return Err(format!("sound file not found: {}", trimmed));
    }

    let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore
$player = New-Object System.Windows.Media.MediaPlayer
$player.Open([uri]$env:AYMAN_DECK_SOUND)
$waited = 0
while (-not $player.NaturalDuration.HasTimeSpan -and $waited -lt 5000) {
  Start-Sleep -Milliseconds 50
  $waited += 50
}
$player.Play()
$length = if ($player.NaturalDuration.HasTimeSpan) { $player.NaturalDuration.TimeSpan.TotalMilliseconds } else { 5000 }
if ($length -gt 600000) { $length = 600000 }
Start-Sleep -Milliseconds ([int]$length + 200)
$player.Close()
"#;

    let child = StdCommand::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .env("AYMAN_DECK_SOUND", trimmed)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|error| format!("cannot start audio playback: {}", error))?;

    // Remembered so "stop all audio" can cut this sound off immediately
    // instead of waiting for it to play out.
    if let Ok(mut players) = played_sounds().lock() {
        players.retain(|pid| *pid != child.id());
        players.push(child.id());
    }
    Ok(())
}

static PLAYED_SOUNDS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

fn played_sounds() -> &'static std::sync::Mutex<Vec<u32>> {
    &PLAYED_SOUNDS
}

/// Kills every sound player this deck started; returns how many were running.
fn stop_played_sounds() -> usize {
    let Ok(mut players) = played_sounds().lock() else {
        return 0;
    };
    let mut stopped = 0;
    for pid in players.drain(..) {
        if StdCommand::new("taskkill.exe")
            .args(["/PID", &pid.to_string(), "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .is_ok()
        {
            stopped += 1;
        }
    }
    stopped
}

fn spawn_hidden(program: &str, args: &[&str]) -> Result<(), String> {
    StdCommand::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("cannot run {}: {}", program, error))
}

fn spawn_hidden_powershell(script: &str) -> Result<(), String> {
    StdCommand::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("cannot run PowerShell: {}", error))
}

/// Captures every monitor to `Pictures` and returns the saved file path.
fn take_screenshot() -> Result<String, String> {
    let script = r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
$bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
$graphics.CopyFromScreen($bounds.Left, $bounds.Top, 0, 0, $bitmap.Size)
$folder = [Environment]::GetFolderPath('MyPictures')
$name = 'Screenshot ' + (Get-Date -Format 'yyyy-MM-dd HH.mm.ss') + '.png'
$path = Join-Path $folder $name
$bitmap.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
$graphics.Dispose()
$bitmap.Dispose()
Write-Output $path
"#;

    let output = StdCommand::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| format!("cannot take a screenshot: {}", error))?;

    if !output.status.success() {
        return Err(String::from_utf16_lossy(
            &output
                .stderr
                .chunks(2)
                .map(|pair| u16::from_le_bytes([pair[0], *pair.get(1).unwrap_or(&0)]))
                .collect::<Vec<u16>>(),
        )
        .trim()
        .to_string());
    }

    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(path)
}

fn open_path(path: &str) -> Result<(), String> {
    // Configs use `explorer.exe shell:AppsFolder\...` for UWP apps, which has to
    // be passed as a command with an argument rather than to ShellExecute.
    let trimmed = path.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("explorer.exe ")
        .map(|_| &trimmed["explorer.exe ".len()..])
    {
        StdCommand::new("explorer.exe")
            .arg(rest)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }

    open::that(trimmed).map_err(|e| e.to_string())
}

/// True when Steam.exe is currently running.
fn steam_is_running() -> bool {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snapshot, &mut entry).is_ok();
        let mut found = false;
        while ok {
            let name = String::from_utf16_lossy(&entry.szExeFile)
                .trim_end_matches('\0')
                .to_ascii_lowercase();
            if name == "steam.exe" {
                found = true;
                break;
            }
            ok = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

/// Reads the quoted value following `"<key>"` in a VDF fragment.
fn quoted_value_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let marker = format!("\"{}\"", key);
    let pos = text.find(&marker)?;
    let rest = text[pos + marker.len()..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(&rest[..end])
}

/// True when `loginusers.vdf` marks `account` as the most recent user.
fn steam_account_active(vdf_text: &str, account: &str) -> bool {
    let mut offset = 0usize;
    while let Some(relative) = vdf_text[offset..].find("\"AccountName\"") {
        let start = offset + relative;
        let block = &vdf_text[start..];
        let block_end = block.find('}').unwrap_or(block.len());
        let block = &block[..block_end];
        let name = quoted_value_after(block, "AccountName").unwrap_or("");
        let most_recent = quoted_value_after(block, "MostRecent").unwrap_or("") == "1";
        if most_recent && name.eq_ignore_ascii_case(account) {
            return true;
        }
        offset = start + "AccountName".len() + 1;
    }
    false
}

/// Polls Steam + `loginusers.vdf` until the target account is actually open.
fn wait_for_steam_account(account: &str, steam_executable: &str, timeout_secs: u64) -> Result<(), String> {
    let Some(steam_dir) = Path::new(steam_executable).parent() else {
        return Err(format!("invalid Steam executable path: {}", steam_executable));
    };
    let vdf_path = steam_dir.join("config").join("loginusers.vdf");

    for _ in 0..timeout_secs {
        let ready = steam_is_running()
            && fs::read_to_string(&vdf_path)
                .map(|text| steam_account_active(&text, account))
                .unwrap_or(false);
        if ready {
            return Ok(());
        }
        thread::sleep(Duration::from_secs(1));
    }
    Err(format!("Steam account switch timed out: {}", account))
}

/// Fills parameters the editor leaves implicit (paths and shortcuts that live in
/// `settings`) so a button works without duplicating them per action.
pub fn enrich_params(settings: &Settings, action: &ButtonAction) -> Value {
    let mut params = Value::Object(action.params.clone());

    if let Some(object) = params.as_object_mut() {
        match action.action_type.as_str() {
            "change_audio_device" => {
                let empty = object
                    .get("soundVolumeViewPath")
                    .and_then(|v| v.as_str())
                    .map(|v| v.trim().is_empty())
                    .unwrap_or(true);
                if empty {
                    let configured = settings
                        .extra
                        .get("audio")
                        .and_then(|a| a.get("soundVolumeViewPath"))
                        .and_then(|v| v.as_str())
                        .map(|v| v.trim().to_string())
                        .filter(|v| !v.is_empty());
                    object.insert(
                        "soundVolumeViewPath".into(),
                        Value::String(
                            configured.unwrap_or_else(|| "SoundVolumeView.exe".to_string()),
                        ),
                    );
                }
            }
            "switch_steam_account" => {
                if !object.contains_key("shortcuts") {
                    if let Some(shortcuts) = settings
                        .extra
                        .get("steam")
                        .and_then(|s| s.get("profileShortcuts"))
                    {
                        object.insert("shortcuts".into(), shortcuts.clone());
                    }
                }
                if !object.contains_key("steamExecutable") {
                    if let Some(path) = settings
                        .extra
                        .get("steam")
                        .and_then(|s| s.get("steamExecutable"))
                        .and_then(|v| v.as_str())
                        .filter(|path| !path.trim().is_empty())
                    {
                        object.insert("steamExecutable".into(), Value::String(path.to_string()));
                    }
                }
            }
            "run_ahk_script" => {
                if settings.keyboard.ahk_executable_path.trim().is_empty() {
                    object.remove("ahkExecutable");
                } else {
                    object.insert(
                        "ahkExecutable".into(),
                        Value::String(settings.keyboard.ahk_executable_path.clone()),
                    );
                }
            }
            _ => {}
        }
    }

    params
}

/// True for buttons that change the mode/profile. These stay reachable from
/// every profile, so a keypad key can always jump to another profile; gaming
/// mode is otherwise sticky and is never dropped by an ordinary button.
pub fn is_mode_action(button: &MacroButton) -> bool {
    button
        .actions
        .iter()
        .any(|a| a.action_type == "toggle_gaming_mode" || a.action_type == "switch_profile")
}

/// Extra context about how a button was pressed.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunContext {
    /// The key was held for its long-press action set. A deliberate hold counts
    /// as the confirmation a dangerous action needs.
    pub held: bool,
}

impl RunContext {
    pub fn tap() -> Self {
        Self::default()
    }

    pub fn hold() -> Self {
        Self { held: true }
    }
}

/// Runs a button: its normal actions, or - for a toggle button - the action set
/// for the state it is entering. The state is remembered until the app exits.
pub fn run_button(core: &AppCore, button: &MacroButton) -> Vec<String> {
    run_button_with(core, button, RunContext::tap())
}

pub fn run_button_with(core: &AppCore, button: &MacroButton, context: RunContext) -> Vec<String> {
    if context.held && !button.long_press_actions.is_empty() {
        // A hold runs its own set and leaves the tap toggle untouched.
        return run_actions_with(core, &button.long_press_actions, context);
    }

    let actions = press_actions(core, button);
    run_actions_with(core, &actions, context)
}

/// The action set a short press runs. For a toggle button this alternates
/// between `actions` (first press) and `alternate_actions` (the 2nd state).
/// Every entry point - keypad, hook, phone remote, global hotkey - asks here,
/// so the second state always answers instead of only the Tap set.
pub fn press_actions(core: &AppCore, button: &MacroButton) -> Vec<ButtonAction> {
    if button.toggle && !button.alternate_actions.is_empty() {
        return if core.toggle_state(&button.id) {
            button.alternate_actions.clone()
        } else {
            button.actions.clone()
        };
    }
    button.actions.clone()
}

/// Runs every action of a button in order, applying state changes through `core`.
pub fn run_actions(core: &AppCore, actions: &[ButtonAction]) -> Vec<String> {
    run_actions_with(core, actions, RunContext::tap())
}

pub fn run_actions_with(
    core: &AppCore,
    actions: &[ButtonAction],
    context: RunContext,
) -> Vec<String> {
    let settings = core.settings();
    let mut results = Vec::new();

    for action in actions {
        let params = enrich_params(&settings, action);

        if requires_confirmation(&action.action_type) && !context.held {
            if confirm_dangerous(&action.action_type) {
                emit_confirmed(core.app(), &action.action_type);
            } else {
                let message = confirmation_message(&action.action_type);
                crate::logging::warn(format!("action armed: {}", message));
                emit_armed(core.app(), &action.action_type);
                results.push(message);
                continue;
            }
        }

        if let Err(error) = validate(&action.action_type, &params) {
            crate::logging::warn(format!("action skipped: {}", error));
            results.push(error);
            continue;
        }

        match execute(&action.action_type, &params) {
            Ok(Outcome::Done(message)) => {
                crate::logging::info(format!("action {}: {}", action.action_type, message));
                results.push(message);
            }
            Ok(Outcome::ToggleGaming) => {
                let gaming = !core.gaming();
                core.set_gaming(gaming);
                results.push(if gaming {
                    "Gaming mode ON".to_string()
                } else {
                    "Gaming mode OFF".to_string()
                });
            }
            Ok(Outcome::SwitchProfile(profile)) => {
                core.apply_profile_switch(&profile);
                if let Err(error) = core.persist() {
                    crate::logging::warn(format!("could not persist profile switch: {}", error));
                }
                results.push(format!("Switched to {} profile", profile));
            }
            Ok(Outcome::OpenPage(page)) => match core.open_page(&page) {
                Some(name) => results.push(format!("Page: {}", name)),
                None => results.push("Page not found".to_string()),
            },
            Err(error) => {
                crate::logging::error(format!("action {} failed: {}", action.action_type, error));
                results.push(format!("{}: {}", action.action_type, error));
            }
        }

        if let Some(delay) = action.delay_after {
            if delay > 0 {
                thread::sleep(Duration::from_millis(delay.min(MAX_ACTION_DELAY_MS)));
            }
        }
    }

    results
}

fn parse_shortcut_keys(keys: &str) -> Option<Vec<u16>> {
    let names: Vec<String> = keys
        .split('+')
        .map(|k| k.trim().to_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    if names.is_empty() {
        return None;
    }
    names.iter().map(|name| key_name_to_vk(name)).collect()
}

/// How long a key stays down before it is released. A zero-length synthetic
/// press is invisible to applications that poll the keyboard (Discord, games),
/// so the hold time is what makes the combination register at all.
const KEY_HOLD_MS: u64 = 60;
/// Gap between the keys of a combination, like a real keyboard.
const KEY_GAP_MS: u64 = 20;

/// Hardware scan code of a virtual key. Discord and most native input hooks
/// work on scan codes, not virtual keys, so the injected event has to carry one
/// to look like a real key press.
fn scan_code_of(vk: u16) -> u16 {
    use windows::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, MAPVK_VK_TO_VSC};
    unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 }
}

fn is_extended_key(vk: u16) -> bool {
    matches!(vk, 0x21..=0x2E | 0x5B | 0x5C | 0x6F | 0xA3 | 0xA5)
}

fn make_scan_input(
    scan: u16,
    extended: bool,
    key_up: bool,
) -> windows::Win32::UI::Input::KeyboardAndMouse::INPUT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
        KEYEVENTF_SCANCODE, VIRTUAL_KEY,
    };

    let mut flags = KEYEVENTF_SCANCODE;
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }

    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

/// Sends one key down or up and reports a blocked press instead of pretending
/// it worked (SendInput returns 0 when Windows refuses the input).
fn send_key_once(vk: u16, key_up: bool) -> Result<(), String> {
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT};

    let scan = scan_code_of(vk);
    let extended = is_extended_key(vk);
    let input = if scan != 0 {
        make_scan_input(scan, extended, key_up)
    } else {
        make_key_input(vk, key_up)
    };
    let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        let error = unsafe { GetLastError() };
        return Err(format!("Windows blocked the key press (error {})", error.0));
    }
    Ok(())
}

/// Presses a key combination the way a real keyboard does: the keys go down one
/// at a time, stay held briefly, then come up in reverse order.
fn press_keys(virtual_keys: &[u16]) -> Result<(), String> {
    if virtual_keys.is_empty() {
        return Err("no keys to press".to_string());
    }

    for (index, &vk) in virtual_keys.iter().enumerate() {
        send_key_once(vk, false)?;
        if index + 1 < virtual_keys.len() {
            thread::sleep(Duration::from_millis(KEY_GAP_MS));
        }
    }
    thread::sleep(Duration::from_millis(KEY_HOLD_MS));
    for &vk in virtual_keys.iter().rev() {
        send_key_once(vk, true)?;
        thread::sleep(Duration::from_millis(KEY_GAP_MS));
    }
    Ok(())
}

/// Executable file name of a process, e.g. `Discord.exe`, so Discord's own
/// window can be told apart from the windows of every other app.
fn process_exe_name(process_id: u32) -> Option<String> {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut name = None;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                if entry.th32ProcessID == process_id {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|unit| *unit == 0)
                        .unwrap_or(entry.szExeFile.len());
                    name = Some(String::from_utf16_lossy(&entry.szExeFile[..end]));
                    break;
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
        name
    }
}

struct DiscordWindowSearch {
    found: Option<HWND>,
}

unsafe extern "system" fn collect_discord_window(hwnd: HWND, data: LPARAM) -> BOOL {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
    };

    let search = &mut *(data.0 as *mut DiscordWindowSearch);
    if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) <= 0 {
        return BOOL(1);
    }
    // Dialogs and popups carry an owner; only the main window counts.
    if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
        if !owner.0.is_null() {
            return BOOL(1);
        }
    }

    let mut process_id = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut process_id as *mut u32));
    if process_id != 0
        && process_exe_name(process_id)
            .map(|name| name.eq_ignore_ascii_case("discord.exe"))
            .unwrap_or(false)
    {
        search.found = Some(hwnd);
        return BOOL(0);
    }

    BOOL(1)
}

/// Discord's visible main window, if the app is running with a window open.
fn discord_window() -> Option<HWND> {
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;

    let mut search = DiscordWindowSearch { found: None };
    unsafe {
        let _ = EnumWindows(
            Some(collect_discord_window),
            LPARAM(&mut search as *mut _ as isize),
        );
    }
    search.found
}

/// Puts a window in front. Windows only lets the foreground process change the
/// foreground window, so the deck briefly joins the current foreground thread's
/// input queue when the plain call is refused.
fn bring_to_front(hwnd: HWND) -> bool {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SetForegroundWindow, ShowWindow,
        SW_RESTORE,
    };

    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            return true;
        }

        let foreground = GetForegroundWindow();
        let target = GetWindowThreadProcessId(foreground, None);
        let current = GetCurrentThreadId();
        if target == 0 || target == current {
            return false;
        }
        let attached = AttachThreadInput(current, target, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(current, target, false);
        }
        GetForegroundWindow() == hwnd
    }
}

/// Whether the deck had to activate Discord for this press, and the window to
/// give the user back afterwards.
struct ActivatedDiscord {
    previous: Option<HWND>,
}

impl ActivatedDiscord {
    fn activate() -> Self {
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        let Some(discord) = discord_window() else {
            return Self { previous: None };
        };
        let previous = unsafe { GetForegroundWindow() };
        if previous == discord || !bring_to_front(discord) {
            return Self { previous: None };
        }
        // Discord needs a moment to treat itself as the active window.
        thread::sleep(Duration::from_millis(120));
        Self {
            previous: Some(previous),
        }
    }

    fn active(&self) -> bool {
        self.previous.is_some()
    }

    /// Gives the window the user was working in back to them.
    fn release(&self) {
        if let Some(previous) = self.previous {
            if !previous.0.is_null() {
                thread::sleep(Duration::from_millis(120));
                if !bring_to_front(previous) {
                    crate::logging::warn(
                        "discord action: could not return focus to the previous window",
                    );
                }
            }
        }
    }
}

/// Sends the keybind Discord listens for. An empty `keys` falls back to the
/// action's own default combination; `discord_hotkey` has none and must be set.
fn send_discord_keys(params: &Value, default: &str, label: &str) -> Result<Outcome, String> {
    let activated = ActivatedDiscord::activate();
    let result = press_discord_keys(params, default, label);
    let brought_front = activated.active();
    activated.release();
    let outcome = result?;
    if !brought_front {
        return Ok(outcome);
    }
    Ok(Outcome::Done(format!(
        "{} (Discord brought to front)",
        outcome.message()
    )))
}

fn press_discord_keys(params: &Value, default: &str, label: &str) -> Result<Outcome, String> {
    let keys = params
        .get("keys")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|keys| !keys.is_empty())
        .unwrap_or(default);
    if keys.is_empty() {
        return Err(format!("{} needs a key combination", label));
    }
    let virtual_keys = parse_shortcut_keys(keys)
        .ok_or_else(|| format!("\"{}\" is not a valid key combination", keys))?;
    press_keys(&virtual_keys).map_err(|error| format!("{}: {}", label, error))?;
    Ok(Outcome::Done(format!("{}: sent {}", label, keys)))
}

fn send_media_key(vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
        SendInput,
    };

    unsafe {
        let down = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: KEYEVENTF_EXTENDEDKEY,
                    ..Default::default()
                },
            },
        };
        let up = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        };
        let _ = SendInput(&[down, up], std::mem::size_of::<INPUT>() as i32);
    }
}

fn make_key_input(
    vk: u16,
    key_up: bool,
) -> windows::Win32::UI::Input::KeyboardAndMouse::INPUT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
        VIRTUAL_KEY,
    };

    let extended = matches!(vk, 0x21..=0x2E | 0x5B | 0x5C | 0x6F | 0xA3 | 0xA5);
    let mut flags = if extended {
        KEYEVENTF_EXTENDEDKEY
    } else {
        Default::default()
    };
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }

    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

pub(crate) fn key_name_to_vk(name: &str) -> Option<u16> {
    let named = match name {
        "ctrl" | "control" => Some(0x11),
        "alt" | "menu" => Some(0x12),
        "shift" => Some(0x10),
        "win" | "super" | "meta" => Some(0x5B),
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "esc" | "escape" => Some(0x1B),
        "space" | " " => Some(0x20),
        "backspace" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" | "ins" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "up" | "arrowup" => Some(0x26),
        "down" | "arrowdown" => Some(0x28),
        "left" | "arrowleft" => Some(0x25),
        "right" | "arrowright" => Some(0x27),
        "printscreen" | "prtsc" => Some(0x2C),
        "capslock" => Some(0x14),
        "numlock" => Some(0x90),
        "scrolllock" => Some(0x91),
        _ => None,
    };
    if named.is_some() {
        return named;
    }

    if let Some(rest) = name.strip_prefix('f') {
        if let Ok(number) = rest.parse::<u16>() {
            if (1..=24).contains(&number) {
                return Some(0x6F + number);
            }
        }
    }

    let bytes = name.as_bytes();
    if bytes.len() == 1 {
        let ch = bytes[0];
        if ch.is_ascii_lowercase() {
            return Some(ch.to_ascii_uppercase() as u16);
        }
        if ch.is_ascii_digit() {
            return Some(ch as u16);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn power_actions_need_a_second_press() {
        assert!(requires_confirmation("shutdown_pc"));
        assert!(requires_confirmation("restart_pc"));
        // Every other system action stays a single press.
        for action in [
            "sleep_pc",
            "lock_workstation",
            "sign_out",
            "show_desktop",
            "task_manager",
            "screenshot",
            "empty_recycle_bin",
            "stop_all_audio",
        ] {
            assert!(!requires_confirmation(action), "{} should stay one press", action);
        }
        assert!(confirmation_message("shutdown_pc").contains("press again"));
    }

    #[test]
    fn dangerous_action_arms_then_confirms() {
        // First press only arms, the next one inside the window runs it, and
        // the state does not linger after that.
        assert!(!confirm_dangerous("restart_pc"));
        assert!(confirm_dangerous("restart_pc"));
        assert!(!confirm_dangerous("restart_pc"));
    }

    #[test]
    fn armed_action_can_be_cancelled() {
        // Cancel really disarms: after it, the next press only arms again.
        assert!(!confirm_dangerous("shutdown_pc"));
        assert!(disarm("shutdown_pc"));
        assert!(!disarm("shutdown_pc"));
        assert!(!confirm_dangerous("shutdown_pc"));
        assert!(confirm_dangerous("shutdown_pc"));
    }

    #[test]
    fn validates_required_parameters() {
        assert!(validate("open_url", &json!({"url": "https://x"} )).is_ok());
        assert!(validate("open_url", &json!({"url": "   "})).is_err());
        assert!(validate("open_url", &json!({})).is_err());
        assert!(validate("toggle_gaming_mode", &json!({})).is_ok());
        assert!(validate("nope", &json!({})).is_err());
    }

    #[test]
    fn validates_shortcut_combinations() {
        assert!(validate("keyboard_shortcut", &json!({"keys": "Ctrl+Shift+M"})).is_ok());
        assert!(validate("keyboard_shortcut", &json!({"keys": "Ctrl+Banana"})).is_err());
    }

    #[test]
    fn discord_actions_take_their_own_defaults() {
        assert!(validate("discord_mute", &json!({})).is_ok());
        assert!(validate("discord_deafen", &json!({})).is_ok());
        assert!(validate("discord_mute", &json!({"keys": "Ctrl+Shift+M"})).is_ok());
        assert!(validate("discord_deafen", &json!({"keys": "Ctrl+Banana"})).is_err());
        assert!(
            validate("discord_hotkey", &json!({})).is_err(),
            "a custom Discord keybind has no default"
        );
    }

    #[test]
    fn key_combos_map_to_hardware_scan_codes() {
        // Discord and games read scan codes: an event without one is ignored.
        assert_eq!(scan_code_of(0x11), 0x1D, "Ctrl sits on scan 0x1D");
        assert_eq!(scan_code_of(0x10), 0x2A, "Shift sits on scan 0x2A");
        assert_eq!(scan_code_of(0x4D), 0x32, "M sits on scan 0x32");
        assert_eq!(scan_code_of(0x44), 0x20, "D sits on scan 0x20");
        assert!(is_extended_key(0x21), "PageUp is an extended key");
        assert!(!is_extended_key(0x4D), "M is not an extended key");
    }

    #[test]
    fn media_actions_need_no_parameters() {
        for action in ["media_play_pause", "media_next", "media_previous", "media_stop"] {
            assert!(validate_type(action).is_ok(), "{} should be known", action);
            assert!(validate(action, &json!({})).is_ok(), "{} needs no params", action);
        }
    }

    #[test]
    fn sound_action_needs_an_existing_file() {
        assert!(validate_type("play_sound").is_ok());
        assert!(validate("play_sound", &json!({})).is_err());
        assert!(validate("play_sound", &json!({"path": "   "})).is_err());
        assert!(play_sound(r"C:\\definitely\\missing\\sound.wav").is_err());
    }

    #[test]
    fn maps_key_names_to_virtual_keys() {
        assert_eq!(key_name_to_vk("m"), Some(0x4D));
        assert_eq!(key_name_to_vk("f5"), Some(0x74));
        assert_eq!(key_name_to_vk("enter"), Some(0x0D));
        assert_eq!(key_name_to_vk("banana"), None);
    }

    #[test]
    fn mode_actions_are_flagged() {
        let button = MacroButton {
            actions: vec![ButtonAction {
                action_type: "switch_profile".into(),
                params: [("profile".to_string(), Value::String("Gaming".into()))]
                    .into_iter()
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(is_mode_action(&button));

        let plain = MacroButton {
            actions: vec![ButtonAction {
                action_type: "volume_up".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(!is_mode_action(&plain));
    }

    #[test]
    fn enrichment_pulls_settings_paths() {
        let mut settings = Settings::default();
        settings
            .extra
            .insert("audio".into(), json!({"soundVolumeViewPath": "E:\\svv.exe"}));

        let action = ButtonAction {
            action_type: "change_audio_device".into(),
            params: [("device".to_string(), Value::String("Speakers".into()))]
                .into_iter()
                .collect(),
            ..Default::default()
        };

        let params = enrich_params(&settings, &action);
        assert_eq!(params["soundVolumeViewPath"], "E:\\svv.exe");
        assert_eq!(params["device"], "Speakers");
    }

    #[test]
    fn steam_account_active_reads_loginusers_vdf() {
        let vdf = r#"
"users"
{
    "76561198000000001"
    {
        "AccountName"      "SOMO"
        "PersonaName"      "Ayman"
        "MostRecent"       "0"
    }
    "76561198000000002"
    {
        "AccountName"      "spydey"
        "PersonaName"      "Spy"
        "MostRecent"       "1"
    }
}
"#;
        assert!(steam_account_active(vdf, "spydey"));
        assert!(steam_account_active(vdf, "SPYDEY"));
        assert!(!steam_account_active(vdf, "SOMO"));
        assert!(!steam_account_active(vdf, "missing"));
    }

    #[test]
    fn enrichment_pulls_steam_executable() {
        let mut settings = Settings::default();
        settings
            .extra
            .insert("steam".into(), json!({"steamExecutable": "D:\\Steam\\steam.exe"}));
        let action = ButtonAction {
            action_type: "switch_steam_account".into(),
            params: [("account".to_string(), Value::String("SOMO".into()))]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let params = enrich_params(&settings, &action);
        assert_eq!(params["steamExecutable"], "D:\\Steam\\steam.exe");
    }
}
