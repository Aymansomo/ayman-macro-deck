import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import {
  getCallProbeStatus,
  getCallStatus,
  getStartWithWindows,
  hideStatsStrip,
  listMonitors,
  openLogsFolder,
  setStartWithWindows,
  showStatsStrip,
  startCallProbe,
  stopCallProbe,
  type CallProbeStatus,
  type CallStatus,
  type MonitorInfo,
} from "../lib/backend";
import { useAppStore } from "../store";
import { BackupContent } from "./BackupContent";
import { DeviceManagerContent } from "./DeviceManagerContent";
import { Icon, type IconName } from "./Icon";
import { ProfilesContent } from "./ProfilesContent";
import { SteamAccountsContent } from "./SteamAccountsContent";
import { UpdateButton } from "./UpdateButton";

export type SettingsTab =
  | "engine"
  | "keypad"
  | "phone"
  | "calls"
  | "steam"
  | "profiles"
  | "backup"
  | "app";

interface Props {
  open: boolean;
  tab: SettingsTab;
  onTabChange: (tab: SettingsTab) => void;
  onClose: () => void;
  selectedButtonId: string | null;
  onAssignKey: (keyId: string) => boolean;
}

interface TabMeta {
  id: SettingsTab;
  label: string;
  icon: IconName;
  title: string;
  description: string;
}

const TABS: TabMeta[] = [
  {
    id: "engine",
    label: "Keyboard engine",
    icon: "power",
    title: "Keyboard engine",
    description:
      "Native numpad capture, the shortcuts it is listening for and the live counters.",
  },
  {
    id: "keypad",
    label: "Macro keypad",
    icon: "keyboard",
    title: "Macro keypad",
    description: "Choose the physical keyboard that works as your macro deck.",
  },
  {
    id: "phone",
    label: "Phone remote",
    icon: "phone",
    title: "Phone remote",
    description: "Press any deck key from your phone over the local network.",
  },
  {
    id: "calls",
    label: "Calls",
    icon: "phone",
    title: "Calls",
    description:
      "Switch to a Call profile when WhatsApp or Discord rings, and press Answer, Decline or Hang up from the keypad.",
  },
  {
    id: "steam",
    label: "Steam accounts",
    icon: "gamepad",
    title: "Steam accounts",
    description:
      "Shortcuts used by the Switch Steam Account action, matched by account name.",
  },
  {
    id: "profiles",
    label: "Profiles & config",
    icon: "layers",
    title: "Profiles & config",
    description:
      "Create and switch profiles, then export, import or restore your configuration.",
  },
  {
    id: "backup",
    label: "Backup & restore",
    icon: "folder",
    title: "Backup & restore",
    description:
      "Save everything the app knows into one file, and put it back in one click.",
  },
  {
    id: "app",
    label: "App & updates",
    icon: "info",
    title: "App & updates",
    description: "Version, update checks, logs and integrations.",
  },
];

