//! OBS Studio control through the WebSocket server OBS ships with.
//!
//! A clip button has to work whether OBS is already open or not, so this module
//! finds the installation, starts OBS when it is missing (minimised to the tray,
//! so it never steals the game's focus) and switches the WebSocket server on if
//! the user never did. Then it speaks obs-websocket's JSON-RPC: the replay
//! buffer keeps the last N seconds in memory, and saving it writes a clip.
//!
//! Nothing here needs a plugin: obs-websocket is built into OBS 28 and newer.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use rand::Rng;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

/// obs-websocket's usual port; OBS writes the real one in its own config.
const DEFAULT_PORT: u16 = 4455;
/// A running OBS answers at once, so a press only waits this long for it.
const CONNECT_FAST: Duration = Duration::from_millis(600);
/// How long the background thread waits for an OBS the deck just started. It
/// runs off the action thread, so a slow start never delays another key press.
const CONNECT_COLD: Duration = Duration::from_secs(120);
/// How long a launched OBS counts as "still starting" for the next press.
const STARTING_GRACE: Duration = Duration::from_secs(120);
/// Keeps a spawned console tool from flashing a window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// What a press says while OBS is still loading.
const OBS_STARTING: &str = "OBS is still starting — press again in a few seconds";
/// Longest message accepted from OBS; loopback messages are tiny.
const MAX_MESSAGE: usize = 8 * 1024 * 1024;

#[derive(Clone)]
struct ServerConfig {
    port: u16,
    password: Option<String>,
}

fn obs_appdata() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|root| PathBuf::from(root).join("obs-studio"))
}

fn websocket_config_path() -> Option<PathBuf> {
    obs_appdata().map(|root| {
        root.join("plugin_config")
            .join("obs-websocket")
            .join("config.json")
    })
}

/// Port and password OBS itself saved, so the user never has to type them.
fn server_config() -> Option<ServerConfig> {
    let text = std::fs::read_to_string(websocket_config_path()?).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let port = value
        .get("server_port")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_PORT as u64) as u16;
    let auth = value
        .get("auth_required")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let password = if auth {
        value
            .get("server_password")
            .and_then(Value::as_str)
            .map(str::to_string)
    } else {
        None
    };
    Some(ServerConfig { port, password })
}

/// Switches the WebSocket server on in OBS's config. Safe only while OBS is
/// closed: OBS writes this file again when it exits. A fresh OBS install has
/// no file yet, so one is written for it (without a password, since the user
/// never set one).
fn enable_websocket() -> Result<(), String> {
    let Some(path) = websocket_config_path() else {
        return Ok(());
    };
    let mut value = match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value) => value,
            Err(_) => return Ok(()),
        },
        Err(_) => {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            json!({
                "alerts_enabled": false,
                "auth_required": false,
                "first_load": false,
                "server_enabled": false,
                "server_password": "",
                "server_port": DEFAULT_PORT
            })
        }
    };
    if value.get("server_enabled").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    value["server_enabled"] = Value::Bool(true);
    let _ = std::fs::copy(&path, path.with_extension("json.ayman-backup"));
    std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap_or_default())
        .map_err(|error| format!("cannot switch OBS's WebSocket server on: {}", error))
}

