//! PC stats for the Stats view — CPU, GPU, RAM, network and disks.
//!
//! The collector is the local PhoneBox agent (`127.0.0.1:8765`), exactly the
//! source the side panel used: it is the one program that polls the GPU
//! counters, so this module reads its `/api/state` snapshot every two seconds
//! instead of opening a second set of GPU counters of its own.
//!
//! A tick never blocks the UI: the request lives on this module's own thread
//! with a short timeout, and a failed read keeps the last numbers on screen
//! while marking the panel offline.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter};

/// Event the Stats view listens to.
pub const EVENT: &str = "stats-state";
/// Where the agent listens. Same value the side panel used.
const AGENT: &str = "http://127.0.0.1:8765";
const POLL: Duration = Duration::from_millis(2000);
const TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsMedia {
    pub app: Option<String>,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub pos_ms: f64,
    pub dur_ms: f64,
    pub art_id: Option<u64>,
}

/// Album art already fetched, as a data URL, so re-renders do not refetch it.
static ART_CACHE: std::sync::OnceLock<Mutex<HashMap<u64, String>>> = std::sync::OnceLock::new();

fn art_cache() -> &'static Mutex<HashMap<u64, String>> {
    ART_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsDisk {
    pub name: String,
    pub used_gb: Option<f64>,
    pub total_gb: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsState {
    pub online: bool,
    pub error: Option<String>,
    pub cpu_name: Option<String>,
    pub cpu_pct: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub gpu_name: Option<String>,
    pub gpu_pct: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub vram_used_gb: Option<f64>,
    pub vram_total_gb: Option<f64>,
    pub gpu_fan_rpm: Option<f64>,
    pub ram_used_gb: Option<f64>,
    pub ram_total_gb: Option<f64>,
    pub net_down_bps: Option<f64>,
    pub net_up_bps: Option<f64>,
    pub uptime_sec: Option<f64>,
    pub disks: Vec<StatsDisk>,
    pub media: Option<StatsMedia>,
    /// Milliseconds since the last successful read.
    pub updated_at: u64,
}

pub struct StatsMonitor {
    app: AppHandle,
    state: Arc<Mutex<StatsState>>,
    stopped: Arc<AtomicBool>,
}

impl StatsMonitor {
    pub fn start(app: AppHandle) -> Arc<Self> {
        let monitor = Arc::new(Self {
            app,
            state: Arc::new(Mutex::new(StatsState::default())),
            stopped: Arc::new(AtomicBool::new(false)),
        });

        let worker = monitor.clone();
        thread::Builder::new()
            .name("stats-poller".to_string())
            .spawn(move || worker.run())
            .map(|_| ())
            .unwrap_or_else(|error| {
                crate::logging::warn(format!("stats poller thread failed: {}", error));
            });

        monitor
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    pub fn state(&self) -> StatsState {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    fn run(self: Arc<Self>) {
        let client = match reqwest::blocking::Client::builder().timeout(TIMEOUT).build() {
            Ok(client) => client,
            Err(error) => {
                crate::logging::warn(format!("stats poller has no HTTP client: {}", error));
                return;
            }
        };

        // The first read happens immediately, so the panel is not empty for a
        // whole poll interval.
        while !self.stopped.load(Ordering::SeqCst) {
            let next = read(&client);
            if let Ok(mut current) = self.state.lock() {
                *current = next.clone();
            }
            let _ = self.app.emit(EVENT, &next);

            // Sleep in short steps so quitting does not wait for the interval.
            for _ in 0..POLL.as_millis() / 100 {
                if self.stopped.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }

        crate::logging::info("stats poller stopped");
    }
}

fn read(client: &reqwest::blocking::Client) -> StatsState {
    let text = match client
        .get(format!("{}/api/state", AGENT))
        .send()
        .and_then(|response| response.error_for_status())
        .and_then(|response| response.text())
    {
        Ok(text) => text,
        Err(error) => {
            return StatsState {
                online: false,
                error: Some(if error.is_timeout() {
                    "The stats agent did not answer".to_string()
                } else if error.is_connect() {
                    "The stats agent is not running".to_string()
                } else {
                    error.to_string()
                }),
                ..Default::default()
            }
        }
    };

    match serde_json::from_str::<Value>(&text) {
        Ok(value) => parse(&value),
        Err(error) => StatsState {
            online: false,
            error: Some(format!("Unreadable stats: {}", error)),
            ..Default::default()
        },
    }
}

fn parse(value: &Value) -> StatsState {
    let pc = value.get("pc").unwrap_or(&Value::Null);
    let gpu = pc.get("gpu").unwrap_or(&Value::Null);

    let disks = pc
        .get("disks")
        .and_then(|disks| disks.as_array())
        .map(|disks| {
            disks
                .iter()
                .filter_map(|disk| {
                    let name = disk.get("name")?.as_str()?.to_string();
                    Some(StatsDisk {
                        name,
                        used_gb: number(disk, "usedGb"),
                        total_gb: number(disk, "totalGb"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let media = value.get("media").and_then(|media| {
        let title = text(media, "title")?;
        Some(StatsMedia {
            app: text(media, "app"),
            title,
            artist: text(media, "artist").unwrap_or_default(),
            playing: media.get("playing").and_then(|v| v.as_bool()).unwrap_or(false),
            pos_ms: number(media, "posMs").unwrap_or(0.0),
            dur_ms: number(media, "durMs").unwrap_or(0.0),
            art_id: media
                .get("artId")
                .and_then(|v| v.as_u64())
                .filter(|id| *id > 0),
        })
    });

    StatsState {
        online: true,
        error: None,
        cpu_name: text(pc, "cpuName"),
        cpu_pct: number(pc, "cpu"),
        cpu_temp: number(pc, "cpuTemp"),
        gpu_name: text(gpu, "name"),
        gpu_pct: number(gpu, "util"),
        gpu_temp: number(gpu, "temp"),
        vram_used_gb: number(gpu, "vramUsed"),
        vram_total_gb: number(gpu, "vramTotal"),
        gpu_fan_rpm: number(gpu, "fanRpm"),
        ram_used_gb: number(pc, "ramUsedGb"),
        ram_total_gb: number(pc, "ramTotalGb"),
        net_down_bps: number(pc, "netDownBps"),
        net_up_bps: number(pc, "netUpBps"),
        uptime_sec: number(pc, "uptimeSec"),
        disks,
        media,
        updated_at: now_ms(),
    }
}

/// Album art for `art_id`, as a `data:` URL the webview can show directly.
/// Runs off the UI thread (`#[tauri::command(async)]`) because it does network
/// I/O; the answer is cached so a re-render costs nothing.
pub fn art_data_url(art_id: u64) -> Result<String, String> {
    if let Some(hit) = art_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&art_id).cloned())
    {
        return Ok(hit);
    }

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(4000))
        .build()
        .map_err(|error| error.to_string())?;
    let response = client
        .get(format!("{}/api/art?id={}", AGENT, art_id))
        .send()
        .map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("art HTTP {}", response.status()));
    }

    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(';').next().unwrap_or("image/jpeg").trim().to_string())
        .unwrap_or_else(|| "image/jpeg".to_string());
    let bytes = response.bytes().map_err(|error| error.to_string())?;
    if bytes.is_empty() {
        return Err("empty artwork".to_string());
    }

    let url = format!("data:{};base64,{}", mime, base64(&bytes));
    if let Ok(mut cache) = art_cache().lock() {
        if cache.len() > 8 {
            cache.clear();
        }
        cache.insert(art_id, url.clone());
    }
    Ok(url)
}

/// Minimal base64 encoder — one album cover is not worth a new dependency.
fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let triple = ((chunk[0] as u32) << 16)
            | ((*chunk.get(1).unwrap_or(&0) as u32) << 8)
            | (*chunk.get(2).unwrap_or(&0) as u32);
        out.push(TABLE[((triple >> 18) & 63) as usize] as char);
        out.push(TABLE[((triple >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn number(object: &Value, key: &str) -> Option<f64> {
    object.get(key).and_then(|value| value.as_f64())
}

fn text(object: &Value, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(|value| value.as_str())
        .map(|value| value.to_string())
        .filter(|value| !value.trim().is_empty())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_agent_snapshot() {
        let value: Value = serde_json::from_str(
            r#"{"pc":{"cpu":19.7,"cpuTemp":null,"cpuName":"Ryzen","ramUsedGb":12.4,
            "ramTotalGb":15.4,"netDownBps":34043,"netUpBps":15006,"uptimeSec":354685,
            "gpu":{"name":"RX 580","util":18.4,"temp":39,"vramUsed":1.38,"vramTotal":7.95,"fanRpm":964},
            "disks":[{"name":"C:","usedGb":372,"totalGb":476},{"name":"E:","usedGb":381,"totalGb":465}]}}"#,
        )
        .unwrap();

        let state = parse(&value);
        assert!(state.online);
        assert_eq!(state.cpu_pct, Some(19.7));
        assert_eq!(state.cpu_temp, None);
        assert_eq!(state.ram_used_gb, Some(12.4));
        assert_eq!(state.gpu_pct, Some(18.4));
        assert_eq!(state.vram_total_gb, Some(7.95));
        assert_eq!(state.gpu_fan_rpm, Some(964.0));
        assert_eq!(state.disks.len(), 2);
        assert_eq!(state.disks[0].name, "C:");
    }

    #[test]
    fn parses_now_playing() {
        let value: Value = serde_json::from_str(
            r#"{"pc":{},"media":{"app":"stremio-shell-ng","title":"Shang-Chi","artist":"",
            "playing":true,"posMs":581936,"durMs":7940714,"artId":0}}"#,
        )
        .unwrap();
        let state = parse(&value);
        let media = state.media.expect("media parsed");
        assert_eq!(media.title, "Shang-Chi");
        assert!(media.playing);
        assert_eq!(media.art_id, None, "artId 0 means no artwork");
        assert_eq!(media.dur_ms, 7_940_714.0);
    }

    #[test]
    fn no_media_section_is_none() {
        let value: Value = serde_json::from_str(r#"{"pc":{"cpu":3}}"#).unwrap();
        assert!(parse(&value).media.is_none());
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn missing_gpu_is_not_a_failure() {
        let value: Value = serde_json::from_str(r#"{"pc":{"cpu":5}}"#).unwrap();
        let state = parse(&value);
        assert!(state.online);
        assert_eq!(state.gpu_pct, None);
        assert!(state.disks.is_empty());
    }
}