export function SettingsDialog({
  open,
  tab,
  onTabChange,
  onClose,
  selectedButtonId,
  onAssignKey,
}: Props) {
  const [version, setVersion] = useState("");

  useEffect(() => {
    getVersion()
      .then(setVersion)
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  const active = TABS.find((meta) => meta.id === tab) ?? TABS[0];

  return (
    <div
      className="modal-overlay"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div className="settings-dialog" role="dialog" aria-modal="true" aria-label="Settings">
        <aside className="settings-rail">
          <div className="settings-rail-head">
            <span className="brand-mark">AM</span>
            <div className="min-w-0">
              <div className="settings-rail-title">Settings</div>
              <div className="settings-rail-sub">AYMAN MACRO DECK</div>
            </div>
          </div>

          <nav className="settings-tabs">
            {TABS.map((meta) => (
              <button
                key={meta.id}
                type="button"
                onClick={() => onTabChange(meta.id)}
                className={`settings-tab ${meta.id === active.id ? "is-active" : ""}`}
              >
                <Icon name={meta.icon} size={16} />
                <span className="truncate">{meta.label}</span>
              </button>
            ))}
          </nav>

          <div className="settings-rail-foot">
            <span className="status-dot" style={{ background: "var(--color-success)" }} />
            <span>No AutoHotkey · native Rust</span>
            {version && <span className="settings-version">v{version}</span>}
          </div>
        </aside>

        <div className="settings-content">
          <header className="settings-content-head">
            <div className="min-w-0">
              <h2 className="settings-title">{active.title}</h2>
              <p className="settings-subtitle">{active.description}</p>
            </div>
            <button
              type="button"
              onClick={onClose}
              className="icon-button"
              title="Close settings (Esc)"
            >
              <Icon name="close" size={16} />
            </button>
          </header>

          <div className="settings-body">
            {active.id === "engine" && <EngineSection />}
            {active.id === "keypad" && (
              <DeviceManagerContent
                selectedButtonId={selectedButtonId}
                onAssignKey={onAssignKey}
              />
            )}
            {active.id === "phone" && <PhoneSection />}
            {active.id === "calls" && <CallsSection />}
            {active.id === "steam" && <SteamAccountsContent />}
            {active.id === "profiles" && <ProfilesContent />}
            {active.id === "backup" && <BackupContent />}
            {active.id === "app" && <AppSection version={version} />}
          </div>
        </div>
      </div>
    </div>
  );
}

/* ------------------------------------------------------------------ shared */

function Stat({
  label,
  value,
  mono = false,
}: {
  label: string;
  value: string;
  mono?: boolean;
}) {
  return (
    <div className="settings-stat">
      <div className="ui-label">{label}</div>
      <div className={`settings-stat-value ${mono ? "font-mono" : ""}`} title={value}>
        {value}
      </div>
    </div>
  );
}

function SectionCard({
  title,
  action,
  children,
}: {
  title: string;
  action?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <section className="settings-card">
      <div className="settings-card-head">
        <div className="ui-label">{title}</div>
        {action}
      </div>
      {children}
    </section>
  );
}

/* ----------------------------------------------------------------- engine */

interface AppState {
  gamingMode: boolean;
  mode: string;
  paused: boolean;
  keyboardRunning: boolean;
  keyboardError: string | null;
  shortcuts: ShortcutInfo[];
  shortcutCount: number;
  triggers: number;
  eventsSeen: number;
  boundProfileName: string | null;
  configError: string | null;
  uptimeSeconds: number;
}

interface ShortcutInfo {
  shortcut: string;
  button_id: string;
  button_name: string;
}

function EngineSection() {
  const [state, setState] = useState<AppState | null>(null);
  const [busy, setBusy] = useState("");
  const [message, setMessage] = useState("");

  const refresh = useCallback(async () => {
    try {
      setState(await invoke<AppState>("get_app_state"));
    } catch (error) {
      setMessage(String(error));
    }
  }, []);

  useEffect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), 3000);
    return () => clearInterval(timer);
  }, [refresh]);

  const setPaused = async (paused: boolean) => {
    setBusy("keyboard");
    setMessage("");
    try {
      setState(await invoke<AppState>("set_shortcuts_paused", { paused }));
      setMessage(
        paused ? "Shortcuts paused — keys type normally" : "Shortcuts resumed",
      );
    } catch (error) {
      setMessage(String(error));
    } finally {
      setBusy("");
    }
  };

  const reload = async () => {
    setBusy("keyboard");
    setMessage("");
    try {
      setState(await invoke<AppState>("reload_shortcuts"));
      setMessage("Shortcuts re-registered from the active profile");
    } catch (error) {
      setMessage(String(error));
    } finally {
      setBusy("");
    }
  };

  const healthy = Boolean(state?.keyboardRunning) && !state?.keyboardError;
  const tone = !healthy ? "is-bad" : state?.paused ? "is-warn" : "is-ok";
  const statusText = !state
    ? "Reading engine state…"
    : !state.keyboardRunning
      ? "Engine stopped"
      : state.paused
        ? "Shortcuts paused"
        : "Listening for keypad keys";
  const shortcuts = state?.shortcuts ?? [];

  return (
    <div className="space-y-4">
      <div className={`settings-hero ${tone}`}>
        <div className="settings-hero-icon">
          <Icon name="keyboard" size={22} />
        </div>
        <div className="min-w-0 flex-1">
          <div className="settings-hero-title">{statusText}</div>
          <div className="settings-hero-sub">
            Windows low-level keyboard hook in Rust. Bound keys are consumed,
            everything else types normally.
          </div>
        </div>
        <button
          type="button"
          onClick={() => void setPaused(!state?.paused)}
          disabled={busy === "keyboard" || !state?.keyboardRunning}
          className={`ui-btn ${state?.paused ? "ui-btn-primary" : "ui-btn-ghost"}`}
        >
          {state?.paused ? "Resume" : "Pause"}
        </button>
      </div>

      <div className="settings-stats">
        <Stat label="MODE" value={state?.mode ?? "—"} />
        <Stat label="BOUND PROFILE" value={state?.boundProfileName ?? "—"} />
        <Stat label="KEYS SEEN" value={String(state?.eventsSeen ?? 0)} mono />
        <Stat label="TRIGGERS" value={String(state?.triggers ?? 0)} mono />
      </div>

      <SectionCard
        title={`Registered shortcuts (${state?.shortcutCount ?? 0})`}
        action={
          <button
            type="button"
            onClick={() => void reload()}
            disabled={busy === "keyboard"}
            className="ui-btn ui-btn-ghost ui-btn-sm"
          >
            <Icon name="refresh" size={13} />
            Reload
          </button>
        }
      >
        {shortcuts.length === 0 ? (
          <p className="settings-empty">
            No shortcuts in the active profile. Assign actions to keys on the
            deck and they appear here.
          </p>
        ) : (
          <div className="shortcut-list">
            {shortcuts.map((shortcut) => (
              <div
                key={`${shortcut.shortcut}-${shortcut.button_id}`}
                className="shortcut-row"
              >
                <kbd className="shortcut-key">{shortcut.shortcut}</kbd>
                <span className="shortcut-name" title={shortcut.button_name}>
                  {shortcut.button_name}
                </span>
              </div>
            ))}
          </div>
        )}
      </SectionCard>

      {state?.keyboardError && (
        <p className="settings-error">
          <Icon name="alert" size={14} /> {state.keyboardError}
        </p>
      )}
      {state?.configError && (
        <p className="settings-warning">
          <Icon name="alert" size={14} /> {state.configError}
        </p>
      )}
      {message && <p className="settings-message">{message}</p>}
    </div>
  );
}

