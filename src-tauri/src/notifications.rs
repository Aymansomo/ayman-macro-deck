//! Recent Windows notifications, read straight from Windows' own database.
//!
//! `wpndatabase.db` is owned by the shell and lives in WAL mode, so this module
//! follows the rules the side panel used: read-only, a short busy timeout so a
//! locked file fails fast instead of hanging, one retry, then a WAL-less
//! `immutable` copy that is reported as `degraded` so the list is never passed
//! off as fresh when it is not.
//!
//! It is opt-in (`settings.general.windowsNotifications`) and runs on its own
//! thread, so a locked or missing database can never stall the stats poller.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::state::AppCore;

/// Event the Stats view listens to.
pub const EVENT: &str = "notifications-state";
const POLL: Duration = Duration::from_millis(5000);
const BUSY_MS: u32 = 900;
const LIMIT: usize = 6;
const ROWS: usize = 12;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationItem {
    pub app: String,
    pub title: String,
    pub body: String,
    /// Milliseconds since the epoch.
    pub time: i64,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationsState {
    pub enabled: bool,
    pub ok: bool,
    pub degraded: bool,
    pub error: Option<String>,
    pub items: Vec<NotificationItem>,
}

pub struct NotificationMonitor {
    app: AppHandle,
    core: Arc<AppCore>,
    state: Arc<Mutex<NotificationsState>>,
    stopped: Arc<AtomicBool>,
}

impl NotificationMonitor {
    pub fn start(app: AppHandle, core: Arc<AppCore>) -> Arc<Self> {
        let monitor = Arc::new(Self {
            app,
            core,
            state: Arc::new(Mutex::new(NotificationsState::default())),
            stopped: Arc::new(AtomicBool::new(false)),
        });

        let worker = monitor.clone();
        thread::Builder::new()
            .name("notifications".to_string())
            .spawn(move || worker.run())
            .map(|_| ())
            .unwrap_or_else(|error| {
                crate::logging::warn(format!("notification reader thread failed: {}", error));
            });

        monitor
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    pub fn state(&self) -> NotificationsState {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    fn run(self: Arc<Self>) {
        while !self.stopped.load(Ordering::SeqCst) {
            let enabled = self.enabled();
            let next = if enabled {
                NotificationsState {
                    enabled: true,
                    ..read()
                }
            } else {
                NotificationsState::default()
            };

            let changed = self
                .state
                .lock()
                .map(|mut current| {
                    let changed = current.enabled != next.enabled
                        || current.ok != next.ok
                        || current.degraded != next.degraded
                        || current.error != next.error
                        || current.items.len() != next.items.len()
                        || current
                            .items
                            .first()
                            .map(|item| item.time)
                            .unwrap_or(0)
                            != next.items.first().map(|item| item.time).unwrap_or(0);
                    *current = next.clone();
                    changed
                })
                .unwrap_or(false);

            if changed {
                let _ = self.app.emit(EVENT, &next);
            }

            for _ in 0..POLL.as_millis() / 100 {
                if self.stopped.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }

        crate::logging::info("notification reader stopped");
    }

    /// Opt-in switch, read from the app config on every tick so the Settings
    /// toggle takes effect without a restart.
    fn enabled(&self) -> bool {
        let config = self.core.config();
        config
            .settings
            .extra
            .get("general")
            .and_then(|general| general.get("windowsNotifications"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
    }
}

fn database_path() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(
        PathBuf::from(local)
            .join("Microsoft")
            .join("Windows")
            .join("Notifications")
            .join("wpndatabase.db"),
    )
}

fn open(path: &std::path::Path) -> Result<Connection, rusqlite::Error> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .map(|connection| {
        let _ = connection.busy_timeout(Duration::from_millis(BUSY_MS as u64));
        connection
    })
}

fn read() -> NotificationsState {
    let Some(path) = database_path() else {
        return NotificationsState {
            error: Some("Windows notification database not found".to_string()),
            ..Default::default()
        };
    };
    if !path.exists() {
        return NotificationsState {
            error: Some("Windows notification database not found".to_string()),
            ..Default::default()
        };
    }

    let mut connection = open(&path);
    let mut degraded = false;

    if connection.is_err() {
        thread::sleep(Duration::from_millis(200));
        connection = open(&path);
    }

    // Last resort: ignore the WAL. Rows are real but may be a little behind.
    if connection.is_err() {
        let uri = format!(
            "file:{}?immutable=1",
            path.display().to_string().replace('\\', "/")
        );
        connection = open(std::path::Path::new(&uri));
        degraded = connection.is_ok();
    }

    let connection = match connection {
        Ok(connection) => connection,
        Err(error) => {
            return NotificationsState {
                error: Some(friendly(&error.to_string())),
                ..Default::default()
            }
        }
    };

    match query(&connection) {
        Ok(items) => NotificationsState {
            ok: true,
            degraded,
            error: None,
            items,
            ..Default::default()
        },
        Err(error) => NotificationsState {
            degraded,
            error: Some(friendly(&error.to_string())),
            ..Default::default()
        },
    }
}

fn query(connection: &Connection) -> rusqlite::Result<Vec<NotificationItem>> {
    let mut statement = connection.prepare(&format!(
        "select h.PrimaryId as app, n.Payload as payload, cast(n.ArrivalTime as text) as arrival \
         from Notification n \
         left join NotificationHandler h on h.RecordId = n.HandlerId \
         where n.Type = 'toast' \
         order by n.Id desc \
         limit {}",
        ROWS
    ))?;

    let rows = statement.query_map([], |row| {
        let app: Option<String> = row.get(0).ok();
        let payload = match row.get_ref(1) {
            Ok(rusqlite::types::ValueRef::Blob(bytes)) => {
                String::from_utf8_lossy(bytes).to_string()
            }
            Ok(rusqlite::types::ValueRef::Text(text)) => {
                String::from_utf8_lossy(text).to_string()
            }
            _ => String::new(),
        };
        let arrival: Option<String> = row.get(2).ok();
        Ok((app, payload, arrival))
    })?;

    let mut items = Vec::new();
    let mut seen = Vec::new();

    for row in rows {
        let (app, payload, arrival) = row?;
        if payload.is_empty() {
            continue;
        }

        let texts = toast_texts(&payload);
        if texts.is_empty() {
            continue;
        }

        let title = texts[0].clone();
        let body = texts[1..].join(" · ");
        let key = format!("{}|{}", title, body);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);

        items.push(NotificationItem {
            app: app_label(app.as_deref().unwrap_or("")),
            title,
            body,
            time: toast_time(&payload, arrival.as_deref()),
        });
        if items.len() >= LIMIT {
            break;
        }
    }

    Ok(items)
}

/// Text nodes of a toast, minus the app attribution line.
fn toast_texts(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = xml;

    while let Some(start) = rest.find("<text") {
        let after = &rest[start..];
        let Some(open_end) = after.find('>') else { break };
        let attributes = after[..open_end].to_ascii_lowercase();
        let body_start = open_end + 1;
        let Some(close) = after[body_start..].find("</text>") else {
            break;
        };

        let raw = &after[body_start..body_start + close];
        rest = &after[body_start + close + 7..];

        if attributes.contains("placement=\"attribution\"") {
            continue;
        }
        let text = decode_entities(&strip_tags(raw));
        let text = collapse(&text);
        if !text.is_empty() {
            out.push(text);
        }
    }

    out
}

fn strip_tags(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut inside = false;
    for character in xml.chars() {
        match character {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(character),
            _ => {}
        }
    }
    out
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&nbsp;", "\u{a0}")
        .replace("&amp;", "&")
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Toast timestamps are FILETIMEs; fall back to `displayTimestamp` when the
/// database has none.
fn toast_time(xml: &str, arrival: Option<&str>) -> i64 {
    let marker = "displayTimestamp=\"";
    if let Some(start) = xml.find(marker) {
        let after = &xml[start + marker.len()..];
        if let Some(end) = after.find('"') {
            if let Ok(ms) = parse_iso(&after[..end]) {
                return ms;
            }
        }
    }

    let arrival = arrival.and_then(|value| value.trim().parse::<i64>().ok());
    match arrival {
        Some(filetime) if filetime > 0 => filetime / 10_000 - 11_644_473_600_000,
        _ => 0,
    }
}

/// Minimal ISO-8601 (`2026-11-29T10:00:00Z`) to milliseconds; good enough for a
/// "how long ago" label and avoids a date crate for one string.
fn parse_iso(text: &str) -> Result<i64, ()> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return Err(());
    }
    let number = |range: std::ops::Range<usize>| -> Result<i64, ()> {
        text.get(range).ok_or(())?.parse::<i64>().map_err(|_| ())
    };

    let year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;

    // Days since the epoch, then seconds.
    let mut days = 0i64;
    for y in 1970..year {
        days += if is_leap(y) { 366 } else { 365 };
    }
    const MONTH_DAYS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    for m in 0..(month - 1).clamp(0, 11) {
        days += MONTH_DAYS[m as usize];
        if m == 1 && is_leap(year) {
            days += 1;
        }
    }
    days += day - 1;

    Ok(((days * 24 + hour) * 60 * 60 + minute * 60 + second) * 1000)
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// `Microsoft.Windows.ShellExperienceHost_cw5n1h2txyewy!App` → `Shell Experience Host`.
fn app_label(raw: &str) -> String {
    // Classic programs are recorded as `path#name.exe`, packaged apps as a
    // dotted AUMID (`Microsoft.Windows.ShellExperienceHost_cw5n1h2txyewy!App`).
    if raw.contains('#') || raw.contains('\\') {
        let tail = raw.rsplit(['#', '\\', '/']).next().unwrap_or(raw);
        let name = match tail.to_ascii_lowercase().strip_suffix(".exe") {
            Some(_) => &tail[..tail.len() - 4],
            None => tail,
        };
        if !name.trim().is_empty() {
            return name.trim().chars().take(22).collect();
        }
    }

    let head = raw.split('!').next().unwrap_or(raw);
    let head = head.split('_').next().unwrap_or(head);
    let tail = head.rsplit('.').next().unwrap_or(head);
    let spaced = tail
        .chars()
        .enumerate()
        .fold(String::new(), |mut out, (index, character)| {
            let previous_lower = out
                .chars()
                .last()
                .map(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                .unwrap_or(false);
            if index > 0 && character.is_ascii_uppercase() && previous_lower {
                out.push(' ');
            }
            out.push(character);
            out
        });
    let trimmed = spaced.trim();
    if trimmed.is_empty() {
        "App".to_string()
    } else {
        trimmed.chars().take(22).collect()
    }
}

fn friendly(message: &str) -> String {
    let lower = message.to_lowercase();
    if lower.contains("locked") || lower.contains("busy") {
        "The notification database is locked".to_string()
    } else if lower.contains("cannot open") || lower.contains("cantopen") {
        "Cannot open the notification database".to_string()
    } else if lower.contains("no such file") {
        "The notification database was not found".to_string()
    } else {
        message.chars().take(140).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_toast_text_and_skips_attribution() {
        let xml = r#"<toast><visual><binding template="ToastGeneric">
            <text>Chris Brown</text><text>Loyal</text>
            <text placement="attribution">Spotify</text>
            </binding></visual></toast>"#;
        assert_eq!(toast_texts(xml), vec!["Chris Brown", "Loyal"]);
    }

    #[test]
    fn decodes_entities_and_whitespace() {
        let xml = "<text>Tom &amp; Jerry</text><text>line\n   two</text>";
        assert_eq!(toast_texts(xml), vec!["Tom & Jerry", "line two"]);
    }

    #[test]
    fn formats_app_names() {
        assert_eq!(app_label("Microsoft.Windows.ShellExperienceHost_cw5n1h2txyewy!App"), "Shell Experience Host");
        assert_eq!(app_label("C:#Program Files#Discord#Discord.exe"), "Discord");
        assert_eq!(app_label(r"C:\Tools\obs64.exe"), "obs64");
        assert_eq!(app_label(""), "App");
    }

    #[test]
    fn parses_iso_timestamps() {
        // 2026-11-29T00:00:00Z
        assert_eq!(parse_iso("2026-11-29T00:00:00Z"), Ok(1_795_910_400_000));
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Ok(0));
        assert!(parse_iso("nope").is_err());
    }

    #[test]
    fn filetime_falls_back_to_ms() {
        // 133_000_000_000_000_000 * 100ns since 1601.
        let ms = toast_time("<toast/>", Some("133000000000000000"));
        assert_eq!(ms, 133_000_000_000_000_000 / 10_000 - 11_644_473_600_000);
    }
}
