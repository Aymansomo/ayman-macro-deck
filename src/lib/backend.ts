import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type KeyboardLayout = "full" | "numpad" | "numpadNav";

export interface MonitorInfo {
  index: number;
  name: string;
  x: number;
  y: number;
  width: number;
  height: number;
  primary: boolean;
}

export function listMonitors(): Promise<MonitorInfo[]> {
  return invoke<MonitorInfo[]>("list_monitors");
}

export interface RunningApp {
  pid: number;
  title: string;
  path: string;
  name: string;
}

/** Apps that currently have a window (tray apps included). */
export function listRunningApps(): Promise<RunningApp[]> {
  return invoke<RunningApp[]>("list_running_apps");
}

/** Runs a profile's launch-on-activate apps right now, in the background. */
export function applyProfileApps(profileId: string): Promise<void> {
  return invoke<void>("apply_profile_apps", { profileId });
}

export interface ProfileAppResult {
  profileId: string;
  line: string;
  done: boolean;
}

/** One finished app of a run, in order; `done` marks the last one. */
export function listenProfileAppsResult(
  handler: (event: ProfileAppResult) => void,
) {
  return listen<ProfileAppResult>("profile-apps-result", ({ payload }) =>
    handler(payload),
  );
}

export interface KeyboardDevice {
  id: string;
  name: string;
  path: string;
  hardwareId: string;
  connected: boolean;
  selected: boolean;
}

export interface DeviceStatus {
  running: boolean;
  error: string | null;
  devices: KeyboardDevice[];
  selectedId: string | null;
  selectedConnected: boolean;
  testing: boolean;
  suppressLegacy: boolean;
  includeCollections: boolean;
}

export interface DeviceTestResult {
  deviceId: string;
  deviceName: string;
  keyId: string;
  keyLabel: string;
}

export interface ShortcutInfo {
  shortcut: string;
  buttonId: string;
  buttonName: string;
}

export interface KeyboardStatus {
  running: boolean;
  paused: boolean;
  error: string | null;
  shortcutCount: number;
  shortcuts: ShortcutInfo[];
  eventsSeen: number;
  triggers: number;
}

export interface MacroEngineStatus {
  device: DeviceStatus;
  keyboard: KeyboardStatus;
}

export interface MacroActionEvent {
  deviceId?: string;
  keyId?: string;
  keyLabel?: string;
  buttonId: string;
  buttonName: string;
  results?: string[];
  gamingMode?: boolean;
  shortcut?: string;
}

export interface PowerActionEvent {
  /** "shutdown_pc" or "restart_pc". */
  actionType: string;
  label: string;
  /** Only on the armed event: how long the confirmation stays open. */
  windowSecs?: number;
}

export interface MacroKeyEvent {
  deviceId?: string;
  keyId: string;
  keyLabel?: string;
}

export function getKeyboardDevices() {
  return invoke<KeyboardDevice[]>("get_keyboard_devices");
}

export function refreshKeyboardDevices() {
  return invoke<KeyboardDevice[]>("refresh_keyboard_devices");
}

export function getSelectedMacroDevice() {
  return invoke<KeyboardDevice | null>("get_selected_macro_device");
}

export function selectMacroDevice(id: string) {
  return invoke<KeyboardDevice>("select_macro_device", { deviceId: id });
}

export function clearMacroDeviceSelection() {
  return invoke<void>("clear_macro_device_selection");
}

export function startDeviceTest() {
  return invoke<DeviceStatus>("start_device_test");
}

export function stopDeviceTest() {
  return invoke<DeviceStatus>("stop_device_test");
}

export function getDeviceTestCandidate() {
  return invoke<KeyboardDevice | null>("get_device_test_candidate");
}

export function confirmDeviceTest() {
  return invoke<KeyboardDevice | null>("confirm_device_test");
}

export function getMacroEngineStatus() {
  return invoke<MacroEngineStatus>("get_macro_engine_status");
}

