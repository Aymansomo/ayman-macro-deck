//! KeyboardManager — native keyboard engine.
//!
//! Isolation model:
//! - Macros are dispatched from `DeviceKeyEvent`s produced by the Raw Input
//!   manager, which verifies the originating `HANDLE` belongs to the selected
//!   USB keypad. The main keyboard can never trigger a macro.
//! - A helper hook (ayman_hook.dll) hides a bound key only when the Raw Input
//!   record for that key says the selected keypad sent it. Keys from the main
//!   keyboard pass untouched, so the same key keeps typing on that keyboard.
//! - Actions still run through the one existing `actions::run_button` engine.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{Emitter, Manager};
use crate::device::DeviceKeyEvent;
use crate::keyid::KeyId;
use crate::models::{AppConfig, ButtonAction, MacroButton};
use crate::shortcut::Shortcut;
use crate::state::AppCore;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutInfo {
    pub shortcut: String,
    pub button_id: String,
    pub button_name: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardStatus {
    pub running: bool,
    pub paused: bool,
    pub error: Option<String>,
    pub shortcut_count: usize,
    pub shortcuts: Vec<ShortcutInfo>,
    /// Events seen by the low-level observer (diagnostics only).
    pub events_seen: u64,
    /// Macros dispatched from the selected Raw Input device.
    pub triggers: u64,
}

#[derive(Clone, Debug)]
struct Binding {
    button_id: String,
    button_name: String,
}

/// Bound deck keys are hidden by the helper hook so they never type.
static SUPPRESS_BOUND_KEYS: AtomicBool = AtomicBool::new(true);

static DEVICE_TESTING: AtomicBool = AtomicBool::new(false);
static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Installs the keypad key filter on the calling thread (the Raw Input thread,
/// which pumps messages). The helper DLL runs a `WH_KEYBOARD` hook in other
/// programs; it hides a bound key only when the Raw Input record of that key
/// says the selected keypad sent it.
pub fn install_observer_hook() -> Result<(), String> {
    crate::keyfilter::install_hook()?;
    HOOK_ACTIVE.store(true, Ordering::SeqCst);
    crate::logging::info("keypad key filter installed");
    Ok(())
}

pub fn uninstall_observer_hook() {
    if HOOK_ACTIVE.swap(false, Ordering::SeqCst) {
        crate::keyfilter::uninstall_hook();
        crate::logging::info("keypad key filter removed");
    }
}

pub fn hook_active() -> bool {
    HOOK_ACTIVE.load(Ordering::SeqCst)
}

/// Publishes capture state (bound keys + on/off) to the helper hook.
pub fn sync_filter_enabled() {
    let paused = CONTEXT
        .get()
        .map(|context| context.paused.load(Ordering::SeqCst))
        .unwrap_or(false);
    let enabled = SUPPRESS_BOUND_KEYS.load(Ordering::SeqCst)
        && !DEVICE_TESTING.load(Ordering::SeqCst)
        && !paused;
    crate::keyfilter::set_capture(enabled);
}

/// Publishes the bound keys and capture state. Called after the shared memory
/// block is created and after every shortcut reload.
pub fn publish_filter() {
    if let Some(context) = CONTEXT.get() {
        let captured = context.swallow.lock().unwrap().clone();
        crate::keyfilter::set_bound(&captured);
    }
    sync_filter_enabled();
}

pub fn set_suppress_bound_keys(suppress: bool) {
    SUPPRESS_BOUND_KEYS.store(suppress, Ordering::SeqCst);
    sync_filter_enabled();
    crate::logging::info(if suppress {
        "bound deck keys are captured: they run their macro and never type"
    } else {
        "bound deck keys type normally again"
    });
}

/// The device test needs the keypad's keys to reach Raw Input, so bound keys
/// are not hidden while it runs.
pub fn set_device_testing(testing: bool) {
    DEVICE_TESTING.store(testing, Ordering::SeqCst);
    sync_filter_enabled();
}

/// Shared state of the keyboard engine: shown shortcuts, the bound keys that
/// are hidden, and pause/diagnostic counters.
struct HookContext {
    /// Bindings are kept only so the UI can display configured shortcuts.
    bindings: Mutex<HashMap<Shortcut, Binding>>,
    /// `(scan, extended)` of keys bound to macros.
    swallow: Mutex<HashSet<(u16, bool)>>,
    events: AtomicU64,
    paused: AtomicBool,
}

impl HookContext {
    fn new() -> Self {
        Self {
            bindings: Mutex::new(HashMap::new()),
            swallow: Mutex::new(HashSet::new()),
            events: AtomicU64::new(0),
            paused: AtomicBool::new(false),
        }
    }
}

static CONTEXT: OnceLock<Arc<HookContext>> = OnceLock::new();

/// Physical keys the hook must hide: enabled buttons with real actions whose
/// trigger (or pinned physical key) is a bare, unmodified key.
fn capture_keys(core: &AppCore) -> HashSet<(u16, bool)> {
    let config = core.config();
    let Some(profile) = config.active_profile(core.gaming()) else {
        return HashSet::new();
    };

    let page = core.page_for(&profile.id);
    let mut keys = HashSet::new();
    for button in profile.buttons_for_page(page.as_deref()) {
        if !button.enabled || !button.has_actions() {
            continue;
        }
        if let Some(scan) = button
            .physical_key_id
            .as_deref()
            .and_then(KeyId::parse)
            .and_then(|key| key.scan())
        {
            keys.insert(scan);
        }
        let Ok(Some(shortcut)) = button.effective_trigger() else {
            continue;
        };
        if shortcut.ctrl || shortcut.alt || shortcut.shift || shortcut.win {
            // A modified shortcut must never hide the bare key.
            continue;
        }
        if let Some(scan) = shortcut.key.scan() {
            keys.insert(scan);
        }
    }
    keys
}

fn build_bindings(core: &AppCore) -> (HashMap<Shortcut, Binding>, Vec<String>) {
    let config = core.config();
    let page = config
        .active_profile(core.gaming())
        .and_then(|profile| core.page_for(&profile.id));
    build_bindings_for(&config, core.gaming(), page.as_deref())
}

/// The single definition of "this physical key runs a button": physical identity
/// wins over labels and NumLock, then the configured trigger, then the legacy
/// numeric key. The open page's buttons answer first, so a folder can rebind a
/// key while the main page keeps its own assignment.
pub fn find_button_for_key(
    config: &AppConfig,
    gaming: bool,
    page: Option<&str>,
    key: &KeyId,
) -> Option<MacroButton> {
    let profile = config.active_profile(gaming)?;
    profile
        .buttons_for_page(page)
        .into_iter()
        .find(|button| button_matches_key(button, key))
        .cloned()
}

fn button_matches_key(button: &MacroButton, key: &KeyId) -> bool {
    if !button.enabled {
        return false;
    }
    if let Some(id) = button.physical_key_id.as_deref().and_then(KeyId::parse) {
        if id == *key {
            return true;
        }
    }
    let trigger_match = button
        .effective_trigger()
        .ok()
        .flatten()
        .map(|shortcut| key.matches_shortcut(&shortcut))
        .unwrap_or(false);
    let legacy = key.legacy_key();
    trigger_match || legacy.is_some() && button.key == legacy
}

fn build_bindings_for(
    config: &crate::models::AppConfig,
    gaming: bool,
    page: Option<&str>,
) -> (HashMap<Shortcut, Binding>, Vec<String>) {
    let mut bindings: HashMap<Shortcut, Binding> = HashMap::new();
    let mut problems: Vec<String> = Vec::new();

    let Some(profile) = config.active_profile(gaming) else {
        return (bindings, problems);
    };
    let active_profile_id = profile.id.clone();

    // Page buttons shadow the profile's own buttons for the same key, so a
    // folder can take over a key without the main page complaining.
    let page_buttons: Vec<&MacroButton> = page
        .and_then(|id| profile.page(id))
        .map(|page| page.buttons.iter().collect())
        .unwrap_or_default();
    let page_triggers: HashSet<Shortcut> = page_buttons
        .iter()
        .filter_map(|button| button.effective_trigger().ok().flatten())
        .collect();

    for button in page_buttons.into_iter().chain(profile.buttons.iter().filter(|button| {
        button
            .effective_trigger()
            .ok()
            .flatten()
            .map(|shortcut| !page_triggers.contains(&shortcut))
            .unwrap_or(true)
    })) {
        if !button.enabled {
            continue;
        }

        match button.effective_trigger() {
            Ok(Some(shortcut)) => {
                if bindings.contains_key(&shortcut) {
                    problems.push(format!(
                        "{} is bound twice in profile \"{}\"",
                        shortcut, profile.name
                    ));
                    continue;
                }
                bindings.insert(
                    shortcut,
                    Binding {
                        button_id: button.id.clone(),
                        button_name: button.name.clone(),
                    },
                );
            }
            Ok(None) => {}
            Err(error) => problems.push(format!("button \"{}\": {}", button.name, error)),
        }
    }

    // Profile-switch and mode-toggle buttons stay reachable from every profile
    // so a keypad key can always jump to another profile. `find_button` already
    // looks across all profiles, so these bindings dispatch the original button.
    // The active profile owns its keys; only unused triggers are borrowed.
    for other in &config.profiles {
        if other.id == active_profile_id {
            continue;
        }
        for button in &other.buttons {
            if !button.enabled || !crate::actions::is_mode_action(button) {
                continue;
            }
            let Ok(Some(shortcut)) = button.effective_trigger() else {
                continue;
            };
            if bindings.contains_key(&shortcut) {
                continue;
            }
            bindings.insert(
                shortcut,
                Binding {
                    button_id: button.id.clone(),
                    button_name: button.name.clone(),
                },
            );
        }
    }

    (bindings, problems)
}

pub struct KeyboardManager {
    core: Arc<AppCore>,
    context: Arc<HookContext>,
    running: AtomicBool,
    error: Mutex<Option<String>>,
    device_receiver: Mutex<Option<Receiver<DeviceKeyEvent>>>,
    device_worker: Mutex<Option<JoinHandle<()>>>,
    device_triggers: Arc<AtomicU64>,
    pressed: Arc<Mutex<HashSet<(String, String)>>>,
    shutdown: Arc<AtomicBool>,
}

impl KeyboardManager {
    pub fn new(core: Arc<AppCore>, device_receiver: Receiver<DeviceKeyEvent>) -> Arc<Self> {
        let context = Arc::new(HookContext::new());
        let _ = CONTEXT.set(context.clone());
        Arc::new(Self {
            core,
            context,
            running: AtomicBool::new(false),
            error: Mutex::new(None),
            device_receiver: Mutex::new(Some(device_receiver)),
            device_worker: Mutex::new(None),
            device_triggers: Arc::new(AtomicU64::new(0)),
            pressed: Arc::new(Mutex::new(HashSet::new())),
            shutdown: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Starts the action worker and loads the shortcuts. The low-level hook
    /// itself is installed by the Raw Input listener thread, which owns the
    /// Raw Input window the hook pumps for device attribution.
    pub fn start(&self) -> Result<(), String> {
        if self.running.load(Ordering::SeqCst) {
            return Ok(());
        }

        // The device worker is the only macro dispatch path.
        if let Some(receiver) = self.device_receiver.lock().unwrap().take() {
            let manager = self.core.clone();
            let triggers = self.device_triggers.clone();
            let pressed = self.pressed.clone();
            let shutdown = self.shutdown.clone();
            let handle = thread::Builder::new()
                .name("deck-device-actions".to_string())
                .spawn(move || device_worker_loop(manager, receiver, triggers, pressed, shutdown))
                .map_err(|e| format!("cannot start device action worker: {}", e))?;
            *self.device_worker.lock().unwrap() = Some(handle);
        }

        self.running.store(true, Ordering::SeqCst);
        *self.error.lock().expect("error lock poisoned") = None;
        let count = self.reload()?;
        crate::logging::info(format!(
            "keyboard engine ready; {} configured shortcut(s)",
            count
        ));
        Ok(())
    }

    pub fn stop(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        self.pressed.lock().unwrap().clear();
        crate::logging::info("keyboard engine stopped");
    }

    /// Rebuilds the shown shortcuts and the set of keys the hook captures.
    pub fn reload(&self) -> Result<usize, String> {
        let (bindings, problems) = build_bindings(&self.core);
        for problem in &problems {
            crate::logging::warn(format!("shortcut: {}", problem));
        }
        let count = bindings.len();
        *self
            .context
            .bindings
            .lock()
            .expect("bindings lock poisoned") = bindings;
        let captured = capture_keys(&self.core);
        {
            let mut swallow = self.context.swallow.lock().expect("capture lock poisoned");
            if *swallow != captured {
                let mut keys: Vec<(u16, bool)> = captured.iter().copied().collect();
                keys.sort();
                crate::logging::info(format!(
                    "hidden deck keys: {}",
                    keys.iter()
                        .map(|(scan, extended)| format!(
                            "{:02X}{}",
                            scan,
                            if *extended { "E0" } else { "" }
                        ))
                        .collect::<Vec<_>>()
                        .join(" ")
                ));
            }
            *swallow = captured.clone();
        }
        crate::keyfilter::set_bound(&captured);
        sync_filter_enabled();
        Ok(count)
    }

    pub fn set_paused(&self, paused: bool) {
        self.context.paused.store(paused, Ordering::SeqCst);
        if !paused {
            self.pressed.lock().unwrap().clear();
        }
        sync_filter_enabled();
        crate::logging::info(if paused {
            "macro engine paused"
        } else {
            "macro engine resumed"
        });
    }

    pub fn paused(&self) -> bool {
        self.context.paused.load(Ordering::SeqCst)
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn status(&self) -> KeyboardStatus {
        let bindings = self.context.bindings.lock().expect("bindings lock poisoned");
        let mut shortcuts: Vec<ShortcutInfo> = bindings
            .iter()
            .map(|(shortcut, binding)| ShortcutInfo {
                shortcut: shortcut.to_string(),
                button_id: binding.button_id.clone(),
                button_name: binding.button_name.clone(),
            })
            .collect();
        shortcuts.sort_by(|a, b| a.shortcut.cmp(&b.shortcut));

        KeyboardStatus {
            running: self.running.load(Ordering::SeqCst) && hook_active(),
            paused: self.paused(),
            error: self.error.lock().expect("error lock poisoned").clone(),
            shortcut_count: shortcuts.len(),
            shortcuts,
            events_seen: self.context.events.load(Ordering::Relaxed),
            triggers: self.device_triggers.load(Ordering::SeqCst),
        }
    }

    /// Runs a button exactly like a physical key press. Used by the phone
    /// remote and tests; every entry point shares the one ActionEngine.
    pub fn dispatch_button(&self, button_id: &str) -> Vec<String> {
        let Some(button) = self.core.find_button(button_id) else {
            return vec![format!("button {} not found", button_id)];
        };
        if !button.enabled {
            return vec![format!("button {} is disabled", button.name)];
        }

        // Gaming mode is sticky: running a button never drops the deck back to
        // the Normal profile. Only an explicit profile switch / mode toggle
        // changes it.
        let results = crate::actions::run_button(&self.core, &button);
        let _ = self.reload();
        results
    }
}

fn device_worker_loop(
    core: Arc<AppCore>,
    receiver: Receiver<DeviceKeyEvent>,
    triggers: Arc<AtomicU64>,
    pressed: Arc<Mutex<HashSet<(String, String)>>>,
    shutdown: Arc<AtomicBool>,
) {
    // A swallowed key can also arrive through Raw Input; run its macro once.
    let mut last_fired: HashMap<String, Instant> = HashMap::new();
    // Buttons with long-press actions that are currently held down.
    let mut pending: HashMap<String, PendingPress> = HashMap::new();
    // Hold-to-reroll Random Game keys held down right now.
    let mut rerolls: HashMap<String, PendingReroll> = HashMap::new();
    // Keyboard Shortcut keys that keep repeating while held down.
    let mut repeats: HashMap<String, PendingRepeat> = HashMap::new();

    for event in receiver {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        if core.app().state::<Arc<KeyboardManager>>().paused() {
            // A held repeat key stops when the engine is paused. Its key-up
            // may never be seen while paused, so drop the state here.
            for (_, repeat) in repeats.drain() {
                repeat.stop.store(true, Ordering::SeqCst);
                if let Some(worker) = repeat.worker {
                    let _ = worker.join();
                }
            }
            continue;
        }

        let slot = format!("{}|{}", event.device_id, event.key_id);

        if event.down {
            if !pressed
                .lock()
                .unwrap()
                .insert((event.device_id.clone(), event.key_id.clone()))
            {
                continue;
            }
        } else {
            pressed
                .lock()
                .unwrap()
                .remove(&(event.device_id.clone(), event.key_id.clone()));

            // Auto-repeat while held: the key came up, stop sending.
            if let Some(repeat) = repeats.remove(&slot) {
                repeat.stop.store(true, Ordering::SeqCst);
                if let Some(worker) = repeat.worker {
                    let _ = worker.join();
                }
                crate::logging::info(format!(
                    "{} on {} -> {} (repeat, held {} ms)",
                    event.key_id,
                    event.device_id,
                    repeat.button_name,
                    repeat.started.elapsed().as_millis()
                ));
                continue;
            }

            // Hold-to-reroll Random Game: stop the rolling, then launch the
            // game that was on the monitor when the key came up.
            if let Some(reroll) = rerolls.remove(&slot) {
                reroll.stop.store(true, Ordering::SeqCst);
                if let Some(worker) = reroll.worker {
                    let _ = worker.join();
                }
                let picked = reroll.chosen.lock().ok().and_then(|chosen| chosen.clone());
                let held = reroll.started.elapsed();
                crate::logging::info(format!(
                    "{} on {} -> {} (reroll, held {} ms)",
                    event.key_id,
                    event.device_id,
                    reroll.button.name,
                    held.as_millis()
                ));
                if let Some(picked) = picked {
                    let launch = crate::actions::reroll_launch_action(&reroll.action, &picked);
                    fire_actions(
                        &core,
                        &reroll.button,
                        &[launch],
                        &event.device_id,
                        &event.key_id,
                        false,
                    );
                    triggers.fetch_add(1, Ordering::SeqCst);
                    core.emit_state(&core.app().state::<Arc<KeyboardManager>>().status());
                }
                continue;
            }

            // A button with long-press actions waits for the release: a short
            // tap runs its normal actions, a hold runs the second set.
            if let Some(pending) = pending.remove(&slot) {
                let held = pending.started.elapsed();
                let long_press = held >= long_press_threshold(&pending.button);
                // A short press asks the shared toggle helper, so a 2nd state
                // answers on the keypad too instead of always running Tap.
                let pressed;
                let actions: &[ButtonAction] = if long_press {
                    pending.button.long_press_actions.as_slice()
                } else {
                    pressed = crate::actions::press_actions(&core, &pending.button);
                    pressed.as_slice()
                };
                crate::logging::info(format!(
                    "{} on {} -> {} ({}, held {} ms)",
                    event.key_id,
                    event.device_id,
                    pending.button.name,
                    if long_press { "long press" } else { "press" },
                    held.as_millis()
                ));
                fire_actions(
                    &core,
                    &pending.button,
                    actions,
                    &event.device_id,
                    &event.key_id,
                    long_press,
                );
                triggers.fetch_add(1, Ordering::SeqCst);
                core.emit_state(&core.app().state::<Arc<KeyboardManager>>().status());
            }
            continue;
        }

        let Some(key) = KeyId::parse(&event.key_id) else {
            crate::logging::warn(format!("unsupported physical key id: {}", event.key_id));
            continue;
        };

        let config = core.config();
        let Some(profile) = config.active_profile(core.gaming()) else {
            continue;
        };

        // Stable physical identity wins: labels and NumLock can change, but
        // scan code + extended flag cannot. Shared with the capture decision in
        // `device.rs` so a swallowed key always has a macro behind it.
        let page = core.page_for(&profile.id);
        let Some(button) = find_button_for_key(&config, core.gaming(), page.as_deref(), &key) else {
            crate::logging::info(format!(
                "no assignment for {} on {}",
                event.key_id, profile.name
            ));
            continue;
        };

        let now = Instant::now();
        if last_fired
            .get(&event.key_id)
            .is_some_and(|previous| now.duration_since(*previous) < Duration::from_millis(150))
        {
            continue;
        }
        last_fired.insert(event.key_id.clone(), now);

        // Hold-to-reroll Random Game: while the key is down a worker keeps
        // changing the name on the monitor; the release launches the last one.
        // Only look here: advancing the toggle happens once, when the press
        // actually runs below.
        let press_set = crate::actions::peek_actions(&core, &button);
        if let Some(action) = crate::actions::reroll_action(&press_set) {
            let games = crate::actions::reroll_games(&core.settings(), &action);
            if !games.is_empty() {
                let stop = Arc::new(AtomicBool::new(false));
                let chosen: Arc<Mutex<Option<crate::actions::GameEntry>>> =
                    Arc::new(Mutex::new(None));
                let handle = core.app().clone();
                let stop_thread = stop.clone();
                let chosen_thread = chosen.clone();
                // "Show popup" off in the editor: the reroll still works, but
                // no card is drawn on the monitor.
                let show_popup = crate::actions::action_show_popup(&action);
                let worker = thread::Builder::new()
                    .name("deck-reroll".to_string())
                    .spawn(move || {
                        loop {
                            let Some(game) = crate::actions::next_reroll_game(&games) else {
                                break;
                            };
                            if let Ok(mut slot) = chosen_thread.lock() {
                                *slot = Some(game.clone());
                            }
                            if show_popup {
                                if let Err(error) = crate::popup::show_random(
                                    &handle,
                                    &game.name,
                                    "Release to launch",
                                    crate::popup::RANDOM_SECS,
                                ) {
                                    crate::logging::warn(format!("reroll popup failed: {}", error));
                                    break;
                                }
                            }
                            for _ in 0..REROLL_STEPS {
                                if stop_thread.load(Ordering::SeqCst) {
                                    break;
                                }
                                thread::sleep(Duration::from_millis(REROLL_STEP_MS));
                            }
                            if stop_thread.load(Ordering::SeqCst) {
                                break;
                            }
                        }
                    });
                match worker {
                    Ok(worker) => {
                        rerolls.insert(
                            slot.clone(),
                            PendingReroll {
                                button: button.clone(),
                                action,
                                chosen,
                                stop,
                                worker: Some(worker),
                                started: now,
                            },
                        );
                        continue;
                    }
                    Err(error) => {
                        crate::logging::warn(format!("cannot start reroll worker: {}", error));
                    }
                }
            }
        }

        // Auto-repeat while held: a Keyboard Shortcut marked "Repeat while
        // held" runs all actions once now, then keeps sending the shortcut
        // while the key stays down. It answers on key-down, so it takes the
        // place of hold actions for this button.
        let press_set = crate::actions::peek_actions(&core, &button);
        if let Some(interval) = crate::actions::repeat_interval(&press_set) {
            let actions = crate::actions::press_actions(&core, &button);
            fire_actions(
                &core,
                &button,
                &actions,
                &event.device_id,
                &event.key_id,
                false,
            );
            triggers.fetch_add(1, Ordering::SeqCst);
            core.emit_state(&core.app().state::<Arc<KeyboardManager>>().status());

            let repeat_actions: Vec<ButtonAction> = actions
                .iter()
                .filter(|action| crate::actions::is_repeat_action(action))
                .cloned()
                .collect();
            let stop = Arc::new(AtomicBool::new(false));
            match spawn_repeat_worker(core.clone(), repeat_actions, interval, stop.clone()) {
                Ok(worker) => {
                    repeats.insert(
                        slot,
                        PendingRepeat {
                            button_name: button.name.clone(),
                            stop,
                            worker: Some(worker),
                            started: now,
                        },
                    );
                }
                Err(error) => {
                    crate::logging::warn(format!("cannot start repeat worker: {}", error));
                }
            }
            continue;
        }

        // Players expect a hold to be a second action, so these fire on release.
        if !button.long_press_actions.is_empty() {
            pending.insert(
                slot,
                PendingPress {
                    button: button.clone(),
                    started: now,
                },
            );
            continue;
        }

        // Toggle buttons alternate between `actions` and `alternate_actions`,
        // so the action set comes from the shared press helper.
        let actions = crate::actions::press_actions(&core, &button);
        fire_actions(
            &core,
            &button,
            &actions,
            &event.device_id,
            &event.key_id,
            false,
        );

        triggers.fetch_add(1, Ordering::SeqCst);
        // Gaming mode stays active until the user switches profile, so a key
        // pressed while gaming does not silently return to Normal.
        core.emit_state(&core.app().state::<Arc<KeyboardManager>>().status());
    }

    for (_, repeat) in repeats.drain() {
        repeat.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = repeat.worker {
            let _ = worker.join();
        }
    }
}

struct PendingPress {
    button: MacroButton,
    started: Instant,
}

/// How often a held Random Game key changes the game on the monitor.
const REROLL_STEP_MS: u64 = 25;
const REROLL_STEPS: usize = 16; // 16 × 25 ms = one new name every 400 ms

/// A hold-to-reroll Random Game key that is down right now.
struct PendingReroll {
    button: MacroButton,
    action: ButtonAction,
    chosen: Arc<Mutex<Option<crate::actions::GameEntry>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    started: Instant,
}

/// A Keyboard Shortcut key held down that repeats until release.
struct PendingRepeat {
    button_name: String,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    started: Instant,
}

/// Sends the repeat actions again and again until `stop` is set or the engine
/// is paused. The first press has already been sent by the worker loop.
fn spawn_repeat_worker(
    core: Arc<AppCore>,
    actions: Vec<ButtonAction>,
    interval: Duration,
    stop: Arc<AtomicBool>,
) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("deck-repeat".to_string())
        .spawn(move || loop {
            let mut slept = Duration::ZERO;
            while slept < interval {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let step = (interval - slept).min(Duration::from_millis(15));
                thread::sleep(step);
                slept += step;
            }
            if stop.load(Ordering::SeqCst) {
                return;
            }
            if core.app().state::<Arc<KeyboardManager>>().paused() {
                return;
            }
            for action in &actions {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let params = serde_json::Value::Object(action.params.clone());
                if let Err(error) = crate::actions::execute(&action.action_type, &params) {
                    crate::logging::warn(format!(
                        "repeat {} failed: {}",
                        action.action_type, error
                    ));
                }
            }
        })
}

/// How long a key must be held for its long-press actions (450 ms by default).
fn long_press_threshold(button: &MacroButton) -> Duration {
    Duration::from_millis(button.long_press_ms.unwrap_or(450).clamp(120, 5_000))
}

/// Runs one action set for a button and reports it to the UI. `held` is true
/// when the key was held for its long-press actions.
fn fire_actions(
    core: &Arc<AppCore>,
    button: &MacroButton,
    actions: &[ButtonAction],
    device_id: &str,
    key_id: &str,
    held: bool,
) -> Vec<String> {
    crate::logging::info(format!(
        "{} on {} -> {} ({})",
        key_id, device_id, button.name, button.id
    ));
    let _ = core.app().emit(
        "macro-action-started",
        serde_json::json!({
            "deviceId": device_id,
            "keyId": key_id,
            "buttonId": button.id,
            "buttonName": button.name,
        }),
    );

    let context = if held {
        crate::actions::RunContext::hold()
    } else {
        crate::actions::RunContext::tap()
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::actions::run_actions_with(core, actions, context)
    }));
    let results = match result {
        Ok(results) => results,
        Err(_) => vec!["internal error: action engine panicked".to_string()],
    };

    if let Err(error) = core.app().state::<Arc<KeyboardManager>>().reload() {
        crate::logging::warn(format!("cannot refresh shortcuts: {}", error));
    }

    let event_name = if results_have_error(&results) {
        "macro-action-error"
    } else {
        "macro-action-completed"
    };
    let _ = core.app().emit(
        event_name,
        serde_json::json!({
            "deviceId": device_id,
            "keyId": key_id,
            "buttonId": button.id,
            "buttonName": button.name,
            "results": results,
            "gamingMode": core.gaming(),
        }),
    );
    let _ = core.app().emit(
        "deck:triggered",
        serde_json::json!({
            "source": "device",
            "deviceId": device_id,
            "key": key_id,
            "buttonId": button.id,
            "buttonName": button.name,
            "results": results,
            "gamingMode": core.gaming(),
        }),
    );
    results
}

fn results_have_error(results: &[String]) -> bool {
    results.iter().any(|message| {
        let lower = message.to_ascii_lowercase();
        lower.contains("failed")
            || lower.contains("missing")
            || lower.contains("unknown action")
            || lower.contains("not found")
            || lower.contains("not a valid")
            || lower.contains("skipped")
            || lower.contains("panicked")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AppConfig, ButtonAction, MacroButton, Profile};


    #[test]
    fn action_errors_are_detected_for_ui_events() {
        assert!(results_have_error(&["Action x failed: boom".into()]));
        assert!(!results_have_error(&["Opened URL: https://example.com".into()]));
    }

    #[test]
    fn bindings_come_from_the_active_profile_only() {
        let config = AppConfig {
            active_profile_id: "n".into(),
            profiles: vec![
                Profile {
                    id: "g".into(),
                    name: "Gaming".into(),
                    buttons: vec![MacroButton {
                        id: "gb".into(),
                        key: Some(1),
                        name: "Gaming 1".into(),
                        actions: vec![ButtonAction {
                            action_type: "volume_up".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                Profile {
                    id: "n".into(),
                    name: "Normal".into(),
                    buttons: vec![MacroButton {
                        id: "nb".into(),
                        key: Some(2),
                        name: "Normal 2".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        assert_eq!(config.active_profile(false).unwrap().id, "n");
        assert_eq!(config.active_profile(true).unwrap().id, "g");
    }

    #[test]
    fn profile_switch_buttons_stay_bound_from_other_profiles() {
        let config = AppConfig {
            active_profile_id: "work".into(),
            profiles: vec![
                Profile {
                    id: "n".into(),
                    name: "Normal".into(),
                    buttons: vec![MacroButton {
                        id: "to_normal".into(),
                        trigger: Some("Numpad1".into()),
                        name: "Switch to Normal".into(),
                        actions: vec![ButtonAction {
                            action_type: "switch_profile".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                Profile {
                    id: "work".into(),
                    name: "Work".into(),
                    buttons: vec![MacroButton {
                        id: "work_button".into(),
                        trigger: Some("Numpad2".into()),
                        name: "Work button".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let (bindings, _) = build_bindings_for(&config, false, None);
        assert_eq!(bindings.len(), 2);
        assert!(
            bindings.values().any(|b| b.button_id == "to_normal"),
            "the switch button from Normal must remain reachable while Work is active"
        );
    }




}