fn obs_executable() -> Option<PathBuf> {
    let roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .iter()
        .filter_map(|key| std::env::var_os(key).map(PathBuf::from))
        .collect();
    for root in roots {
        for relative in [
            "obs-studio\\bin\\64bit\\obs64.exe",
            "Programs\\obs-studio\\bin\\64bit\\obs64.exe",
        ] {
            let candidate = root.join(relative);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn obs_running() -> bool {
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
            if name == "obs64.exe" || name == "obs.exe" {
                found = true;
                break;
            }
            ok = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

fn launch_obs(exe: &Path) -> Result<(), String> {
    let directory = exe.parent().unwrap_or(Path::new("."));
    Command::new(exe)
        .current_dir(directory)
        .args(["--minimize-to-tray", "--disable-shutdown-check"])
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("cannot start OBS: {}", error))
}

fn io_error(error: std::io::Error) -> String {
    format!("OBS connection failed: {}", error)
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
        .to_string()
}

/// A minimal WebSocket client: obs-websocket only speaks over loopback, with
/// small text frames, so a whole library is not worth the dependency.
struct Client {
    stream: TcpStream,
    counter: u64,
}

fn try_connect(port: u16, wait: Duration) -> Option<Client> {
    let deadline = Instant::now() + wait;
    loop {
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) {
            let _ = stream.set_nodelay(true);
            if let Some(client) = Client::handshake(stream, port) {
                return Some(client);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(250));
    }
}

impl Client {
    fn handshake(mut stream: TcpStream, port: u16) -> Option<Client> {
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .ok()?;
        stream
            .set_write_timeout(Some(Duration::from_secs(15)))
            .ok()?;

        let mut nonce = [0u8; 16];
        rand::thread_rng().fill(&mut nonce);
        let key = BASE64.encode(nonce);
        let request = format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
            port, key
        );
        stream.write_all(request.as_bytes()).ok()?;

        // Read exactly up to the end of the headers, so the first frame stays
        // in the stream for `read_frame`.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() > 8192 {
                return None;
            }
            match stream.read(&mut byte) {
                Ok(1) => head.push(byte[0]),
                _ => return None,
            }
        }
        if !String::from_utf8_lossy(&head).starts_with("HTTP/1.1 101") {
            return None;
        }
        Some(Client {
            stream,
            counter: 0,
        })
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode);
        match payload.len() {
            length if length < 126 => frame.push(0x80 | length as u8),
            length if length < 65_536 => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(length as u16).to_be_bytes());
            }
            length => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(length as u64).to_be_bytes());
            }
        }
        let mut mask = [0u8; 4];
        rand::thread_rng().fill(&mut mask);
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ mask[index % 4]),
        );
        self.stream.write_all(&frame).map_err(io_error)
    }

    fn read_frame(&mut self) -> Result<(u8, Vec<u8>), String> {
        let mut head = [0u8; 2];
        self.stream.read_exact(&mut head).map_err(io_error)?;
        let opcode = head[0] & 0x0f;
        let masked = head[1] & 0x80 != 0;
        let mut length = (head[1] & 0x7f) as usize;
        if length == 126 {
            let mut extended = [0u8; 2];
            self.stream.read_exact(&mut extended).map_err(io_error)?;
            length = u16::from_be_bytes(extended) as usize;
        } else if length == 127 {
            let mut extended = [0u8; 8];
            self.stream.read_exact(&mut extended).map_err(io_error)?;
            length = u64::from_be_bytes(extended) as usize;
        }
        if length > MAX_MESSAGE {
            return Err("OBS sent an oversized message".to_string());
        }
        let mut mask = [0u8; 4];
        if masked {
            self.stream.read_exact(&mut mask).map_err(io_error)?;
        }
        let mut payload = vec![0u8; length];
        self.stream.read_exact(&mut payload).map_err(io_error)?;
        if masked {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        Ok((opcode, payload))
    }

    fn read_text(&mut self) -> Result<String, String> {
        loop {
            let (opcode, payload) = self.read_frame()?;
            match opcode {
                0x1 => {
                    return String::from_utf8(payload)
                        .map_err(|error| format!("OBS sent text that is not UTF-8: {}", error))
                }
                0x8 => return Err("OBS closed the connection".to_string()),
                0x9 => self.send_frame(0xa, &payload)?,
                _ => continue,
            }
        }
    }

    fn read_json(&mut self) -> Result<Value, String> {
        let text = self.read_text()?;
        serde_json::from_str(&text).map_err(|error| format!("cannot read OBS's answer: {}", error))
    }

    fn send_json(&mut self, message: &Value) -> Result<(), String> {
        self.send_frame(0x1, message.to_string().as_bytes())
    }

    /// op 0 (hello) -> op 1 (identify, with the password hash OBS asks for)
    /// -> op 2 (identified).
    fn identify(&mut self, password: Option<&str>) -> Result<(), String> {
        let hello = self.read_json()?;
        if hello["op"].as_i64() != Some(0) {
            return Err("OBS did not greet the connection".to_string());
        }
        let mut payload = json!({ "rpcVersion": 1, "eventSubscriptions": 0 });
        if let Some(challenge) = hello["d"]["authentication"]["challenge"].as_str() {
            let salt = hello["d"]["authentication"]["salt"]
                .as_str()
                .unwrap_or("");
            let password = password
                .ok_or("OBS asks for a WebSocket password but none is saved in its config")?;
            let secret = BASE64.encode(Sha256::digest(format!("{}{}", password, salt)));
            let auth = BASE64.encode(Sha256::digest(format!("{}{}", secret, challenge)));
            payload["authentication"] = Value::String(auth);
        }
        self.send_json(&json!({ "op": 1, "d": payload }))?;
        let identified = self.read_json()?;
        if identified["op"].as_i64() != Some(2) {
            return Err("OBS refused the connection (wrong WebSocket password?)".to_string());
        }
        Ok(())
    }

    fn request(&mut self, request_type: &str, data: Value) -> Result<Value, String> {
        self.counter += 1;
        let id = format!("deck-{}", self.counter);
        self.send_json(&json!({
            "op": 6,
            "d": { "requestType": request_type, "requestId": id, "requestData": data }
        }))?;
        loop {
            let message = self.read_json()?;
            if message["op"].as_i64() != Some(7) {
                continue;
            }
            if message["d"]["requestId"].as_str() != Some(id.as_str()) {
                continue;
            }
            let status = &message["d"]["requestStatus"];
            let code = status["code"].as_i64().unwrap_or(0);
            if (100..200).contains(&code) {
                return Ok(message["d"]["responseData"].clone());
            }
            let comment = status["comment"]
                .as_str()
                .unwrap_or("OBS refused the request");
            return Err(comment.to_string());
        }
    }
}