export function setMacroEngineRunning(running: boolean) {
  return invoke<MacroEngineStatus>("set_macro_engine_running", { running });
}

export function setMacroDeviceCollections(include: boolean) {
  return invoke<DeviceStatus>("set_macro_device_collections", { include });
}

export function setMacroDeviceSuppression(suppress: boolean) {
  return invoke<DeviceStatus>("set_macro_device_suppression", { suppress });
}

export function getStartWithWindows() {
  return invoke<boolean>("get_start_with_windows");
}

export function setStartWithWindows(enabled: boolean) {
  return invoke<boolean>("set_start_with_windows", { enabled });
}

export function loadConfigRaw() {
  return invoke<string>("load_config");
}

export function openLogsFolder() {
  return invoke<void>("open_logs_folder");
}

export interface CallProbeStatus {
  running: boolean;
  logPath: string;
}

/** Starts the call probe; it writes logs/call-probe.log and stops by itself. */
export function startCallProbe() {
  return invoke<CallProbeStatus>("call_probe_start");
}

export function stopCallProbe() {
  return invoke<CallProbeStatus>("call_probe_stop");
}

export function getCallProbeStatus() {
  return invoke<CallProbeStatus>("call_probe_status");
}

export interface CallStatus {
  /** "idle", "ringing" or "in_call". */
  phase: string;
  /** "WhatsApp" or "Discord" while a call is seen. */
  app: string | null;
  caller: string | null;
}

/** Call Mode: the call the deck sees right now. */
export function getCallStatus() {
  return invoke<CallStatus>("call_status");
}

export interface BackupSummary {
  path: string;
  profiles: number;
  buttons: number;
}

/** Writes every profile, page, button, action and setting (plus the open page)
 *  into one JSON file the user picks. */
export function backupData(destination: string) {
  return invoke<BackupSummary>("backup_data", { destination });
}

/** Restores a file written by `backupData`; the current config is backed up first. */
export function restoreData(source: string) {
  return invoke<BackupSummary>("restore_data", { source });
}

/** Opens %APPDATA%\com.ayman.macrodeck in Explorer. */
export function openDataFolder() {
  return invoke<void>("open_data_folder");
}

export function listConfigBackups() {
  return invoke<string[]>("list_config_backups");
}

export function restoreConfigBackup(name: string) {
  return invoke<void>("restore_config_backup", { name });
}

export interface ApplicationInfo {
  path: string;
  name: string;
  iconPath: string | null;
}

export function getApplicationInfo(path: string) {
  return invoke<ApplicationInfo>("get_application_info", { path });
}

export interface MicState {
  /** A program is recording right now (Windows consent store). */
  inUse: boolean;
  /** The default capture device's mute switch (WASAPI). */
  muted: boolean;
  /** Which program the newest recording session belongs to. */
  app: string | null;
}

export function getMicState() {
  return invoke<MicState>("get_mic_state");
}

/** Writes the capture device's mute switch and returns the new state. */
export function setMicMuted(muted: boolean) {
  return invoke<MicState>("set_mic_muted", { muted });
}

export function listenMicState(handler: (state: MicState) => void) {
  return listen<MicState>("mic-state", ({ payload }) => handler(payload));
}

export interface StatsDisk {
  name: string;
  usedGb: number | null;
  totalGb: number | null;
}

export interface StatsMedia {
  app: string | null;
  title: string;
  artist: string;
  playing: boolean;
  posMs: number;
  durMs: number;
  artId: number | null;
}

export interface StatsState {
  online: boolean;
  error: string | null;
  cpuName: string | null;
  cpuPct: number | null;
  cpuTemp: number | null;
  gpuName: string | null;
  gpuPct: number | null;
  gpuTemp: number | null;
  vramUsedGb: number | null;
  vramTotalGb: number | null;
  gpuFanRpm: number | null;
  ramUsedGb: number | null;
  ramTotalGb: number | null;
  netDownBps: number | null;
  netUpBps: number | null;
  uptimeSec: number | null;
  disks: StatsDisk[];
  media: StatsMedia | null;
  updatedAt: number;
}

