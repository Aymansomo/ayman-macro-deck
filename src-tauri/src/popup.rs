//! On-monitor popup — a small borderless window on the main monitor that shows
//! the game picked by Random Game, or the result of an action (microphone,
//! audio device, profile, gaming mode, OBS, music). It stays on top, lets
//! clicks pass through and hides itself after a few seconds.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewWindowBuilder};

pub const LABEL: &str = "monitor-popup";
const WIDTH: i32 = 320;
const HEIGHT: i32 = 84;
/// Gap between the popup and the top-left corner of the monitor.
const MARGIN: i32 = 16;

/// How long the Random Game popup stays when it only shows the pick.
pub const RANDOM_SECS: u64 = 4;
/// How long the "Launching…" card stays after the game was picked.
pub const LAUNCH_SECS: u64 = 2;
/// How long a normal action result card stays on the monitor.
pub const ACTION_SECS: u64 = 2;

/// What the popup shows. `kind` is `random` (big game name) or `action` (short
/// result of a key press).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PopupPayload {
    pub kind: String,
    pub icon: String,
    pub title: String,
    pub text: String,
    pub footer: String,
    /// Goes up on every show, so the same card replays on each press.
    pub seq: u64,
}

impl PopupPayload {
    fn empty() -> Self {
        Self {
            kind: "action".to_string(),
            icon: String::new(),
            title: String::new(),
            text: String::new(),
            footer: String::new(),
            seq: 0,
        }
    }
}

static CURRENT: Mutex<Option<PopupPayload>> = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The card the popup should show. The window calls this when it loads.
pub fn current() -> PopupPayload {
    CURRENT
        .lock()
        .ok()
        .and_then(|payload| payload.clone())
        .unwrap_or_else(PopupPayload::empty)
}

/// A Random Game card: the picked game name in big text.
pub fn random(game: &str, footer: &str) -> PopupPayload {
    PopupPayload {
        kind: "random".to_string(),
        icon: "🎲".to_string(),
        title: "RANDOM GAME".to_string(),
        text: game.to_string(),
        footer: footer.to_string(),
        seq: 0,
    }
}

/// An action result card such as "MICROPHONE · Microphone muted".
pub fn action(icon: &str, title: &str, text: &str, footer: &str) -> PopupPayload {
    PopupPayload {
        kind: "action".to_string(),
        icon: icon.to_string(),
        title: title.to_string(),
        text: text.to_string(),
        footer: footer.to_string(),
        seq: 0,
    }
}

pub fn show_random(app: &AppHandle, game: &str, footer: &str, secs: u64) -> Result<(), String> {
    show(app, random(game, footer), secs)
}

pub fn show(app: &AppHandle, mut payload: PopupPayload, secs: u64) -> Result<(), String> {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    payload.seq = generation;
    if let Ok(mut current) = CURRENT.lock() {
        *current = Some(payload.clone());
    }

    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.show();
        let _ = window.set_always_on_top(true);
        let _ = app.emit("monitor-popup", &payload);
    } else {
        let monitors = crate::apps::monitors();
        let monitor = monitors
            .iter()
            .find(|monitor| monitor.primary)
            .or_else(|| monitors.first())
            .ok_or_else(|| "No monitor found".to_string())?;
        // Top-left corner of the main monitor, with a small gap from the edge.
        let x = monitor.x + MARGIN;
        let y = monitor.y + MARGIN;

        let window = WebviewWindowBuilder::new(
            app,
            LABEL,
            tauri::WebviewUrl::App("index.html".into()),
        )
        .title("AYMAN MACRO DECK")
        .inner_size(WIDTH as f64, HEIGHT as f64)
        .position(x as f64, y as f64)
        .decorations(false)
        .transparent(true)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .build()
        .map_err(|error| format!("Cannot open the monitor popup: {}", error))?;

        // Click-through: the popup must never steal a click from the game.
        let _ = window.set_ignore_cursor_events(true);
    }

    // Hide after a few seconds, unless a newer press asked for a new popup.
    let handle = app.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(secs.max(1)));
        if GENERATION.load(Ordering::SeqCst) == generation {
            if let Some(window) = handle.get_webview_window(LABEL) {
                let _ = window.hide();
            }
        }
    });

    crate::logging::info(format!("monitor popup: {} — {}", payload.title, payload.text));
    Ok(())
}