fn server_off_error() -> String {
    "OBS is running, but its WebSocket server is off: OBS → Tools → WebSocket Server Settings → Enable WebSocket server"
        .to_string()
}

/// A connected, identified OBS, or `None` when it is closed or its server does
/// not answer. Never waits for a cold OBS: the caller starts one instead.
fn connect_now() -> Result<Option<Client>, String> {
    let config = server_config();
    let port = config
        .as_ref()
        .map(|server| server.port)
        .unwrap_or(DEFAULT_PORT);
    let password = config.as_ref().and_then(|server| server.password.clone());

    // Nothing listens while OBS is closed, so a closed OBS is reported at once
    // rather than after a pointless wait.
    let wait = if obs_running() {
        CONNECT_FAST
    } else {
        Duration::from_millis(0)
    };
    let Some(mut client) = try_connect(port, wait) else {
        return Ok(None);
    };
    client.identify(password.as_deref())?;
    Ok(Some(client))
}

/// What the background thread does once a just-started OBS answers.
#[derive(Clone, Copy)]
enum OnReady {
    /// Keep the last N seconds of gameplay in memory for the next press.
    ReplayBuffer(u64),
    /// Start recording without waiting for another press.
    Record,
}

fn launch_stamp() -> &'static Mutex<Option<Instant>> {
    static LAUNCHED: std::sync::OnceLock<Mutex<Option<Instant>>> = std::sync::OnceLock::new();
    LAUNCHED.get_or_init(|| Mutex::new(None))
}

/// True while an OBS started by the deck has not answered yet, so the next
/// press waits for it instead of trying to launch a second copy.
fn obs_is_starting() -> bool {
    let Ok(stamp) = launch_stamp().lock() else {
        return false;
    };
    stamp.is_some_and(|started| started.elapsed() < STARTING_GRACE)
}

