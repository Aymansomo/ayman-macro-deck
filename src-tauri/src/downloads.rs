//! Game download progress from Steam and Epic, scanned from their on-disk state.
//!
//! Read-only and best-effort: missing stores or malformed files just produce an
//! empty list for that store. Scanning runs on its own thread so it never stalls
//! the UI or stats poller.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

pub const EVENT: &str = "downloads-state";
const POLL: Duration = Duration::from_millis(2000);

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadItem {
    pub store: String,
    pub id: String,
    pub name: String,
    pub progress: f64,
    pub downloaded_bytes: i64,
    pub total_bytes: i64,
    pub speed_bps: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta_sec: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadsState {
    pub items: Vec<DownloadItem>,
}

pub struct DownloadsMonitor {
    app: AppHandle,
    state: Arc<Mutex<DownloadsState>>,
    stopped: Arc<AtomicBool>,
}

impl DownloadsMonitor {
    pub fn start(app: AppHandle) -> Arc<Self> {
        let monitor = Arc::new(Self {
            app,
            state: Arc::new(Mutex::new(DownloadsState::default())),
            stopped: Arc::new(AtomicBool::new(false)),
        });
        let worker = monitor.clone();
        thread::Builder::new()
            .name("downloads".to_string())
            .spawn(move || worker.run())
            .map(|_| ())
            .unwrap_or_else(|e| {
                crate::logging::warn(format!("downloads monitor thread failed: {}", e));
            });
        monitor
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    pub fn state(&self) -> DownloadsState {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn run(self: Arc<Self>) {
        let mut prev: HashMap<String, (i64, Instant)> = HashMap::new();
        while !self.stopped.load(Ordering::SeqCst) {
            let next = scan(&mut prev);
            let changed = self
                .state
                .lock()
                .map(|mut cur| {
                    let changed = cur.items.len() != next.items.len()
                        || cur.items.iter().zip(next.items.iter()).any(|(a, b)| {
                            a.store != b.store
                                || a.id != b.id
                                || (a.progress - b.progress).abs() > 0.01
                                || (a.speed_bps - b.speed_bps).abs() > 1.0
                                || a.downloaded_bytes != b.downloaded_bytes
                        });
                    *cur = next.clone();
                    changed
                })
                .unwrap_or(false);
            if changed {
                let _ = self.app.emit(EVENT, &next);
            }
            for _ in 0..(POLL.as_millis() / 100) {
                if self.stopped.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        crate::logging::info("downloads monitor stopped");
    }
}

fn scan(prev: &mut HashMap<String, (i64, Instant)>) -> DownloadsState {
    let mut items = Vec::new();
    items.extend(scan_steam(prev));
    items.extend(scan_epic(prev));
    // EA has no stable parseable download-progress store on disk (same as old project).
    items.sort_by(|a, b| {
        b.speed_bps
            .partial_cmp(&a.speed_bps)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.progress
                    .partial_cmp(&a.progress)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    DownloadsState { items }
}

pub(crate) fn steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push = |p: PathBuf| {
        if p.exists() && !roots.iter().any(|r| r == &p) {
            roots.push(p);
        }
    };
    if let Ok(pf86) = std::env::var("ProgramFiles(x86)") {
        push(PathBuf::from(&pf86).join("Steam"));
    }
    if let Ok(pf) = std::env::var("ProgramFiles") {
        push(PathBuf::from(pf).join("Steam"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        push(PathBuf::from(local).join("Steam"));
    }
    roots
}

pub(crate) fn steam_libraries(root: &Path) -> Vec<PathBuf> {
    let mut libs = vec![root.to_path_buf()];
    let vdf = root.join("steamapps").join("libraryfolders.vdf");
    let text = match fs::read_to_string(&vdf) {
        Ok(t) => t,
        Err(_) => return libs,
    };
    for cap in regex_lite_find_all(&text, r#"(?i)"path"\s*"([^"]+)""#) {
        let p = PathBuf::from(cap.replace("\\\\", "\\"));
        if p.exists() && !libs.iter().any(|l| l == &p) {
            libs.push(p);
        }
    }
    libs
}

pub(crate) fn parse_acf(text: &str, key: &str) -> Option<String> {
    // Match "key"  "value" in ACF-ish format
    let needle = format!("\"{}\"", key.to_ascii_lowercase());
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find(&needle) {
            let rest = &line[pos + needle.len()..];
            // find quoted value
            if let Some(q1) = rest.find('"') {
                let after = &rest[q1 + 1..];
                if let Some(q2) = after.find('"') {
                    return Some(after[..q2].to_string());
                }
            }
        }
    }
    None
}

fn regex_lite_find_all(text: &str, pattern: &str) -> Vec<String> {
    // Minimal helper: handle the two specific patterns we need without regex crate.
    // pattern 1: (?i)"path"\s*"([^"]+)"
    // pattern 2: not used
    if pattern.contains("\"path\"") {
        let mut out = Vec::new();
        let lower = text.to_ascii_lowercase();
        let needle = "\"path\"";
        let mut i = 0;
        while let Some(pos) = lower[i..].find(needle) {
            let start = i + pos + needle.len();
            let rest = &text[start..];
            let trimmed = rest.trim_start();
            let ws = rest.len() - trimmed.len();
            if trimmed.starts_with('"') {
                let after = &trimmed[1..];
                if let Some(endq) = after.find('"') {
                    out.push(after[..endq].to_string());
                    i = start + ws + 1 + endq + 1;
                    continue;
                }
            }
            i = start;
        }
        return out;
    }
    Vec::new()
}

fn scan_steam(prev: &mut HashMap<String, (i64, Instant)>) -> Vec<DownloadItem> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for root in steam_roots() {
        for lib in steam_libraries(&root) {
            let dir = lib.join("steamapps");
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.starts_with("appmanifest_") || !name.ends_with(".acf") {
                    continue;
                }
                let text = match fs::read_to_string(entry.path()) {
                    Ok(t) => t,
                    Err(_) => continue,
                };
                let appid = parse_acf(&text, "appid").unwrap_or_default();
                let gname = parse_acf(&text, "name").unwrap_or_default();
                let btd: i64 = parse_acf(&text, "BytesToDownload")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let bdl: i64 = parse_acf(&text, "BytesDownloaded")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                if appid.is_empty() || gname.is_empty() || btd <= 0 || bdl >= btd {
                    continue;
                }
                let key = format!("steam:{}", appid);
                if !seen.insert(key.clone()) {
                    continue;
                }
                let now = Instant::now();
                let mut speed = 0.0f64;
                if let Some((pb, pt)) = prev.get(&key) {
                    let dt = now.duration_since(*pt).as_secs_f64();
                    let db = (bdl - *pb) as f64;
                    if dt > 0.0 && db >= 0.0 {
                        speed = db / dt;
                    }
                }
                prev.insert(key.clone(), (bdl, now));
                let remaining = (btd - bdl).max(0) as f64;
                out.push(DownloadItem {
                    store: "steam".to_string(),
                    id: appid,
                    name: gname,
                    progress: ((bdl as f64 / btd as f64) * 100.0).clamp(0.0, 100.0),
                    downloaded_bytes: bdl,
                    total_bytes: btd,
                    speed_bps: speed,
                    eta_sec: if speed > 0.0 { Some(remaining / speed) } else { None },
                });
            }
        }
    }
    out
}

fn dir_size(path: &Path) -> i64 {
    let mut total: i64 = 0;
    let entries = match fs::read_dir(path) {
        Ok(e) => e,
        Err(_) => return 0,
    };
    for entry in entries.flatten() {
        let ft = match entry.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_file() {
            total += entry.metadata().map(|m| m.len() as i64).unwrap_or(0);
        } else if ft.is_dir() {
            total += dir_size(&entry.path());
        }
    }
    total
}

fn scan_epic(prev: &mut HashMap<String, (i64, Instant)>) -> Vec<DownloadItem> {
    let mut out = Vec::new();
    let mut active_names: HashSet<String> = HashSet::new();
    let dm_dir = PathBuf::from(r"C:\ProgramData\Epic\EpicGamesLauncher\Data\DownloadManager");
    if let Ok(entries) = fs::read_dir(&dm_dir) {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if !fname.starts_with("DownloadState_") || !fname.ends_with(".json") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(entry.path()) {
                if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&text) {
                    for item in arr {
                        if let Some(an) = item.get("AppName").and_then(|v| v.as_str()) {
                            if !an.is_empty() {
                                active_names.insert(an.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    let manifest_dirs = [
        PathBuf::from(r"C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests"),
        PathBuf::from(r"C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests\Pending"),
    ];
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in &manifest_dirs {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("item") {
                    files.push(p);
                }
            }
        }
    }

    for file in files {
        let text = match fs::read_to_string(&file) {
            Ok(t) => t,
            Err(_) => continue,
        };
        let item: serde_json::Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let name = item
            .get("DisplayName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let install_loc = item
            .get("InstallLocation")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() || install_loc.is_empty() {
            continue;
        }
        let install_size = item
            .get("InstallSize")
            .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|u| u as i64)))
            .unwrap_or(0);
        let staging = PathBuf::from(&install_loc).join(".egstore/bps");
        let staging_size = dir_size(&staging);
        let app_name = item
            .get("AppName")
            .and_then(|v| v.as_str())
            .or_else(|| item.get("AppId").and_then(|a| a.get("AppName")).and_then(|v| v.as_str()))
            .unwrap_or("");
        let active = active_names.contains(app_name)
            || (staging.exists() && staging_size > 0 && install_size > 0 && staging_size < install_size);
        if !active {
            continue;
        }
        let total = if install_size > 0 { install_size } else { staging_size };
        let guid = item
            .get("InstallationGuid")
            .and_then(|v| v.as_str())
            .unwrap_or(&name)
            .to_string();
        let key = format!("epic:{}", guid);
        let now = Instant::now();
        let mut speed = 0.0f64;
        if let Some((pb, pt)) = prev.get(&key) {
            let dt = now.duration_since(*pt).as_secs_f64();
            let db = (staging_size - *pb) as f64;
            if dt > 0.0 && db >= 0.0 {
                speed = db / dt;
            }
        }
        prev.insert(key.clone(), (staging_size, now));
        let remaining = (total - staging_size).max(0) as f64;
        out.push(DownloadItem {
            store: "epic".to_string(),
            id: guid,
            name,
            progress: if total > 0 {
                ((staging_size as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            },
            downloaded_bytes: staging_size,
            total_bytes: total,
            speed_bps: speed,
            eta_sec: if speed > 0.0 { Some(remaining / speed) } else { None },
        });
    }
    out
}