/* ------------------------------------------------------------------ phone */

interface RemoteInfo {
  enabled: boolean;
  running: boolean;
  port: number;
  pair_code: string;
  addresses: string[];
  error: string;
}

function PhoneSection() {
  const [remote, setRemote] = useState<RemoteInfo | null>(null);
  const [busy, setBusy] = useState("");
  const [message, setMessage] = useState("");

  const refresh = useCallback(async () => {
    try {
      setRemote(await invoke<RemoteInfo>("get_remote_info"));
    } catch (error) {
      setMessage(String(error));
    }
  }, []);

  useEffect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), 3000);
    return () => clearInterval(timer);
  }, [refresh]);

  const toggle = async () => {
    if (!remote) return;
    setBusy("remote");
    setMessage("");
    try {
      const info = await invoke<RemoteInfo>("set_remote_enabled", {
        enabled: !remote.running,
      });
      setRemote(info);
      setMessage(
        info.running ? "Phone connection is on" : "Phone connection is off",
      );
    } catch (error) {
      setMessage(String(error));
      await refresh();
    } finally {
      setBusy("");
    }
  };

  const newCode = async () => {
    setBusy("code");
    try {
      setRemote(await invoke<RemoteInfo>("regenerate_pairing"));
      setMessage("New pairing code generated — pair the phone again");
    } catch (error) {
      setMessage(String(error));
    } finally {
      setBusy("");
    }
  };

  const address = remote?.addresses[0];

  return (
    <div className="space-y-4">
      <div className={`settings-hero ${remote?.running ? "is-ok" : "is-bad"}`}>
        <div className="settings-hero-icon">
          <Icon name="phone" size={22} />
        </div>
        <div className="min-w-0 flex-1">
          <div className="settings-hero-title">
            {remote?.running ? "Phone remote is on" : "Phone remote is off"}
          </div>
          <div className="settings-hero-sub">
            Install the AYMAN DECK app on your phone, keep it on the same Wi-Fi
            and enter the address and pairing code below.
          </div>
        </div>
        <button
          type="button"
          onClick={() => void toggle()}
          disabled={busy === "remote"}
          className={`ui-btn ${remote?.running ? "ui-btn-ghost" : "ui-btn-primary"}`}
        >
          {remote?.running ? "Turn off" : "Turn on"}
        </button>
      </div>

      <div className="settings-stats">
        <Stat
          label="PC ADDRESS"
          value={
            remote?.running && address ? `${address}:${remote.port}` : "not available"
          }
          mono
        />
        <div className="settings-stat">
          <div className="ui-label">PAIRING CODE</div>
          <div className="flex items-center gap-2">
            <span className="settings-pair-code">{remote?.pair_code ?? "------"}</span>
            <button
              type="button"
              onClick={() => void newCode()}
              disabled={busy === "code"}
              className="ui-btn ui-btn-ghost ui-btn-sm"
            >
              New code
            </button>
          </div>
        </div>
      </div>

      <SectionCard title="Connection">
        <div className="space-y-2">
          <div className="settings-row">
            <span>Status</span>
            <span className="flex items-center gap-2">
              <span
                className="status-dot"
                style={{
                  background: remote?.running
                    ? "var(--color-success)"
                    : "var(--color-danger)",
                }}
              />
              {remote?.running ? "Listening" : "Stopped"}
            </span>
          </div>
          <div className="settings-row">
            <span>Port</span>
            <span className="font-mono">{remote?.port ?? "—"}</span>
          </div>
          {remote && remote.addresses.length > 1 && (
            <div className="settings-row">
              <span>Other addresses</span>
              <span className="font-mono text-right break-all">
                {remote.addresses.slice(1).join(", ")}
              </span>
            </div>
          )}
          {remote?.error && <p className="settings-warning">{remote.error}</p>}
          <p className="settings-hint">
            Home network only. Windows may ask once for firewall access — allow
            it on private networks.
          </p>
        </div>
      </SectionCard>

      {message && <p className="settings-message">{message}</p>}
    </div>
  );
}