export interface NotificationItem {
  app: string;
  title: string;
  body: string;
  time: number;
}

export interface NotificationsState {
  enabled: boolean;
  ok: boolean;
  degraded: boolean;
  error: string | null;
  items: NotificationItem[];
}

export interface DownloadItem {
  store: string;
  id: string;
  name: string;
  progress: number;
  downloadedBytes: number;
  totalBytes: number;
  speedBps: number;
  etaSec?: number | null;
}

export interface DownloadsState {
  items: DownloadItem[];
}

export function getStatsState() {
  return invoke<StatsState>("stats_get_state");
}

export function listenStatsState(handler: (state: StatsState) => void) {
  return listen<StatsState>("stats-state", ({ payload }) => handler(payload));
}

/** Album art as a `data:` URL, fetched by the backend and cached there. */
export function getStatsArt(artId: number) {
  return invoke<string>("stats_get_art", { artId });
}

export function getNotifications() {
  return invoke<NotificationsState>("notifications_get");
}

/** Opens the borderless stats strip on a monitor (0 = first). */
export function showStatsStrip(monitor: number, width?: number) {
  return invoke<boolean>("strip_show", { monitor, width });
}

export function hideStatsStrip() {
  return invoke<boolean>("strip_hide");
}

export function isStatsStripOpen() {
  return invoke<boolean>("strip_is_open");
}

export function listenNotifications(handler: (state: NotificationsState) => void) {
  return listen<NotificationsState>("notifications-state", ({ payload }) =>
    handler(payload),
  );
}

export function getDownloads() {
  return invoke<DownloadsState>("downloads_get");
}

export function listenDownloads(handler: (state: DownloadsState) => void) {
  return listen<DownloadsState>("downloads-state", ({ payload }) => handler(payload));
}

export function listenDeviceEvent(
  event:
    | "keyboard-device-added"
    | "keyboard-device-removed"
    | "keyboard-device-selected"
    | "keyboard-engine-status-changed",
  handler: (payload: unknown) => void,
) {
  return listen(event, ({ payload }) => handler(payload));
}

export function listenDeviceTestResult(handler: (result: DeviceTestResult) => void) {
  return listen<DeviceTestResult>("device-test-result", ({ payload }) => handler(payload));
}

export function listenMacroAction(
  event: "macro-action-started" | "macro-action-completed" | "macro-action-error",
  handler: (result: MacroActionEvent) => void,
) {
  return listen<MacroActionEvent>(event, ({ payload }) => handler(payload));
}

export interface DeckState {
  activeProfileId: string;
  activeProfileName: string | null;
  boundProfileName: string | null;
  gamingMode: boolean;
  mode: string;
}

export function listenDeckState(handler: (state: DeckState) => void) {
  return listen<DeckState>("deck:state", ({ payload }) => handler(payload));
}

/** Shut Down / Restart was pressed once and is waiting for a confirmation. */
export function listenPowerActionArmed(handler: (event: PowerActionEvent) => void) {
  return listen<PowerActionEvent>("power-action-armed", ({ payload }) => handler(payload));
}

/** Cancels a pending Shut Down / Restart confirmation in the engine. */
export function cancelPowerAction(actionType: string) {
  return invoke<boolean>("cancel_power_action", { actionType });
}

/** The confirmation press ran the action, so its banner can go away. */
export function listenPowerActionConfirmed(handler: (event: PowerActionEvent) => void) {
  return listen<PowerActionEvent>("power-action-confirmed", ({ payload }) =>
    handler(payload),
  );
}

export function listenMacroKey(
  event: "macro-key-pressed" | "macro-key-released",
  handler: (result: MacroKeyEvent) => void,
) {
  return listen<MacroKeyEvent>(event, ({ payload }) => handler(payload));
}
