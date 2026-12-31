//! ActionEngine — validates and executes button actions natively.
//!
//! No AutoHotkey is involved: applications are launched through the shell, audio
//! devices through SoundVolumeView (same tool the config already points at) and
//! system keys through `SendInput`.

use std::collections::HashMap;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use rand::Rng;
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
    "random_game",
    "change_audio_device",
    "run_command",
    "run_ahk_script",
    "open_folder",
    "toggle_gaming_mode",
    "switch_profile",
    "keyboard_shortcut",
    "type_text",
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
    "window_control",
    "call_control",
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
        "random_game" => &["games"],
        "change_audio_device" => &["device"],
        "run_command" => &["command"],
        "run_ahk_script" => &["scriptPath"],
        "open_folder" => &["path"],
        "move_window" => &["target"],
        "close_app" => &["target"],
        "media_app" => &["target"],
        "switch_profile" => &["profile"],
        "keyboard_shortcut" => &["keys"],
        "type_text" => &["text"],
        "window_control" => &["command"],
        "call_control" => &["command"],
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

    if action_type == "call_control" {
        let command = params
            .get("command")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !matches!(command.as_str(), "answer" | "decline" | "hangup") {
            return Err(format!(
                "Call Control: \"{}\" is not a call command (use answer, decline or hangup)",
                command
            ));
        }
    }

    if action_type == "random_game" {
        let games = params
            .as_object()
            .and_then(|object| object.get("games"))
            .map(parse_game_list)
            .unwrap_or_default();
        if games.is_empty() {
            return Err("Random Game: add at least one game to the list".to_string());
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
    /// Shows the Random Game popup on the monitor with this game name; the game
    /// is not launched.
    ShowPopup(String),
}

impl Outcome {
    pub fn message(&self) -> String {
        match self {
            Outcome::Done(message) => message.clone(),
            Outcome::ToggleGaming => "Toggled gaming mode".to_string(),
            Outcome::SwitchProfile(profile) => format!("Switched to {} profile", profile),
            Outcome::OpenPage(page) => format!("Opened page: {}", page),
            Outcome::ShowPopup(game) => format!("Picked: {}", game),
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

        "random_game" => {
            let games = params
                .get("games")
                .map(parse_game_list)
                .unwrap_or_default();
            let chosen = pick_random_game(&games)
                .ok_or("add at least one game to the list")?;
            let mode = params
                .get("mode")
                .and_then(|value| value.as_str())
                .unwrap_or("launch")
                .trim()
                .to_ascii_lowercase();
            if mode == "popup" || mode == "reroll" {
                return Ok(Outcome::ShowPopup(chosen.name.clone()));
            }
            open_path(&chosen.path)?;
            Ok(Outcome::Done(format!(
                "Launched random game: {}",
                chosen.name
            )))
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

        // Types a word or sentence into the app in front. "type" sends every
        // character as text; "paste" puts the text on the clipboard and sends
        // Ctrl+V, which is faster for long messages.
        "type_text" => {
            let text = params["text"]
                .as_str()
                .ok_or("missing 'text' parameter")?;
            if text.is_empty() {
                return Err("Type Text: the text is empty".to_string());
            }
            let mode = params
                .get("mode")
                .and_then(|value| value.as_str())
                .unwrap_or("type");
            if mode == "paste" {
                set_clipboard_text(text)?;
                press_keys(&[0x11, 0x56])?;
                Ok(Outcome::Done("Pasted text".to_string()))
            } else {
                type_unicode_text(text)?;
                Ok(Outcome::Done("Typed text".to_string()))
            }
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

        // Minimize, maximize, restore or pin a window. No target means the app
        // in front right now (the game or chat you just left with the key).
        "window_control" => {
            let command = params
                .get("command")
                .and_then(|value| value.as_str())
                .unwrap_or("minimize")
                .trim()
                .to_ascii_lowercase();
            let target = params
                .get("target")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim();
            let active = target.is_empty()
                || matches!(
                    target.to_ascii_lowercase().as_str(),
                    "active" | "current" | "foreground" | "app in front"
                );
            let hwnd = if active {
                unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }
            } else {
                crate::apps::window_for_target(target)
                    .ok_or_else(|| format!("\"{}\": window not found — is it open?", target))?
            };
            if hwnd.0.is_null() {
                return Err("No app is in front".to_string());
            }
            let line = crate::apps::control_window(hwnd, &command)?;
            Ok(Outcome::Done(line))
        }

        // Answer, decline or hang up the call the Call Mode watcher sees.
        "call_control" => {
            let command = params
                .get("command")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let line = crate::calls::control(&command)?;
            Ok(Outcome::Done(line))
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

/// One game of a Random Game action.
#[derive(Clone, Debug)]
pub struct GameEntry {
    pub name: String,
    pub path: String,
}

/// The path of the game picked last, so two presses in a row do not open the
/// same game when the list has more than one.
static LAST_RANDOM_GAME: Mutex<Option<String>> = Mutex::new(None);

fn game_name_from_path(path: &str) -> String {
    if let Some(id) = path
        .strip_prefix("steam://rungameid/")
        .or_else(|| path.strip_prefix("STEAM://rungameid/"))
    {
        let id: String = id.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !id.is_empty() {
            return format!("Steam game {}", id);
        }
    }
    Path::new(path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.to_string())
}

/// Reads the game list of a `random_game` action. The editor saves a JSON text
/// like `[{"name":"Fortnite","path":"C:\\...\\Fortnite.lnk"}]`, but a plain
/// JSON array of strings is accepted too.
fn parse_game_list(value: &Value) -> Vec<GameEntry> {
    let items: Vec<Value> = match value {
        Value::String(text) => serde_json::from_str::<Value>(text.trim())
            .ok()
            .and_then(|parsed| match parsed {
                Value::Array(items) => Some(items),
                _ => None,
            })
            .unwrap_or_default(),
        Value::Array(items) => items.clone(),
        _ => Vec::new(),
    };

    items
        .into_iter()
        .filter_map(|item| {
            let (name, path) = match item {
                Value::String(path) => (String::new(), path),
                Value::Object(map) => (
                    map.get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    map.get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                ),
                _ => return None,
            };
            let path = path.trim().to_string();
            if path.is_empty() {
                return None;
            }
            let name = name.trim().to_string();
            let name = if name.is_empty() {
                game_name_from_path(&path)
            } else {
                name
            };
            Some(GameEntry { name, path })
        })
        .collect()
}

/// Picks one game at random, avoiding the one picked last when it can.
fn pick_random_game(games: &[GameEntry]) -> Option<&GameEntry> {
    if games.is_empty() {
        return None;
    }
    let last = LAST_RANDOM_GAME.lock().ok().and_then(|last| last.clone());
    let mut pool: Vec<usize> = (0..games.len())
        .filter(|&index| games.len() == 1 || Some(&games[index].path) != last.as_ref())
        .collect();
    if pool.is_empty() {
        pool = (0..games.len()).collect();
    }
    let choice = pool[rand::thread_rng().gen_range(0..pool.len())];
    if let Ok(mut last) = LAST_RANDOM_GAME.lock() {
        *last = Some(games[choice].path.clone());
    }
    Some(&games[choice])
}

/// How a Random Game action behaves when its key is pressed: `launch` (the
/// default), `popup` (show the name only) or `reroll` (hold to change the name,
/// release to launch the game shown).
pub fn random_game_mode(action: &ButtonAction) -> String {
    action
        .params
        .get("mode")
        .and_then(|value| value.as_str())
        .unwrap_or("launch")
        .trim()
        .to_ascii_lowercase()
}

/// The editor's "Show popup" switch for one action. On when not set, so old
/// buttons keep showing popups.
pub fn action_show_popup(action: &ButtonAction) -> bool {
    action
        .params
        .get("showPopup")
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

/// The Random Game action that rerolls while its key is held, if this action
/// set contains one.
pub fn reroll_action(actions: &[ButtonAction]) -> Option<ButtonAction> {
    actions
        .iter()
        .find(|action| action.action_type == "random_game" && random_game_mode(action) == "reroll")
        .cloned()
}

/// The games a `random_game` action picks from, after settings enrichment.
pub fn reroll_games(settings: &Settings, action: &ButtonAction) -> Vec<GameEntry> {
    let params = enrich_params(settings, action);
    params
        .get("games")
        .map(parse_game_list)
        .unwrap_or_default()
}

/// Picks the next game for a held reroll key.
pub fn next_reroll_game(games: &[GameEntry]) -> Option<GameEntry> {
    pick_random_game(games).cloned()
}

/// Turns a reroll action into a normal launch of the game shown at release, so
/// the release goes through the same launch path as a normal Random Game press.
pub fn reroll_launch_action(action: &ButtonAction, chosen: &GameEntry) -> ButtonAction {
    let mut launch = action.clone();
    launch
        .params
        .insert("mode".into(), Value::String("launch".into()));
    let list = serde_json::json!([{ "name": chosen.name, "path": chosen.path }]);
    launch
        .params
        .insert("games".into(), Value::String(list.to_string()));
    launch.delay_after = None;
    launch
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

/// One installed Steam game, read from an `appmanifest_*.acf` file.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamGame {
    pub app_id: String,
    pub name: String,
}

/// Steam tools that have an appmanifest but are not games.
fn is_steam_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("proton")
        || lower.contains("redistributable")
        || lower.contains("steamworks shared")
        || lower.contains("steam linux runtime")
        || lower.contains("steamvr")
}

fn scan_steam_apps(steamapps: &Path, games: &mut Vec<SteamGame>) {
    let Ok(entries) = fs::read_dir(steamapps) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_manifest = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| {
                let lower = name.to_ascii_lowercase();
                lower.starts_with("appmanifest_") && lower.ends_with(".acf")
            })
            .unwrap_or(false);
        if !is_manifest {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let app_id = crate::downloads::parse_acf(&text, "appid")
            .unwrap_or_default()
            .trim()
            .to_string();
        let name = crate::downloads::parse_acf(&text, "name")
            .unwrap_or_default()
            .trim()
            .to_string();
        if app_id.is_empty()
            || !app_id.chars().all(|c| c.is_ascii_digit())
            || name.is_empty()
            || is_steam_tool(&name)
        {
            continue;
        }
        games.push(SteamGame { app_id, name });
    }
}

fn steam_dir_from_registry() -> Option<PathBuf> {
    let output = StdCommand::new("reg")
        .args(["query", r"HKCU\Software\Valve\Steam", "/v", "SteamPath"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        if let Some((_, value)) = line.split_once("REG_SZ") {
            let value = value.trim();
            if !value.is_empty() {
                return Some(PathBuf::from(value.replace('/', "\\")));
            }
        }
    }
    None
}

/// Every installed Steam game, read from each Steam library's appmanifest files.
/// The configured Steam path is tried first, then the usual folders and the
/// Windows registry.
pub fn installed_steam_games(configured_executable: &str) -> Vec<SteamGame> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if path.exists() && !roots.iter().any(|root| root == &path) {
            roots.push(path);
        }
    };
    let configured = configured_executable.trim();
    if !configured.is_empty() {
        if let Some(dir) = Path::new(configured).parent() {
            push(dir.to_path_buf());
        }
    }
    for root in crate::downloads::steam_roots() {
        push(root);
    }
    if let Some(dir) = steam_dir_from_registry() {
        push(dir);
    }

    let mut games = Vec::new();
    for root in roots {
        for library in crate::downloads::steam_libraries(&root) {
            scan_steam_apps(&library.join("steamapps"), &mut games);
        }
    }
    let mut seen = std::collections::HashSet::new();
    games.retain(|game| seen.insert(game.app_id.clone()));
    games.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    games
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

/// True when this action is a Keyboard Shortcut that the deck keeps sending
/// while the deck key is held down.
pub fn is_repeat_action(action: &ButtonAction) -> bool {
    action.action_type == "keyboard_shortcut"
        && action
            .params
            .get("repeat")
            .map(|value| value == &Value::Bool(true) || value.as_str() == Some("true"))
            .unwrap_or(false)
}

/// How often a held key repeats its shortcut, when any action in the set is a
/// repeat action. A missing or bad interval falls back to 100 ms.
pub fn repeat_interval(actions: &[ButtonAction]) -> Option<Duration> {
    let action = actions.iter().find(|action| is_repeat_action(action))?;
    let ms = action
        .params
        .get("repeatMs")
        .and_then(|value| {
            value
                .as_u64()
                .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
        })
        .unwrap_or(100)
        .clamp(30, 2_000);
    Some(Duration::from_millis(ms))
}

/// The action set the next short press will run, without advancing a toggle.
/// Use this to look at a button on key down; only the press that runs the
/// actions may call `press_actions`.
pub fn peek_actions(core: &AppCore, button: &MacroButton) -> Vec<ButtonAction> {
    if button.toggle && !button.alternate_actions.is_empty() {
        return if core.toggle_peek(&button.id) {
            button.alternate_actions.clone()
        } else {
            button.actions.clone()
        };
    }
    button.actions.clone()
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

/// The small on-monitor card for actions whose result is not visible in a
/// full-screen game. Returns `None` for actions that do not need one.
fn action_popup(
    action_type: &str,
    message: &str,
    params: &Value,
) -> Option<crate::popup::PopupPayload> {
    match action_type {
        "mic_mute" => Some(crate::popup::action("🎤", "MICROPHONE", message, "")),
        "mute" => Some(crate::popup::action("🔇", "SOUND", message, "")),
        "volume_up" => Some(crate::popup::action("🔊", "VOLUME", message, "")),
        "volume_down" => Some(crate::popup::action("🔉", "VOLUME", message, "")),
        "change_audio_device" => {
            let device = params
                .get("device")
                .and_then(|value| value.as_str())
                .unwrap_or(message);
            Some(crate::popup::action("🔊", "AUDIO", device, ""))
        }
        "media_play_pause" | "media_next" | "media_previous" | "media_stop" | "media_app"
        | "play_sound" | "stop_all_audio" => {
            Some(crate::popup::action("🎵", "MUSIC", message, ""))
        }
        "obs_clip" | "obs_buffer_stop" | "obs_record_start" | "obs_record_stop" => {
            Some(crate::popup::action("🎬", "OBS", message, ""))
        }
        "screenshot" => Some(crate::popup::action("📸", "SCREENSHOT", "Saved to Pictures", "")),
        "open_application" | "open_folder" => {
            let path = params
                .get("path")
                .and_then(|value| value.as_str())
                .map(|value| value.trim())
                .unwrap_or("");
            let trimmed = message.strip_prefix("Opened: ").unwrap_or(message);
            let source = if path.is_empty() { trimmed } else { path };
            let name = Path::new(source)
                .file_stem()
                .or_else(|| Path::new(source).file_name())
                .and_then(|value| value.to_str())
                .unwrap_or(source);
            let title = if action_type == "open_folder" {
                "FOLDER"
            } else {
                "OPEN"
            };
            Some(crate::popup::action("📂", title, name, ""))
        }
        "open_url" => {
            let url = params
                .get("url")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let text = if url.trim().is_empty() {
                message.strip_prefix("Opened URL: ").unwrap_or(message)
            } else {
                url.trim()
            };
            Some(crate::popup::action("🌐", "URL", text, ""))
        }
        "switch_steam_account" => {
            let account = params
                .get("account")
                .and_then(|value| value.as_str())
                .unwrap_or(message);
            Some(crate::popup::action("🎮", "STEAM ACCOUNT", account, ""))
        }
        "launch_steam_game" | "launch_epic_game" => {
            let name = params
                .get("name")
                .and_then(|value| value.as_str())
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(message);
            Some(crate::popup::action("🎮", "GAME", name, ""))
        }
        "keyboard_shortcut" | "discord_mute" | "discord_deafen" | "discord_hotkey" => {
            Some(crate::popup::action("⌨️", "SHORTCUT", message, ""))
        }
        "type_text" => Some(crate::popup::action("📝", "TEXT", message, "")),
        "move_window" | "window_control" | "close_app" => {
            Some(crate::popup::action("🪟", "WINDOW", message, ""))
        }
        "call_control" => Some(crate::popup::action("📞", "CALL", message, "")),
        "run_command" | "run_ahk_script" | "task_manager" => {
            Some(crate::popup::action("💻", "RUN", message, ""))
        }
        "open_page" => None,
        "lock_workstation" => Some(crate::popup::action("🔒", "LOCK PC", message, "")),
        "sleep_pc" => Some(crate::popup::action("🌙", "SLEEP", message, "")),
        "sign_out" => Some(crate::popup::action("🚪", "SIGN OUT", message, "")),
        "restart_pc" => Some(crate::popup::action("🔄", "RESTART", message, "")),
        "shutdown_pc" => Some(crate::popup::action("⏻", "SHUT DOWN", message, "")),
        "show_desktop" => Some(crate::popup::action("🖥️", "DESKTOP", message, "")),
        "empty_recycle_bin" => {
            Some(crate::popup::action("🗑️", "RECYCLE BIN", message, ""))
        }
        _ => Some(crate::popup::action("⚡", "ACTION", message, "")),
    }
}

pub fn run_actions_with(
    core: &AppCore,
    actions: &[ButtonAction],
    context: RunContext,
) -> Vec<String> {
    let settings = core.settings();
    let mut results = Vec::new();
    // On-screen popup: one per press, on by default (setting: general.actionPopup).
    let action_popup_enabled = settings
        .extra
        .get("general")
        .and_then(|general| general.get("actionPopup"))
        .and_then(|value| value.as_bool())
        .unwrap_or(true);
    let mut pending_popup: Option<crate::popup::PopupPayload> = None;

    for action in actions {
        let params = enrich_params(&settings, action);
        // Per-action switch in the editor: "Show popup" is on when not set.
        let show_popup = action_show_popup(action);

        if requires_confirmation(&action.action_type) && !context.held {
            if confirm_dangerous(&action.action_type) {
                emit_confirmed(core.app(), &action.action_type);
            } else {
                let message = confirmation_message(&action.action_type);
                crate::logging::warn(format!("action armed: {}", message));
                emit_armed(core.app(), &action.action_type);
                results.push(message.clone());
                if action_popup_enabled && show_popup {
                    pending_popup =
                        Some(crate::popup::action("⏻", "CONFIRM", &message, ""));
                }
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
                results.push(message.clone());
                if action_popup_enabled && show_popup {
                    if action.action_type == "random_game" {
                        // Launching a random game: show which game was picked.
                        if let Some(name) = message.strip_prefix("Launched random game: ") {
                            pending_popup = None;
                            if let Err(error) = crate::popup::show_random(
                                core.app(),
                                name,
                                "Launching…",
                                crate::popup::LAUNCH_SECS,
                            ) {
                                crate::logging::warn(format!(
                                    "random game popup failed: {}",
                                    error
                                ));
                            }
                        }
                    } else if let Some(card) =
                        action_popup(&action.action_type, &message, &params)
                    {
                        pending_popup = Some(card);
                    }
                }
            }
            Ok(Outcome::ToggleGaming) => {
                let gaming = !core.gaming();
                core.set_gaming(gaming);
                let label = if gaming { "ON" } else { "OFF" };
                results.push(format!("Gaming mode {}", label));
                if action_popup_enabled && show_popup {
                    pending_popup = Some(crate::popup::action("🎯", "GAMING MODE", label, ""));
                }
            }
            Ok(Outcome::SwitchProfile(profile)) => {
                core.apply_profile_switch(&profile);
                if let Err(error) = core.persist() {
                    crate::logging::warn(format!("could not persist profile switch: {}", error));
                }
                let display = core
                    .config()
                    .profiles
                    .iter()
                    .find(|p| p.id == profile || p.name.eq_ignore_ascii_case(&profile))
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| profile.clone());
                results.push(format!("Switched to {} profile", display));
                if action_popup_enabled && show_popup {
                    pending_popup =
                        Some(crate::popup::action("🔄", "PROFILE", &display, ""));
                }
            }
            Ok(Outcome::OpenPage(page)) => match core.open_page(&page) {
                Some(name) => results.push(format!("Page: {}", name)),
                None => results.push("Page not found".to_string()),
            },
            Ok(Outcome::ShowPopup(game)) => {
                if !show_popup {
                    // "Show popup" is off for this action: keep the pick quiet.
                    results.push(format!("Picked: {}", game));
                } else {
                    match crate::popup::show_random(
                        core.app(),
                        &game,
                        "Good luck!",
                        crate::popup::RANDOM_SECS,
                    ) {
                        Ok(()) => results.push(format!("Picked: {}", game)),
                        Err(error) => {
                            crate::logging::error(format!("random game popup failed: {}", error));
                            results.push(format!("Random Game popup: {}", error));
                        }
                    }
                }
            }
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

    if let Some(payload) = pending_popup {
        if let Err(error) = crate::popup::show(core.app(), payload, crate::popup::ACTION_SECS) {
            crate::logging::warn(format!("action popup failed: {}", error));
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

pub(crate) fn make_scan_input(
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
    let _injecting = crate::keyfilter::InjectionGuard::new();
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

/// One key event that types a UTF-16 code unit as text instead of a shortcut.
fn make_unicode_input(
    unit: u16,
    key_up: bool,
) -> windows::Win32::UI::Input::KeyboardAndMouse::INPUT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY,
    };

    let mut flags = KEYEVENTF_UNICODE;
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

/// Sends a batch of key events and reports a blocked press instead of
/// pretending it worked.
fn send_inputs(
    inputs: &[windows::Win32::UI::Input::KeyboardAndMouse::INPUT],
) -> Result<(), String> {
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT};

    if inputs.is_empty() {
        return Ok(());
    }
    let _injecting = crate::keyfilter::InjectionGuard::new();
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        let error = unsafe { GetLastError() };
        return Err(format!(
            "Windows blocked the text input (error {})",
            error.0
        ));
    }
    Ok(())
}

/// Types text into the window in front, character by character, the way an
/// on-screen keyboard does. New lines press Enter and tabs press Tab, so
/// multi-line messages work in chat boxes.
fn type_unicode_text(text: &str) -> Result<(), String> {
    let mut batch = Vec::new();
    for unit in text.encode_utf16() {
        if unit == b'\r' as u16 {
            continue;
        }
        if unit == b'\n' as u16 || unit == b'\t' as u16 {
            if !batch.is_empty() {
                send_inputs(&batch)?;
                batch.clear();
            }
            let vk = if unit == b'\n' as u16 { 0x0D } else { 0x09 };
            send_key_once(vk, false)?;
            send_key_once(vk, true)?;
            continue;
        }
        batch.push(make_unicode_input(unit, false));
        batch.push(make_unicode_input(unit, true));
        if batch.len() >= 64 {
            send_inputs(&batch)?;
            batch.clear();
        }
    }
    if !batch.is_empty() {
        send_inputs(&batch)?;
    }
    Ok(())
}

/// Puts text on the Windows clipboard so a following Ctrl+V pastes it.
fn set_clipboard_text(text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        // Another app can hold the clipboard for a moment; try a few times.
        let mut opened = false;
        for _ in 0..5 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        if !opened {
            return Err("The clipboard is busy — try again".to_string());
        }

        let result = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|error| format!("clipboard: {}", error))?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes)
                .map_err(|error| format!("clipboard: {}", error))?;
            let pointer = GlobalLock(memory);
            if pointer.is_null() {
                return Err("clipboard: could not lock memory".to_string());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), pointer as *mut u16, wide.len());
            let _ = GlobalUnlock(memory);
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0)))
                .map_err(|error| format!("clipboard: {}", error))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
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
/// Sends one Discord keybind for a call button (Answer, Decline or Hang up),
/// bringing Discord to the front first and returning focus afterwards.
/// Called by `calls::control` when the call is on Discord.
pub(crate) fn press_discord_call_keys(keys: &str, label: &str) -> Result<String, String> {
    let virtual_keys = parse_shortcut_keys(keys)
        .ok_or_else(|| format!("\"{}\" is not a valid key combination", keys))?;
    let activated = ActivatedDiscord::activate();
    let result = press_keys(&virtual_keys);
    let brought_front = activated.active();
    activated.release();
    result.map_err(|error| format!("{}: {}", label, error))?;
    Ok(format!(
        "{} (sent {}{})",
        label,
        keys,
        if brought_front {
            ", Discord brought to front"
        } else {
            ""
        }
    ))
}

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
        let _injecting = crate::keyfilter::InjectionGuard::new();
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
        "[" => Some(0xDB),
        "]" => Some(0xDD),
        "\\" => Some(0xDC),
        ";" => Some(0xBA),
        "'" => Some(0xDE),
        "," => Some(0xBC),
        "." => Some(0xBE),
        "/" => Some(0xBF),
        "`" => Some(0xC0),
        "-" => Some(0xBD),
        "=" => Some(0xBB),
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

    /// Both Random Game tests change the shared `LAST_RANDOM_GAME`, so they
    /// take this lock and run one at a time.
    static RANDOM_GAME_TEST_LOCK: Mutex<()> = Mutex::new(());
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
        assert!(validate("keyboard_shortcut", &json!({"keys": "Ctrl+Alt+["})).is_ok());
        assert!(validate("keyboard_shortcut", &json!({"keys": "Ctrl+Banana"})).is_err());
    }

    #[test]
    fn text_and_window_actions_validate() {
        assert!(validate("type_text", &json!({"text": "hi"})).is_ok());
        assert!(validate("type_text", &json!({"text": "   "})).is_err());
        assert!(validate("type_text", &json!({})).is_err());
        assert!(validate("window_control", &json!({"command": "minimize"})).is_ok());
        assert!(validate("window_control", &json!({})).is_err());
    }

    #[test]
    fn call_control_accepts_only_answer_decline_hangup() {
        for command in ["answer", "decline", "hangup"] {
            assert!(validate("call_control", &json!({ "command": command })).is_ok());
        }
        assert!(validate("call_control", &json!({ "command": "dance" })).is_err());
        assert!(validate("call_control", &json!({})).is_err());
    }

    #[test]
    fn repeat_is_opt_in_and_reads_its_interval() {
        let plain = ButtonAction {
            action_type: "keyboard_shortcut".into(),
            params: [("keys".to_string(), json!("F"))].into_iter().collect(),
            ..Default::default()
        };
        assert!(!is_repeat_action(&plain));
        assert!(repeat_interval(std::slice::from_ref(&plain)).is_none());

        let held = ButtonAction {
            action_type: "keyboard_shortcut".into(),
            params: [
                ("keys".to_string(), json!("F")),
                ("repeat".to_string(), json!(true)),
                ("repeatMs".to_string(), json!("50")),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        assert!(is_repeat_action(&held));
        assert_eq!(
            repeat_interval(std::slice::from_ref(&held)),
            Some(Duration::from_millis(50))
        );

        let bad = ButtonAction {
            action_type: "keyboard_shortcut".into(),
            params: [
                ("keys".to_string(), json!("F")),
                ("repeat".to_string(), json!(true)),
                ("repeatMs".to_string(), json!("fast")),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        assert_eq!(
            repeat_interval(std::slice::from_ref(&bad)),
            Some(Duration::from_millis(100))
        );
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
        assert_eq!(key_name_to_vk("["), Some(0xDB));
        assert_eq!(key_name_to_vk("]"), Some(0xDD));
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
    fn random_game_reads_the_game_list() {
        let games = parse_game_list(&json!(
            "[{\"name\":\"Fortnite\",\"path\":\"C:\\\\Games\\\\Fortnite.lnk\"},\"steam://rungameid/123456\",{\"name\":\"\",\"path\":\"  \"}]"
        ));
        assert_eq!(games.len(), 2, "empty entries are dropped");
        assert_eq!(games[0].name, "Fortnite");
        assert_eq!(games[0].path, r"C:\Games\Fortnite.lnk");
        assert_eq!(games[1].name, "Steam game 123456", "a Steam link gets a name");

        let plain = parse_game_list(&json!([r"C:\Games\Elden Ring.exe"]));
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].name, "Elden Ring");

        assert!(parse_game_list(&json!("[]")).is_empty());
        assert!(parse_game_list(&json!("not json")).is_empty());
    }

    #[test]
    fn random_game_validates_and_never_repeats_in_a_row() {
        let _guard = RANDOM_GAME_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(validate_type("random_game").is_ok());
        assert!(validate("random_game", &json!({"games": "[]"})).is_err());
        assert!(validate(
            "random_game",
            &json!({"games": "[{\"name\":\"A\",\"path\":\"a.exe\"}]"})
        )
        .is_ok());

        *LAST_RANDOM_GAME.lock().unwrap() = None;
        let games = vec![
            GameEntry { name: "A".into(), path: "a.exe".into() },
            GameEntry { name: "B".into(), path: "b.exe".into() },
        ];
        let mut previous = pick_random_game(&games).unwrap().path.clone();
        for _ in 0..20 {
            let next = pick_random_game(&games).unwrap().path.clone();
            assert_ne!(next, previous, "the same game never comes twice in a row");
            previous = next;
        }
        *LAST_RANDOM_GAME.lock().unwrap() = None;
        let single = vec![GameEntry { name: "A".into(), path: "a.exe".into() }];
        assert_eq!(pick_random_game(&single).unwrap().path, "a.exe");
        assert!(pick_random_game(&[]).is_none());

        // Popup mode picks a game but returns a popup outcome instead of opening it.
        let list = r#"[{"name":"A","path":"a.exe"}]"#;
        let popup = execute(
            "random_game",
            &json!({"games": list, "mode": "popup"}),
        );
        assert!(matches!(popup, Ok(Outcome::ShowPopup(name)) if name == "A"));
        *LAST_RANDOM_GAME.lock().unwrap() = None;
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

    #[test]
    fn random_game_reroll_launch_uses_the_game_shown_on_release() {
        let _guard = RANDOM_GAME_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let action = ButtonAction {
            action_type: "random_game".into(),
            params: [
                ("mode".to_string(), json!("reroll")),
                (
                    "games".to_string(),
                    json!(r#"[{"name":"A","path":"a.exe"},{"name":"B","path":"b.exe"}]"#),
                ),
            ]
            .into_iter()
            .collect(),
            delay_after: Some(500),
            ..Default::default()
        };
        assert!(reroll_action(std::slice::from_ref(&action)).is_some());
        assert_eq!(random_game_mode(&action), "reroll");

        let launch = reroll_launch_action(
            &action,
            &GameEntry {
                name: "B".into(),
                path: "b.exe".into(),
            },
        );
        assert_eq!(random_game_mode(&launch), "launch");
        assert_eq!(launch.delay_after, None);
        let games = parse_game_list(&launch.params["games"]);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].name, "B");
        assert_eq!(games[0].path, "b.exe");

        // A test press (no hold) only shows the pick, like the popup mode.
        *LAST_RANDOM_GAME.lock().unwrap() = None;
        let list = r#"[{"name":"A","path":"a.exe"}]"#;
        let shown = execute("random_game", &json!({"games": list, "mode": "reroll"}));
        assert!(matches!(shown, Ok(Outcome::ShowPopup(name)) if name == "A"));
        *LAST_RANDOM_GAME.lock().unwrap() = None;
    }

    #[test]
    fn steam_games_are_read_from_a_library() {
        let root = std::env::temp_dir().join(format!(
            "macrodeck-steam-test-{}",
            std::process::id()
        ));
        let main = root.join("steamapps");
        let extra = root.join("extra").join("steamapps");
        fs::create_dir_all(&main).unwrap();
        fs::create_dir_all(&extra).unwrap();
        fs::write(
            main.join("appmanifest_100.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"100\"\n\t\"name\"\t\t\"Alpha Game\"\n}\n",
        )
        .unwrap();
        fs::write(
            main.join("appmanifest_200.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"200\"\n\t\"name\"\t\t\"Steamworks Common Redistributables\"\n}\n",
        )
        .unwrap();
        fs::write(
            extra.join("appmanifest_300.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"300\"\n\t\"name\"\t\t\"Beta Game\"\n}\n",
        )
        .unwrap();

        let mut games = Vec::new();
        scan_steam_apps(&main, &mut games);
        scan_steam_apps(&extra, &mut games);
        assert_eq!(games.len(), 2);
        assert!(games.iter().any(|g| g.app_id == "100" && g.name == "Alpha Game"));
        assert!(games.iter().any(|g| g.app_id == "300" && g.name == "Beta Game"));
        assert!(
            games.iter().all(|g| g.app_id != "200"),
            "Steam tools are skipped"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
