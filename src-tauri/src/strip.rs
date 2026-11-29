//! The monitor strip — the same stats view in a second, borderless window.
//!
//! It is pinned to the right edge of a chosen monitor, spans that monitor's
//! work area (so the taskbar stays visible), stays on top and is kept out of
//! the taskbar and Alt-Tab. It loads the app's own bundle; the front end shows
//! only the strip there because the window is addressed by its label.
//!
//! One window only: `show` repositions the existing strip instead of creating a
//! second one, and `hide` closes it (the next `show` rebuilds it).

use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewWindowBuilder};

pub const LABEL: &str = "stats-strip";
pub const DEFAULT_WIDTH: i32 = 352;

fn clamp_width(width: u32) -> i32 {
    (width as i32).clamp(140, 520)
}

pub fn show(app: &AppHandle, monitor_index: u32, width: u32) -> Result<(), String> {
    let width = clamp_width(width);
    let monitors = crate::apps::monitors();
    let monitor = monitors
        .iter()
        .find(|monitor| monitor.index == monitor_index)
        .or_else(|| monitors.first())
        .ok_or_else(|| "No monitor found".to_string())?;

    let x = monitor.x + monitor.width - width;
    let y = monitor.y;
    let height = monitor.height;

    if let Some(window) = app.get_webview_window(LABEL) {
        window
            .set_position(PhysicalPosition::new(x, y))
            .map_err(|error| error.to_string())?;
        window
            .set_size(PhysicalSize::new(width as u32, height as u32))
            .map_err(|error| error.to_string())?;
        window
            .set_always_on_top(true)
            .map_err(|error| error.to_string())?;
        window.show().map_err(|error| error.to_string())?;
        crate::logging::info(format!(
            "stats strip at x={} y={} on {}",
            x, y, monitor.name
        ));
        return Ok(());
    }

    WebviewWindowBuilder::new(app, LABEL, tauri::WebviewUrl::App("index.html".into()))
        .title("AYMAN MACRO DECK · Stats")
        .inner_size(width as f64, height as f64)
        .position(x as f64, y as f64)
        .decorations(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .build()
        .map_err(|error| format!("Cannot open the stats strip: {}", error))?;

    crate::logging::info(format!(
        "stats strip opened at x={} y={} on {}",
        x, y, monitor.name
    ));
    Ok(())
}

pub fn hide(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.close();
        crate::logging::info("stats strip closed");
    }
}

pub fn is_open(app: &AppHandle) -> bool {
    app.get_webview_window(LABEL).is_some()
}