/* ------------------------------------------------------------------ calls */

function CallsSection() {
  const profiles = useAppStore((s) => s.config.profiles);
  const callMode = useAppStore((s) => s.config.settings.general.callMode !== false);
  const callProfileId = useAppStore(
    (s) => s.config.settings.general.callProfileId ?? "",
  );
  const callGoBack = useAppStore(
    (s) => s.config.settings.general.callGoBack !== false,
  );
  const callMonitor = useAppStore(
    (s) => s.config.settings.general.callMonitor ?? "second",
  );
  const callWhatsapp = useAppStore(
    (s) => s.config.settings.general.callWhatsapp !== false,
  );
  const callDiscord = useAppStore(
    (s) => s.config.settings.general.callDiscord !== false,
  );
  const callDiscordAnswer = useAppStore(
    (s) => s.config.settings.general.callDiscordAnswer ?? "",
  );
  const callDiscordDecline = useAppStore(
    (s) => s.config.settings.general.callDiscordDecline ?? "",
  );
  const callDiscordHangup = useAppStore(
    (s) => s.config.settings.general.callDiscordHangup ?? "",
  );
  const setCallSettings = useAppStore((s) => s.setCallSettings);
  const [status, setStatus] = useState<CallStatus | null>(null);
  const [monitors, setMonitors] = useState<MonitorInfo[]>([]);

  useEffect(() => {
    let alive = true;
    const load = () => {
      getCallStatus()
        .then((next) => {
          if (alive) setStatus(next);
        })
        .catch(() => {});
    };
    void load();
    const timer = setInterval(load, 1000);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, []);

  useEffect(() => {
    listMonitors()
      .then(setMonitors)
      .catch(() => {});
  }, []);

  const statusText = !status
    ? "Reading…"
    : status.phase === "idle"
      ? "No call right now"
      : `${status.app ?? "Call"} is ${status.phase === "ringing" ? "ringing" : "in a call"}${status.caller ? ` — ${status.caller}` : ""}`;
  const selectClass =
    "px-2 py-1.5 rounded-md bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] outline-none focus:border-[var(--color-accent)] transition-colors cursor-pointer";

  return (
    <div className="space-y-4">
      <SectionCard title="Call Mode">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Switch profile when a call comes</div>
            <div className="settings-hint">
              When WhatsApp or Discord rings, the deck moves to the Call profile
              below. When the call is answered, the deck keys of that profile work:
              put <b>Call Control</b> actions (Answer, Decline, Hang up) on the
              keys you want. You can also press a manual Switch Profile key to
              the Call profile at any time.
            </div>
          </div>
          <button
            type="button"
            onClick={() => setCallSettings({ callMode: !callMode })}
            className={`ui-btn ${callMode ? "ui-btn-ghost" : "ui-btn-primary"}`}
            title={
              callMode ? "Stop switching profile for calls" : "Switch profile for calls"
            }
          >
            <Icon name="power" size={14} />
            {callMode ? "Turn off" : "Turn on"}
          </button>
        </div>
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Call profile</div>
            <div className="settings-hint">
              The profile shown while a call rings or is active.
            </div>
          </div>
          <select
            value={callProfileId}
            onChange={(event) =>
              setCallSettings({ callProfileId: event.target.value })
            }
            className={selectClass}
          >
            <option value="">None</option>
            {profiles.map((profile) => (
              <option key={profile.id} value={profile.id}>
                {profile.name}
              </option>
            ))}
          </select>
        </div>
        <div className="settings-row">
          <span>Status</span>
          <span className="flex items-center gap-2">
            <span
              className="status-dot"
              style={{
                background:
                  status && status.phase !== "idle"
                    ? "var(--color-success)"
                    : "var(--color-text-muted)",
              }}
            />
            {statusText}
          </span>
        </div>
        {callMode && !callProfileId && (
          <p className="settings-hint">
            Choose a Call profile above to turn the switch on.
          </p>
        )}
      </SectionCard>

      <SectionCard title="Apps">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">WhatsApp</div>
            <div className="settings-hint">
              React to WhatsApp calls. The ring window has Accept call and
              Decline call buttons, so the deck can press them.
            </div>
          </div>
          <button
            type="button"
            onClick={() => setCallSettings({ callWhatsapp: !callWhatsapp })}
            className={`ui-btn ${callWhatsapp ? "ui-btn-ghost" : "ui-btn-primary"}`}
          >
            <Icon name="power" size={14} />
            {callWhatsapp ? "Turn off" : "Turn on"}
          </button>
        </div>
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Discord</div>
            <div className="settings-hint">
              React to Discord calls. Discord hides its buttons, so the deck
              reads the microphone (in call) and the ringtone (ringing), and
              presses your Discord call keybinds below. A sound playing in
              Discord can look like a ring — turn this off if that happens.
            </div>
          </div>
          <button
            type="button"
            onClick={() => setCallSettings({ callDiscord: !callDiscord })}
            className={`ui-btn ${callDiscord ? "ui-btn-ghost" : "ui-btn-primary"}`}
          >
            <Icon name="power" size={14} />
            {callDiscord ? "Turn off" : "Turn on"}
          </button>
        </div>
      </SectionCard>

      <SectionCard title="Discord keybinds">
        <p className="settings-hint">
          Discord does not let the deck press its call buttons. Set three keys
          in Discord → Settings → Keybinds for answering, declining and hanging
          up a call, then type the same keys here (for example Ctrl+Shift+A).
          The deck sends the key for Answer, Decline or Hang up during a
          Discord call.
        </p>
        {(
          [
            {
              label: "Answer call key",
              value: callDiscordAnswer,
              key: "callDiscordAnswer" as const,
              placeholder: "Ctrl+Shift+A",
            },
            {
              label: "Decline call key",
              value: callDiscordDecline,
              key: "callDiscordDecline" as const,
              placeholder: "Ctrl+Shift+D",
            },
            {
              label: "Hang up key",
              value: callDiscordHangup,
              key: "callDiscordHangup" as const,
              placeholder: "Ctrl+Shift+H",
            },
          ]
        ).map((field) => (
          <div key={field.key}>
            <div className="settings-row-title">{field.label}</div>
            <input
              type="text"
              value={field.value}
              onChange={(event) =>
                setCallSettings({
                  [field.key]: event.target.value,
                })
              }
              placeholder={field.placeholder}
              className="settings-input mt-1"
            />
          </div>
        ))}
      </SectionCard>

      <SectionCard title="During and after the call">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Move the call window to</div>
            <div className="settings-hint">
              After you answer, the call window goes to this screen, full
              screen. \"Second monitor\" uses monitor 2 when one is connected,
              otherwise the main monitor.
            </div>
          </div>
          <select
            value={callMonitor}
            onChange={(event) =>
              setCallSettings({ callMonitor: event.target.value })
            }
            className={selectClass}
          >
            <option value="second">Second monitor (or main)</option>
            <option value="none">Don't move</option>
            {monitors
              .filter((monitor) => monitor.name)
              .map((monitor) => (
                <option key={monitor.name} value={monitor.name}>
                  {monitor.name} (Monitor {monitor.index + 1})
                </option>
              ))}
          </select>
        </div>
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Go back after the call</div>
            <div className="settings-hint">
              When the call ends, return to the profile you had before the call.
              Turn this off to stay on the Call profile.
            </div>
          </div>
          <button
            type="button"
            onClick={() => setCallSettings({ callGoBack: !callGoBack })}
            className={`ui-btn ${callGoBack ? "ui-btn-ghost" : "ui-btn-primary"}`}
          >
            <Icon name="power" size={14} />
            {callGoBack ? "Turn off" : "Turn on"}
          </button>
        </div>
      </SectionCard>
    </div>
  );
}

/* -------------------------------------------------------------------- app */

function AppSection({ version }: { version: string }) {
  const apiKey = useAppStore(
    (s) => s.config.settings.images?.steamgriddbApiKey ?? "",
  );
  const setImageSearchApiKey = useAppStore((s) => s.setImageSearchApiKey);
  const autoSwitchProfiles = useAppStore(
    (s) => s.config.settings.general.autoSwitchProfiles !== false,
  );
  const setAutoSwitchProfiles = useAppStore((s) => s.setAutoSwitchProfiles);
  const autoSwitchBackProfileId = useAppStore(
    (s) => s.config.settings.general.autoSwitchBackProfileId ?? "",
  );
  const setAutoSwitchBackProfile = useAppStore(
    (s) => s.setAutoSwitchBackProfile,
  );
  const profiles = useAppStore((s) => s.config.profiles);
  const windowsNotifications = useAppStore(
    (s) => s.config.settings.general.windowsNotifications === true,
  );
  const setWindowsNotifications = useAppStore((s) => s.setWindowsNotifications);
  const actionPopup = useAppStore(
    (s) => s.config.settings.general.actionPopup !== false,
  );
  const setActionPopup = useAppStore((s) => s.setActionPopup);
  const stripWindow = useAppStore(
    (s) => s.config.settings.general.stripWindow === true,
  );
  const stripMonitor = useAppStore(
    (s) => s.config.settings.general.stripMonitor ?? 0,
  );
  const stripWidth = useAppStore(
    (s) => s.config.settings.general.stripWidth ?? 352,
  );
  const setStripWindow = useAppStore((s) => s.setStripWindow);
  const setStripMonitor = useAppStore((s) => s.setStripMonitor);
  const setStripWidth = useAppStore((s) => s.setStripWidth);
  const [monitors, setMonitors] = useState<MonitorInfo[]>([]);
  const [stripError, setStripError] = useState("");

  useEffect(() => {
    listMonitors()
      .then(setMonitors)
      .catch(() => {});
  }, []);

  const applyStrip = async (enabled: boolean, monitor: number, width: number = stripWidth) => {
    setStripError("");
    try {
      if (enabled) await showStatsStrip(monitor, width);
      else await hideStatsStrip();
      setStripWindow(enabled);
      setStripMonitor(monitor);
      setStripWidth(width);
    } catch (error) {
      setStripError(String(error));
    }
  };
  const [startsWithWindows, setStartsWithWindows] = useState<boolean | null>(null);
  const [startupBusy, setStartupBusy] = useState(false);
  const [startupMessage, setStartupMessage] = useState("");
  const [probe, setProbe] = useState<CallProbeStatus | null>(null);
  const [probeBusy, setProbeBusy] = useState(false);
  const [probeError, setProbeError] = useState("");

  useEffect(() => {
    if (!open) return;
    getCallProbeStatus()
      .then(setProbe)
      .catch(() => {});
  }, [open]);

  const toggleProbe = async () => {
    setProbeBusy(true);
    setProbeError("");
    try {
      setProbe(probe?.running ? await stopCallProbe() : await startCallProbe());
    } catch (error) {
      setProbeError(String(error));
    } finally {
      setProbeBusy(false);
    }
  };

  useEffect(() => {
    getStartWithWindows()
      .then(setStartsWithWindows)
      .catch((error) => {
        setStartsWithWindows(false);
        setStartupMessage(String(error));
      });
  }, []);

  const toggleStartup = async (enabled: boolean) => {
    setStartupBusy(true);
    setStartupMessage("");
    try {
      const applied = await setStartWithWindows(enabled);
      setStartsWithWindows(applied);
      setStartupMessage(
        applied
          ? "AYMAN MACRO DECK now starts with Windows"
          : "AYMAN MACRO DECK starts only when you open it",
      );
    } catch (error) {
      setStartupMessage(String(error));
      setStartsWithWindows(await getStartWithWindows().catch(() => false));
    } finally {
      setStartupBusy(false);
    }
  };

  return (
    <div className="space-y-4">
      <div className="settings-hero is-ok">
        <span className="brand-mark">AM</span>
        <div className="min-w-0 flex-1">
          <div className="settings-hero-title">AYMAN MACRO DECK</div>
          <div className="settings-hero-sub">
            Native keyboard engine, profiles and phone remote — no AutoHotkey
            required.
          </div>
        </div>
        <span className="settings-version">{version ? `v${version}` : "—"}</span>
      </div>

      <SectionCard title="Updates">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Check for a new release</div>
            <div className="settings-hint">
              Updates install from GitHub releases and restart the app.
            </div>
          </div>
          <UpdateButton />
        </div>
      </SectionCard>

      <SectionCard title="Startup">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Start when Windows starts</div>
            <div className="settings-hint">
              Launches with your PC so the keypad and phone remote work
              without opening the app first. Stored in your Windows startup
              list — no admin rights needed.
            </div>
          </div>
          <button
            type="button"
            onClick={() => void toggleStartup(!startsWithWindows)}
            disabled={startupBusy || startsWithWindows === null}
            className={`ui-btn ${startsWithWindows ? "ui-btn-ghost" : "ui-btn-primary"}`}
            title={
              startsWithWindows
                ? "Stop launching AYMAN MACRO DECK with Windows"
                : "Launch AYMAN MACRO DECK with Windows"
            }
          >
            <Icon name="power" size={14} />
            {startupBusy
              ? "Saving…"
              : startsWithWindows
                ? "Turn off"
                : "Turn on"}
          </button>
        </div>
        <div className="settings-row">
          <span>Status</span>
          <span className="flex items-center gap-2">
            <span
              className="status-dot"
              style={{
                background: startsWithWindows
                  ? "var(--color-success)"
                  : "var(--color-danger)",
              }}
            />
            {startsWithWindows === null
              ? "Reading…"
              : startsWithWindows
                ? "Starts with Windows"
                : "Not in startup list"}
          </span>
        </div>
        {startupMessage && <p className="settings-hint">{startupMessage}</p>}
      </SectionCard>

      <SectionCard title="Notifications">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Show Windows notifications</div>
            <div className="settings-hint">
              Reads the notifications Windows already keeps in its notification
              centre and shows them in the Stats view. Read-only and off by
              default; nothing here touches the macro engine.
            </div>
          </div>
          <button
            type="button"
            onClick={() => setWindowsNotifications(!windowsNotifications)}
            className={`ui-btn ${windowsNotifications ? "ui-btn-ghost" : "ui-btn-primary"}`}
            title={
              windowsNotifications
                ? "Stop reading Windows notifications"
                : "Read Windows notifications in the Stats view"
            }
          >
            <Icon name="settings" size={14} />
            {windowsNotifications ? "Turn off" : "Turn on"}
          </button>
        </div>
      </SectionCard>

      <SectionCard title="On-screen popup">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">
              Show action results on the monitor
            </div>
            <div className="settings-hint">
              Press Mute, Microphone, Headset/Speakers, GAME MODE, a profile
              switch, music keys, OBS or Screenshot and a small card appears in
              the middle of the main monitor. It stays on top, lets clicks pass
              through and hides itself after 2 seconds. Random Game shows its
              game name here too.
            </div>
          </div>
          <button
            type="button"
            onClick={() => setActionPopup(!actionPopup)}
            className={`ui-btn ${actionPopup ? "ui-btn-ghost" : "ui-btn-primary"}`}
            title={
              actionPopup
                ? "Stop showing action results on the monitor"
                : "Show action results on the monitor"
            }
          >
            <Icon name="power" size={14} />
            {actionPopup ? "Turn off" : "Turn on"}
          </button>
        </div>
      </SectionCard>

      <SectionCard title="Monitor strip">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Show the stats strip on a monitor</div>
            <div className="settings-hint">
              A borderless window pinned to the right edge of the chosen
              monitor — on top, out of the taskbar. It opens with the app when
              it is on, and shows the same cards as the Stats tab.
            </div>
          </div>
          <button
            type="button"
            onClick={() => void applyStrip(!stripWindow, stripMonitor, stripWidth)}
            className={`ui-btn ${stripWindow ? "ui-btn-ghost" : "ui-btn-primary"}`}
            title={
              stripWindow
                ? "Close the monitor strip"
                : "Open the monitor strip"
            }
          >
            <Icon name="layers" size={14} />
            {stripWindow ? "Turn off" : "Turn on"}
          </button>
        </div>
        {monitors.length > 1 && (
          <div className="settings-row">
            <div>
              <div className="settings-row-title">Monitor</div>
              <div className="settings-hint">
                The strip sits on the right edge of this screen.
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-1.5 justify-end">
              {monitors.map((monitor) => (
                <button
                  key={monitor.index}
                  type="button"
                  onClick={() => void applyStrip(stripWindow, monitor.index, stripWidth)}
                  className={`ui-btn ${monitor.index === stripMonitor ? "ui-btn-primary" : "ui-btn-ghost"}`}
                  style={{ padding: "5px 10px", fontSize: 11 }}
                  title={`${monitor.width}×${monitor.height}${monitor.primary ? " · primary" : ""}`}
                >
                  {monitor.name || `Monitor ${monitor.index + 1}`}
                </button>
              ))}
            </div>
          </div>
        )}
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Strip width</div>
            <div className="settings-hint">Width of the monitor strip in pixels.</div>
          </div>
          <div className="flex items-center gap-2">
            <input
              type="range"
              min={140}
              max={520}
              step={4}
              value={stripWidth}
              onChange={(e) => {
                const w = Number(e.target.value);
                setStripWidth(w);
                if (stripWindow) void showStatsStrip(stripMonitor, w);
              }}
            />
            <span style={{ fontSize: 12, minWidth: 48, textAlign: "right" }}>{stripWidth}px</span>
          </div>
        </div>
        <div className="settings-row">
          <span>Status</span>
          <span className="flex items-center gap-2">
            <span
              className="status-dot"
              style={{
                background: stripWindow
                  ? "var(--color-success)"
                  : "var(--color-text-muted)",
              }}
            />
            {stripWindow
              ? `On monitor ${stripMonitor + 1}`
              : "Not on screen"}
          </span>
        </div>
        {stripError && <p className="settings-error text-[10px]">{stripError}</p>}
      </SectionCard>

      <SectionCard title="Profiles">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Switch profile by app</div>
            <div className="settings-hint">
              When a profile is linked to an app (Profiles → Auto-switch with an
              app), the deck follows whichever app is in front. Turn this off to
              keep the profile you choose — the app watcher then stays idle.
            </div>
          </div>
          <button
            type="button"
            onClick={() => setAutoSwitchProfiles(!autoSwitchProfiles)}
            className={`ui-btn ${autoSwitchProfiles ? "ui-btn-ghost" : "ui-btn-primary"}`}
            title={
              autoSwitchProfiles
                ? "Stop switching profiles automatically"
                : "Switch profiles automatically again"
            }
          >
            <Icon name="power" size={14} />
            {autoSwitchProfiles ? "Turn off" : "Turn on"}
          </button>
        </div>
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Go back to when the app closes</div>
            <div className="settings-hint">
              Choose the profile the deck returns to after a linked app is
              closed. "Previous profile" returns to the profile you had before
              the app opened.
            </div>
          </div>
          <select
            value={autoSwitchBackProfileId}
            onChange={(event) => setAutoSwitchBackProfile(event.target.value)}
            className="px-2 py-1.5 rounded-md bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] outline-none focus:border-[var(--color-accent)] transition-colors cursor-pointer"
          >
            <option value="">Previous profile</option>
            {profiles.map((profile) => (
              <option key={profile.id} value={profile.id}>
                {profile.name}
              </option>
            ))}
          </select>
        </div>
        <div className="settings-row">
          <span>Status</span>
          <span className="flex items-center gap-2">
            <span
              className="status-dot"
              style={{
                background: autoSwitchProfiles
                  ? "var(--color-success)"
                  : "var(--color-danger)",
              }}
            />
            {autoSwitchProfiles
              ? "Following the app in front"
              : "Off — profile stays as chosen"}
          </span>
        </div>
      </SectionCard>

      <SectionCard title="Call probe">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Call probe (test tool)</div>
            <div className="settings-hint">
              Starts a 15 minute test. Make a test call in WhatsApp or Discord
              (let it ring, answer, hang up). The probe writes window titles,
              screen text and buttons, and speaker/microphone use to
              logs\call-probe.log. It changes nothing in your macros.
            </div>
          </div>
          <button
            type="button"
            onClick={() => void toggleProbe()}
            disabled={probeBusy}
            className={`ui-btn ${probe?.running ? "ui-btn-ghost" : "ui-btn-primary"}`}
            title={
              probe?.running ? "Stop the call probe" : "Start the call probe"
            }
          >
            <Icon name="power" size={14} />
            {probeBusy ? "Working…" : probe?.running ? "Stop" : "Start"}
          </button>
        </div>
        <div className="settings-row">
          <span>Status</span>
          <span className="flex items-center gap-2">
            <span
              className="status-dot"
              style={{
                background: probe?.running
                  ? "var(--color-success)"
                  : "var(--color-text-muted)",
              }}
            />
            {probe?.running ? "Recording call signals" : "Not running"}
          </span>
        </div>
        {probe?.logPath && (
          <div className="settings-row">
            <div className="settings-hint font-mono break-all">
              {probe.logPath}
            </div>
            <button
              type="button"
              onClick={() => void openLogsFolder().catch(() => {})}
              className="ui-btn ui-btn-ghost"
            >
              <Icon name="folder" size={14} />
              Open folder
            </button>
          </div>
        )}
        {probeError && <p className="settings-error text-[10px]">{probeError}</p>}
      </SectionCard>

      <SectionCard title="Diagnostics">
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Application logs</div>
            <div className="settings-hint font-mono">
              %APPDATA%\com.ayman.macrodeck\logs\app.log
            </div>
          </div>
          <button
            type="button"
            onClick={() => void openLogsFolder().catch(() => {})}
            className="ui-btn ui-btn-ghost"
          >
            <Icon name="folder" size={14} />
            Open folder
          </button>
        </div>
        <div className="settings-row">
          <div>
            <div className="settings-row-title">Configuration file</div>
            <div className="settings-hint font-mono">
              %APPDATA%\com.ayman.macrodeck\config.json
            </div>
          </div>
          <span className="settings-hint">Backed up automatically</span>
        </div>
      </SectionCard>

      <SectionCard title="Integrations">
        <div>
          <div className="settings-row-title">SteamGridDB API key</div>
          <div className="settings-hint">
            Optional. Used by the key image search in the button editor.
            {apiKey ? " A key is saved." : " No key saved yet."}
          </div>
          <input
            type="password"
            value={apiKey}
            onChange={(event) => setImageSearchApiKey(event.target.value)}
            placeholder="SteamGridDB API key"
            className="settings-input mt-2"
          />
          <p className="settings-hint mt-1">
            Free key at steamgriddb.com. Auto search tries SteamGridDB first,
            then the web.
          </p>
        </div>
      </SectionCard>
    </div>
  );
}