/// Starts OBS and answers at once. Waiting for its WebSocket server happens on
/// a background thread, so a cold start never holds up the keypad.
fn start_obs(on_ready: OnReady) -> Result<String, String> {
    if obs_is_starting() {
        return Ok(OBS_STARTING.to_string());
    }
    let exe = obs_executable().ok_or_else(|| {
        "OBS Studio is not installed in the usual Program Files folder".to_string()
    })?;
    if obs_running() {
        return Err(server_off_error());
    }

    enable_websocket()?;
    // The deck closes OBS again when the game profile is left, so its "confirm
    // on exit" question would only leave a dialog behind.
    if let Err(error) = disable_exit_prompt() {
        crate::logging::warn(error);
    }
    // OBS builds the replay buffer while it starts, never on request, so the
    // profile has to ask for it before the launch.
    if let OnReady::ReplayBuffer(seconds) = on_ready {
        if let Err(error) = write_replay_settings(seconds) {
            crate::logging::warn(error);
        }
    }
    launch_obs(&exe)?;
    if let Ok(mut stamp) = launch_stamp().lock() {
        *stamp = Some(Instant::now());
    }
    crate::logging::info(format!("OBS started for the deck: {}", exe.display()));

    thread::spawn(move || {
        let ready = (|| -> Result<(), String> {
            let config = server_config();
            let port = config
                .as_ref()
                .map(|server| server.port)
                .unwrap_or(DEFAULT_PORT);
            let password = config.as_ref().and_then(|server| server.password.clone());

            let mut client = try_connect(port, CONNECT_COLD).ok_or_else(|| {
                "OBS started but its WebSocket server did not answer".to_string()
            })?;
            client.identify(password.as_deref())?;
            match on_ready {
                OnReady::ReplayBuffer(_) => start_buffer_ready(&mut client),
                OnReady::Record => client.request("StartRecord", json!({})).map(|_| ()),
            }
        })();

        match ready {
            Ok(()) => crate::logging::info("OBS is ready for the deck"),
            Err(error) => crate::logging::warn(format!("OBS did not become ready: {}", error)),
        }
        if let Ok(mut stamp) = launch_stamp().lock() {
            *stamp = None;
        }
    });

    Ok(match on_ready {
        OnReady::ReplayBuffer(seconds) => format!(
            "Starting OBS — the last {}s will be kept; press again in a few seconds to save the clip",
            seconds
        ),
        OnReady::Record => "Starting OBS — recording begins as soon as it is up".to_string(),
    })
}

fn recording_active(client: &mut Client) -> Result<bool, String> {
    let data = client.request("GetRecordStatus", json!({}))?;
    Ok(data["outputActive"].as_bool().unwrap_or(false))
}

fn output_active(client: &mut Client, request: &str) -> bool {
    client
        .request(request, json!({}))
        .ok()
        .and_then(|data| data["outputActive"].as_bool())
        .unwrap_or(false)
}

/// True while OBS is loading, when it turns every request away.
fn is_starting(error: &str) -> bool {
    error.to_ascii_lowercase().contains("not ready")
}

/// `None` when OBS has no replay buffer output at all, which only happens when
/// it was started with the buffer switched off.
fn replay_status(client: &mut Client) -> Result<Option<bool>, String> {
    match client.request("GetReplayBufferStatus", json!({})) {
        Ok(data) => Ok(Some(data["outputActive"].as_bool().unwrap_or(false))),
        Err(error) if error.to_ascii_lowercase().contains("not available") => Ok(None),
        Err(error) => Err(error),
    }
}

/// Starts the buffer, retrying while OBS is still bringing its outputs up.
fn start_buffer_ready(client: &mut Client) -> Result<(), String> {
    let mut last = String::new();
    for _ in 0..6 {
        match client.request("StartReplayBuffer", json!({})) {
            Ok(_) => return Ok(()),
            Err(error) => {
                if error.to_ascii_lowercase().contains("already") {
                    return Ok(());
                }
                last = error;
            }
        }
        thread::sleep(Duration::from_millis(1500));
    }
    Err(format!("OBS could not start the replay buffer: {}", last))
}

/// Value of `key` inside `[section]` of an INI text.
fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let header = format!("[{}]", section);
    let mut inside = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed.eq_ignore_ascii_case(&header);
            continue;
        }
        if !inside {
            continue;
        }
        if let Some((name, value)) = trimmed.split_once('=') {
            if name.trim().eq_ignore_ascii_case(key) {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

/// Sets `key=value` in one `[section]`, adding the key or the section when OBS
/// has not written it yet.
fn set_ini_value(text: &str, section: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let header = format!("[{}]", section);
    let entry = format!("{}={}", key, value);

    match lines
        .iter()
        .position(|line| line.trim().eq_ignore_ascii_case(&header))
    {
        Some(start) => {
            let end = lines
                .iter()
                .enumerate()
                .skip(start + 1)
                .find(|(_, line)| line.trim_start().starts_with('['))
                .map(|(index, _)| index)
                .unwrap_or(lines.len());
            let existing = lines[start + 1..end].iter().position(|line| {
                line.split_once('=')
                    .map(|(name, _)| name.trim().eq_ignore_ascii_case(key))
                    .unwrap_or(false)
            });
            match existing {
                Some(offset) => lines[start + 1 + offset] = entry,
                None => lines.insert(end, entry),
            }
        }
        None => {
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(header);
            lines.push(entry);
        }
    }

    let mut text = lines.join("\r\n");
    text.push_str("\r\n");
    text
}

/// Turns OBS's "Confirm on exit" off in its own settings, so the deck can close
/// OBS when a profile is left without a dialog standing in the way. Written only
/// before a launch: OBS rewrites `user.ini` when it exits.
fn disable_exit_prompt() -> Result<(), String> {
    let Some(root) = obs_appdata() else {
        return Ok(());
    };
    let path = root.join("user.ini");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    if ini_value(&text, "General", "ConfirmOnExit").as_deref() == Some("false") {
        return Ok(());
    }
    let text = set_ini_value(&text, "General", "ConfirmOnExit", "false");
    std::fs::write(&path, text)
        .map_err(|error| format!("cannot turn OBS's exit prompt off: {}", error))
}

/// The profile OBS loads next, taken from its own `user.ini`.
fn profile_file() -> Option<PathBuf> {
    let root = obs_appdata()?;
    let user = std::fs::read_to_string(root.join("user.ini")).ok()?;
    let name = ini_value(&user, "Basic", "ProfileDir")
        .or_else(|| ini_value(&user, "Basic", "Profile"))
        .filter(|name| !name.trim().is_empty())?;
    Some(
        root.join("basic")
            .join("profiles")
            .join(name.trim())
            .join("basic.ini"),
    )
}

/// Turns OBS's replay buffer on in its profile, so the output exists the next
/// time OBS starts. OBS only builds that output while starting, so a running
/// OBS cannot be given one on request.
fn write_replay_settings(seconds: u64) -> Result<(), String> {
    let Some(path) = profile_file() else {
        return Ok(());
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let mut text = text;
    for section in ["SimpleOutput", "AdvOut"] {
        text = set_ini_value(&text, section, "RecRB", "true");
        text = set_ini_value(&text, section, "RecRBTime", &seconds.to_string());
    }
    std::fs::write(&path, text)
        .map_err(|error| format!("cannot turn OBS's replay buffer on: {}", error))
}

/// Keeps OBS's own copy of the profile in step with the length a button asks
/// for, so the setting survives OBS's next write.
fn remember_buffer_length(client: &mut Client, seconds: u64) {
    // Only one output mode can exist, so the request for the other category is
    // expected to fail and is ignored.
    for category in ["SimpleOutput", "AdvOut"] {
        let _ = client.request(
            "SetProfileParameter",
            json!({
                "parameterCategory": category,
                "parameterName": "RecRB",
                "parameterValue": "true"
            }),
        );
        let _ = client.request(
            "SetProfileParameter",
            json!({
                "parameterCategory": category,
                "parameterName": "RecRBTime",
                "parameterValue": seconds.to_string()
            }),
        );
    }
    if let Err(error) = write_replay_settings(seconds) {
        crate::logging::warn(error);
    }
}

fn last_replay_path(client: &mut Client) -> String {
    client
        .request("GetLastReplayBufferReplay", json!({}))
        .ok()
        .and_then(|data| data["savedReplayPath"].as_str().map(str::to_string))
        .unwrap_or_default()
}

fn save_clip_now(client: &mut Client) -> Result<String, String> {
    // The save itself answers at once, and OBS only names the new file once the
    // muxer is done, so the previous name is remembered to spot the new one.
    let before = last_replay_path(client);
    client.request("SaveReplayBuffer", json!({}))?;

    let mut path = before.clone();
    for _ in 0..15 {
        thread::sleep(Duration::from_millis(200));
        let current = last_replay_path(client);
        if !current.is_empty() && current != before {
            path = current;
            break;
        }
    }

    Ok(if path.is_empty() {
        "Clip saved".to_string()
    } else {
        format!("Clip saved: {}", file_name(&path))
    })
}

fn restarting() -> &'static AtomicBool {
    static RESTARTING: AtomicBool = AtomicBool::new(false);
    &RESTARTING
}

/// An OBS that is open without a replay buffer only gets one by restarting once.
/// Nothing live is ever cut: a stream or a recording gets an explanation
/// instead, and the restart itself happens in the background.
fn restart_with_replay_buffer(client: &mut Client, seconds: u64) -> Result<String, String> {
    // A stream or a recording keeps running: restarting OBS would cut it off,
    // so the user is asked to do it themselves.
    if output_active(client, "GetStreamStatus") || recording_active(client)? {
        return Err(
            "OBS is open without its Replay Buffer: turn it on in OBS → Settings → Output, or close OBS and press again"
                .to_string(),
        );
    }
    if restarting().swap(true, Ordering::SeqCst) {
        return Ok("OBS is restarting for its replay buffer — press again in a few seconds".to_string());
    }

    thread::spawn(move || {
        // The exit prompt is skipped because nothing is being recorded or
        // streamed; OBS writes its profile again while leaving, so the setting
        // is written by the launch that follows.
        let _ = Command::new("taskkill")
            .args(["/IM", "obs64.exe", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        let deadline = Instant::now() + Duration::from_secs(20);
        while obs_running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(300));
        }
        if obs_running() {
            crate::logging::warn("OBS did not close, so its replay buffer could not be turned on");
        } else if let Err(error) = start_obs(OnReady::ReplayBuffer(seconds)) {
            crate::logging::warn(error);
        }
        restarting().store(false, Ordering::SeqCst);
    });

    Ok("Turning OBS's Replay Buffer on — OBS restarts once, then press again to save clips"
        .to_string())
}

/// Keeps the last `seconds` of gameplay and saves it as a clip file. A closed
/// OBS is started in the background, so the press answers at once.
pub fn save_clip(seconds: u64) -> Result<String, String> {
    let seconds = seconds.clamp(5, 300);
    let Some(mut client) = connect_now()? else {
        return start_obs(OnReady::ReplayBuffer(seconds));
    };

    remember_buffer_length(&mut client, seconds);

    let status = match replay_status(&mut client) {
        Ok(status) => status,
        // OBS answers "not ready" until its outputs are loaded, which is a
        // moment's wait rather than a failure.
        Err(error) if is_starting(&error) => return Ok(OBS_STARTING.to_string()),
        Err(error) => return Err(error),
    };

    match status {
        Some(true) => save_clip_now(&mut client),
        // Nothing has been recorded yet when the buffer was just started, so
        // this press only starts it; the next press saves a real clip.
        Some(false) => {
            client
                .request("StartReplayBuffer", json!({}))
                .map_err(|error| format!("OBS could not start the replay buffer: {}", error))?;
            Ok(format!(
                "OBS is keeping the last {}s — press again to save the clip",
                seconds
            ))
        }
        None => restart_with_replay_buffer(&mut client, seconds),
    }
}

/// Stops the replay buffer, so nothing more is kept in memory (and nothing
/// else can be saved) until a Save Clip press turns it back on.
pub fn stop_replay_buffer() -> Result<String, String> {
    let Some(mut client) = connect_now()? else {
        return Ok("OBS is not running — no replay buffer to stop".to_string());
    };

    let status = match replay_status(&mut client) {
        Ok(status) => status,
        Err(error) if is_starting(&error) => return Ok(OBS_STARTING.to_string()),
        Err(error) => return Err(error),
    };

    match status {
        Some(true) => {
            client.request("StopReplayBuffer", json!({}))?;
            Ok("Replay buffer stopped — nothing new is kept until Save Clip starts it again"
                .to_string())
        }
        Some(false) => Ok("OBS's replay buffer is already stopped".to_string()),
        None => Ok("OBS has no replay buffer in this profile — Save Clip turns it on".to_string()),
    }
}

pub fn start_recording() -> Result<String, String> {
    let Some(mut client) = connect_now()? else {
        return start_obs(OnReady::Record);
    };
    if recording_active(&mut client)? {
        return Ok("OBS is already recording".to_string());
    }
    client.request("StartRecord", json!({}))?;
    Ok("Recording started".to_string())
}

pub fn stop_recording() -> Result<String, String> {
    let Some(mut client) = connect_now()? else {
        return if obs_running() {
            Err(server_off_error())
        } else {
            Ok("OBS is not running — nothing is recording".to_string())
        };
    };
    if !recording_active(&mut client)? {
        return Ok("OBS is not recording".to_string());
    }
    let data = client.request("StopRecord", json!({}))?;
    let path = data["outputPath"].as_str().unwrap_or("");
    Ok(if path.is_empty() {
        "Recording saved".to_string()
    } else {
        format!("Recording saved: {}", file_name(path))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// One server frame, unmasked, the way OBS writes it.
    fn send(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
        let mut frame = vec![0x80 | opcode];
        if payload.len() < 126 {
            frame.push(payload.len() as u8);
        } else {
            frame.push(126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        stream.write_all(&frame).unwrap();
    }

    /// One client frame, masked as the protocol requires.
    fn receive(stream: &mut TcpStream) -> String {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).unwrap();
        let masked = head[1] & 0x80 != 0;
        let mut length = (head[1] & 0x7f) as usize;
        if length == 126 {
            let mut extended = [0u8; 2];
            stream.read_exact(&mut extended).unwrap();
            length = u16::from_be_bytes(extended) as usize;
        }
        let mut mask = [0u8; 4];
        if masked {
            stream.read_exact(&mut mask).unwrap();
        }
        let mut payload = vec![0u8; length];
        stream.read_exact(&mut payload).unwrap();
        if masked {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        String::from_utf8(payload).unwrap()
    }

    /// The whole exchange the deck needs: upgrade, password handshake, then a
    /// request whose answer carries the data.
    #[test]
    fn talks_to_a_websocket_server_that_asks_for_a_password() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: c29tZS1rZXk=\r\n\r\n",
                )
                .unwrap();
            send(
                &mut stream,
                0x1,
                br#"{"op":0,"d":{"obsWebSocketVersion":"5.5.2","rpcVersion":1,"authentication":{"challenge":"chal","salt":"salt"}}}"#,
            );

            let identify: Value = serde_json::from_str(&receive(&mut stream)).unwrap();
            assert_eq!(identify["op"], 1);
            assert!(identify["d"]["authentication"].as_str().is_some());
            send(&mut stream, 0x1, br#"{"op":2,"d":{"negotiatedRpcVersion":1}}"#);

            let request: Value = serde_json::from_str(&receive(&mut stream)).unwrap();
            assert_eq!(request["d"]["requestType"], "StartReplayBuffer");
            let answer = json!({
                "op": 7,
                "d": {
                    "requestType": "StartReplayBuffer",
                    "requestId": request["d"]["requestId"],
                    "requestStatus": { "result": true, "code": 100 },
                    "responseData": { "savedReplayPath": "C:\\clips\\clip.mp4" }
                }
            });
            send(&mut stream, 0x1, answer.to_string().as_bytes());
        });

        let mut client = try_connect(port, Duration::from_secs(2)).expect("websocket upgrade");
        client.identify(Some("password")).expect("identify");
        let data = client
            .request("StartReplayBuffer", json!({}))
            .expect("request");
        assert_eq!(data["savedReplayPath"], "C:\\clips\\clip.mp4");
        server.join().unwrap();
    }
}
