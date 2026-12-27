import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { useAppStore } from "../store";
import {
  ACTION_REGISTRY,
  createAction,
  getActionDef,
} from "../lib/actionRegistry";
import type { ActionDefinition, ButtonAction, ParamField } from "../types";


interface Props {
  actions: ButtonAction[];
  onChange: (actions: ButtonAction[]) => void;
  onPickApplication: (actionId: string) => void;
  appPickerError?: string;
  /** The app this button's other music actions already use, so a new music
   * action starts with the same player instead of an empty field. */
  mediaAppSeed?: string;
}

/**
 * Stream-Deck style multi-action editor: every action is a step, the list runs
 * from top to bottom, and each step can wait before the next one starts.
 */
export function ActionEditor({
  actions,
  onChange,
  onPickApplication,
  appPickerError,
  mediaAppSeed,
}: Props) {
  const [pickerOpen, setPickerOpen] = useState(actions.length === 0);
  const [query, setQuery] = useState("");

  const patchAction = (actionId: string, changes: Partial<ButtonAction>) => {
    onChange(
      actions.map((action) =>
        action.id === actionId ? { ...action, ...changes } : action,
      ),
    );
  };

  const addAction = (type: string) => {
    const action = createAction(type);
    if (type === "media_app" && mediaAppSeed) {
      action.params = { ...action.params, target: mediaAppSeed };
    }
    onChange([...actions, action]);
    setPickerOpen(false);
    setQuery("");
    if (type === "open_application") onPickApplication(action.id);
  };

  const removeAction = (actionId: string) => {
    onChange(actions.filter((action) => action.id !== actionId));
  };

  const moveAction = (index: number, direction: -1 | 1) => {
    const next = [...actions];
    const target = index + direction;
    if (target < 0 || target >= next.length) return;
    [next[index], next[target]] = [next[target], next[index]];
    onChange(next);
  };

  const needle = query.trim().toLowerCase();
  const matches = ACTION_REGISTRY.filter(
    (def) =>
      !needle ||
      def.name.toLowerCase().includes(needle) ||
      def.description.toLowerCase().includes(needle) ||
      def.type.toLowerCase().includes(needle),
  );

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <span className="text-[10px] font-semibold tracking-wider text-[var(--color-text-muted)]">
            ACTIONS
          </span>
          <span className="px-1.5 py-0.5 rounded-md bg-[var(--color-bg-card)] border border-[var(--color-border)] text-[10px] font-mono text-[var(--color-text-secondary)]">
            {actions.length}
          </span>
        </div>
        {actions.length > 1 && (
          <span className="text-[10px] text-[var(--color-text-muted)]">
            runs top → bottom
          </span>
        )}
      </div>

      {actions.length === 0 && (
        <div className="rounded-xl border border-dashed border-[var(--color-border)] px-4 py-5 text-center">
          <div className="text-lg mb-1">⚡</div>
          <p className="text-xs text-[var(--color-text-secondary)]">
            This button does nothing yet.
          </p>
          <p className="text-[10px] text-[var(--color-text-muted)] mt-0.5">
            Add one action, or chain several to run them in order.
          </p>
        </div>
      )}

      <div className="space-y-2">
        {actions.map((action, index) => {
          const def = getActionDef(action.type);
          return (
            <div
              key={action.id}
              className="group relative rounded-xl border border-[var(--color-border)] bg-[var(--color-bg-card)] overflow-hidden transition-colors hover:border-[var(--color-border-hover)]"
            >
              <div className="flex items-center gap-2 px-3 py-2.5">
                <span className="w-6 h-6 shrink-0 rounded-full bg-[var(--color-accent)]/15 border border-[var(--color-accent)]/30 text-[var(--color-accent)] text-[11px] font-semibold flex items-center justify-center">
                  {index + 1}
                </span>
                <span className="text-sm leading-none">{def?.icon ?? "⚡"}</span>
                <span className="flex-1 min-w-0 truncate text-xs font-medium text-[var(--color-text-primary)]">
                  {def?.name ?? action.type}
                </span>
                <div className="flex items-center gap-0.5">
                  <IconButton
                    label="Move up"
                    disabled={index === 0}
                    onClick={() => moveAction(index, -1)}
                  >
                    ▲
                  </IconButton>
                  <IconButton
                    label="Move down"
                    disabled={index === actions.length - 1}
                    onClick={() => moveAction(index, 1)}
                  >
                    ▼
                  </IconButton>
                  <IconButton
                    label="Remove action"
                    danger
                    onClick={() => removeAction(action.id)}
                  >
                    ✕
                  </IconButton>
                </div>
              </div>

              {def && def.paramSchema.length > 0 && (
                <div className="px-3 pb-2.5 space-y-2">
                  {def.paramSchema.map((field) => (
                    <ParamInput
                      key={field.key}
                      field={field}
                      def={def}
                      value={action.params[field.key] ?? ""}
                      onChange={(value) =>
                        patchAction(action.id, {
                          params: { ...action.params, [field.key]: value },
                        })
                      }
                      onPickApplication={() => onPickApplication(action.id)}
                    />
                  ))}
                </div>
              )}

              <div className="flex items-center gap-1.5 flex-wrap px-3 py-2 border-t border-[var(--color-border)]/70 bg-[var(--color-bg-primary)]/40">
                <span className="text-[10px] text-[var(--color-text-muted)]">
                  Wait before next
                </span>
                {[0, 250, 500, 1000, 2000].map((ms) => (
                  <button
                    key={ms}
                    type="button"
                    onClick={() =>
                      patchAction(action.id, {
                        delayAfter: ms === 0 ? undefined : ms,
                      })
                    }
                    className={`px-2 py-0.5 rounded-md border text-[10px] font-medium transition-colors cursor-pointer ${
                      (action.delayAfter ?? 0) === ms
                        ? "bg-[var(--color-accent)]/15 border-[var(--color-accent)]/40 text-[var(--color-accent)]"
                        : "bg-[var(--color-bg-card)] border-[var(--color-border)] text-[var(--color-text-muted)] hover:text-[var(--color-text-primary)]"
                    }`}
                  >
                    {ms === 0 ? "none" : ms >= 1000 ? `${ms / 1000}s` : `${ms}ms`}
                  </button>
                ))}
                <input
                  type="number"
                  min={0}
                  step={100}
                  value={action.delayAfter ?? 0}
                  onChange={(event) =>
                    patchAction(action.id, {
                      delayAfter: Number(event.target.value) || undefined,
                    })
                  }
                  className="w-16 px-1.5 py-0.5 rounded-md bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[10px] text-[var(--color-text-primary)] outline-none focus:border-[var(--color-accent)]"
                />
                <span className="text-[10px] text-[var(--color-text-muted)]">ms</span>
                <span className="ml-auto flex items-center gap-1.5">
                  <span className="text-[10px] text-[var(--color-text-muted)]">
                    Popup
                  </span>
                  <button
                    type="button"
                    title="Show the on-screen popup when this action runs"
                    onClick={() =>
                      patchAction(action.id, {
                        params: {
                          ...action.params,
                          showPopup: action.params.showPopup === false,
                        },
                      })
                    }
                    className={`px-2 py-0.5 rounded-md border text-[10px] font-medium transition-colors cursor-pointer ${
                      action.params.showPopup === false
                        ? "bg-[var(--color-bg-card)] border-[var(--color-border)] text-[var(--color-text-muted)]"
                        : "bg-[var(--color-success)]/15 border-[var(--color-success)]/30 text-[var(--color-success)]"
                    }`}
                  >
                    {action.params.showPopup === false ? "OFF" : "ON"}
                  </button>
                </span>
              </div>
            </div>
          );
        })}
      </div>

      <button
        type="button"
        onClick={() => setPickerOpen((openState) => !openState)}
        className={`w-full flex items-center justify-center gap-2 px-3 py-2.5 rounded-xl border text-xs font-medium transition-colors cursor-pointer ${
          pickerOpen
            ? "bg-[var(--color-accent)]/10 border-[var(--color-accent)]/40 text-[var(--color-accent)]"
            : "bg-[var(--color-bg-card)] border-dashed border-[var(--color-border)] text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)] hover:border-[var(--color-border-hover)]"
        }`}
      >
        <span className="text-sm leading-none">＋</span>
        {actions.length === 0 ? "Add an action" : "Add another action"}
      </button>

      {pickerOpen && (
        <div className="rounded-xl border border-[var(--color-border)] bg-[var(--color-bg-primary)] p-2.5 space-y-2">
          <input
            autoFocus
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") setPickerOpen(false);
              if (event.key === "Enter" && matches.length > 0) {
                addAction(matches[0].type);
              }
            }}
            placeholder="Search actions…"
            className="w-full px-2.5 py-1.5 rounded-lg bg-[var(--color-bg-card)] border border-[var(--color-border)] text-xs text-[var(--color-text-primary)] placeholder:text-[var(--color-text-muted)] outline-none focus:border-[var(--color-accent)]"
          />
          <div className="grid grid-cols-2 gap-1.5 max-h-64 overflow-y-auto">
            {matches.map((def) => (
              <button
                key={def.type}
                type="button"
                onClick={() => addAction(def.type)}
                title={def.description}
                className="flex items-center gap-2 px-2.5 py-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-bg-card)] text-left transition-colors cursor-pointer hover:border-[var(--color-accent)]/50 hover:bg-[var(--color-accent)]/10"
              >
                <span className="text-sm leading-none shrink-0">{def.icon}</span>
                <span className="text-[11px] font-medium text-[var(--color-text-primary)] truncate">
                  {def.name}
                </span>
              </button>
            ))}
            {matches.length === 0 && (
              <p className="col-span-2 text-[10px] text-[var(--color-text-muted)] px-1 py-2">
                No action matches “{query}”.
              </p>
            )}
          </div>
        </div>
      )}

      {appPickerError && (
        <p className="text-[10px] text-[var(--color-danger)]">{appPickerError}</p>
      )}
      {mediaAppSeed && actions.some((action) => action.type === "media_app") && (
        <p className="text-[10px] text-[var(--color-text-muted)]">
          Music actions of this button share one app ({mediaAppSeed}) — changing
          it here changes it in Tap, Hold and the second press too.
        </p>
      )}
    </div>
  );
}

function IconButton({
  children,
  label,
  onClick,
  disabled,
  danger,
}: {
  children: React.ReactNode;
  label: string;
  onClick: () => void;
  disabled?: boolean;
  danger?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      title={label}
      aria-label={label}
      className={`w-6 h-6 flex items-center justify-center rounded-md text-[10px] transition-colors cursor-pointer disabled:opacity-20 disabled:cursor-not-allowed ${
        danger
          ? "text-[var(--color-text-muted)] hover:text-[var(--color-danger)] hover:bg-[var(--color-danger)]/10"
          : "text-[var(--color-text-muted)] hover:text-[var(--color-text-primary)] hover:bg-[var(--color-bg-card-hover)]"
      }`}
    >
      {children}
    </button>
  );
}

const MODIFIER_CODES = new Set([
  "ControlLeft",
  "ControlRight",
  "AltLeft",
  "AltRight",
  "ShiftLeft",
  "ShiftRight",
  "MetaLeft",
  "MetaRight",
]);

/** Key names the Rust sender understands (letters, digits, F-keys and named keys). */
function keyNameFromEvent(event: KeyboardEvent): string | null {
  const code = event.code;
  if (!code) return null;

  if (code.startsWith("Key")) return code.slice(3);
  if (code.startsWith("Digit")) return code.slice(5);
  if (/^F([1-9]|1\d|2[0-4])$/.test(code)) return code;

  if (code.startsWith("Numpad")) {
    const rest = code.slice("Numpad".length);
    if (/^\d$/.test(rest)) return rest;
    if (rest === "Enter") return "Enter";
    return null;
  }

  const named: Record<string, string> = {
    Space: "Space",
    Enter: "Enter",
    Tab: "Tab",
    Escape: "Esc",
    Backspace: "Backspace",
    Delete: "Delete",
    Insert: "Insert",
    Home: "Home",
    End: "End",
    PageUp: "PageUp",
    PageDown: "PageDown",
    ArrowUp: "Up",
    ArrowDown: "Down",
    ArrowLeft: "Left",
    ArrowRight: "Right",
    PrintScreen: "PrintScreen",
    CapsLock: "CapsLock",
    NumLock: "NumLock",
    ScrollLock: "ScrollLock",
    BracketLeft: "[",
    BracketRight: "]",
    Backslash: "\\",
    Semicolon: ";",
    Quote: "'",
    Comma: ",",
    Period: ".",
    Slash: "/",
    Backquote: "`",
    Minus: "-",
    Equal: "=",
  };

  return named[code] ?? null;
}

/** Records a real key combination instead of typing it by hand. */
function ShortcutRecorder({
  value,
  onChange,
}: {
  value: string;
  onChange: (value: string) => void;
}) {
  const [capturing, setCapturing] = useState(false);
  const [live, setLive] = useState<string[]>([]);
  const [hint, setHint] = useState("");

  useEffect(() => {
    if (!capturing) return;

    const handleDown = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();

      if (event.code === "Escape") {
        setCapturing(false);
        setLive([]);
        setHint("");
        return;
      }

      const modifiers: string[] = [];
      if (event.ctrlKey) modifiers.push("Ctrl");
      if (event.altKey) modifiers.push("Alt");
      if (event.shiftKey) modifiers.push("Shift");
      if (event.metaKey) modifiers.push("Win");

      if (MODIFIER_CODES.has(event.code)) {
        setLive(modifiers);
        setHint("Now press the main key…");
        return;
      }

      const main = keyNameFromEvent(event);
      if (!main) {
        setHint(
          "That key cannot be sent yet. Use a letter, number, F-key, arrow or Enter/Tab/Esc.",
        );
        return;
      }

      const combo = [...modifiers, main].join("+");
      setLive([...modifiers, main]);
      onChange(combo);
      setCapturing(false);
      setLive([]);
      setHint("");
    };

    const handleUp = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
    };

    window.addEventListener("keydown", handleDown, true);
    window.addEventListener("keyup", handleUp, true);
    return () => {
      window.removeEventListener("keydown", handleDown, true);
      window.removeEventListener("keyup", handleUp, true);
    };
  }, [capturing, onChange]);

  const keys = capturing ? live : value ? value.split("+") : [];

  return (
    <div>
      <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
        Shortcut
      </label>
      <div
        className={`rounded-lg border bg-[var(--color-bg-primary)] px-2 py-2 transition-colors ${
          capturing
            ? "border-[var(--color-accent)] ring-2 ring-[var(--color-accent)]/25"
            : "border-[var(--color-border)]"
        }`}
      >
        <div className="flex items-center gap-1 flex-wrap min-h-6">
          {keys.length === 0 ? (
            <span className="text-[11px] text-[var(--color-text-muted)] px-1">
              {capturing ? "Listening…" : "No shortcut recorded yet"}
            </span>
          ) : (
            keys.map((key, index) => (
              <span
                key={`${key}-${index}`}
                className="px-1.5 py-0.5 rounded-md bg-[var(--color-bg-card)] border border-[var(--color-border)] text-[11px] font-mono text-[var(--color-text-primary)]"
              >
                {key}
              </span>
            ))
          )}
        </div>
        <div className="flex items-center gap-2 mt-2">
          <button
            type="button"
            onClick={() => {
              setCapturing((current) => !current);
              setLive([]);
              setHint(capturing ? "" : "Press the keys you want to send…");
            }}
            className={`px-2.5 py-1 rounded-md text-[11px] font-medium border transition-colors cursor-pointer ${
              capturing
                ? "bg-[var(--color-accent)] text-white border-[var(--color-accent)] animate-pulse"
                : "bg-[var(--color-accent)]/15 border-[var(--color-accent)]/40 text-[var(--color-accent)] hover:bg-[var(--color-accent)]/25"
            }`}
          >
            {capturing ? "Listening…" : value ? "Record again" : "Click, then press keys"}
          </button>
          {value && !capturing && (
            <button
              type="button"
              onClick={() => onChange("")}
              className="px-2 py-1 rounded-md text-[11px] text-[var(--color-text-muted)] hover:text-[var(--color-danger)] transition-colors cursor-pointer"
            >
              Clear
            </button>
          )}
        </div>
      </div>
      <p className="text-[10px] text-[var(--color-text-muted)] mt-1">
        {hint || "Example: hold Ctrl and press A to record Ctrl+A."}
      </p>
    </div>
  );
}

/**
 * Pick the one app whose music a button controls. The text stays editable, so
 * the app can be swapped by hand or from the list of players that are open.
 */
function MediaAppField({
  label,
  placeholder,
  value,
  onChange,
}: {
  label: string;
  placeholder?: string;
  value: string;
  onChange: (value: string) => void;
}) {
  const [apps, setApps] = useState<string[]>([]);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [loading, setLoading] = useState(false);

  const togglePicker = async () => {
    if (pickerOpen) {
      setPickerOpen(false);
      return;
    }
    setPickerOpen(true);
    setLoading(true);
    try {
      setApps(await invoke<string[]>("list_media_apps"));
    } catch {
      setApps([]);
    } finally {
      setLoading(false);
    }
  };

  return (
    <div>
      <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
        {label}
      </label>
      <div className="flex gap-1.5">
        <input
          type="text"
          value={value}
          onChange={(event) => onChange(event.target.value)}
          placeholder={placeholder}
          className="flex-1 min-w-0 px-2 py-1.5 rounded-md bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] placeholder:text-[var(--color-text-muted)] font-mono outline-none focus:border-[var(--color-accent)] transition-colors"
        />
        <button
          type="button"
          onClick={() => void togglePicker()}
          className="px-2.5 py-1.5 rounded-md text-[11px] font-medium bg-[var(--color-accent)]/15 border border-[var(--color-accent)]/40 text-[var(--color-accent)] hover:bg-[var(--color-accent)]/25 transition-colors cursor-pointer whitespace-nowrap"
        >
          {pickerOpen ? "Close" : "Choose app…"}
        </button>
      </div>
      {pickerOpen && (
        <div className="mt-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-bg-primary)] p-1 max-h-40 overflow-auto">
          {loading && (
            <p className="px-2 py-1.5 text-[10px] text-[var(--color-text-muted)]">
              Looking for apps that have music open…
            </p>
          )}
          {!loading && apps.length === 0 && (
            <p className="px-2 py-1.5 text-[10px] text-[var(--color-text-muted)] leading-relaxed">
              No app has music open right now. Start a song in it, then press
              Choose app… again — or type its name.
            </p>
          )}
          {apps.map((app) => (
            <button
              key={app}
              type="button"
              onClick={() => {
                onChange(app);
                setPickerOpen(false);
              }}
              className={`w-full text-left px-2 py-1.5 rounded-md text-[11px] transition-colors cursor-pointer ${
                app.toLowerCase() === value.trim().toLowerCase()
                  ? "bg-[var(--color-accent)]/20 text-[var(--color-accent)]"
                  : "text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-card)] hover:text-[var(--color-text-primary)]"
              }`}
            >
              {app}
            </button>
          ))}
        </div>
      )}
      <p className="text-[10px] text-[var(--color-text-muted)] mt-1">
        The app that plays your music — pick it from the list or type its name.
      </p>
    </div>
  );
}

interface GameEntry {
  name: string;
  path: string;
}

interface SteamGame {
  appId: string;
  name: string;
}

function parseGames(value: string): GameEntry[] {
  try {
    const parsed = JSON.parse(value || "[]");
    if (!Array.isArray(parsed)) return [];
    return parsed.map((item) =>
      typeof item === "string"
        ? { name: "", path: item }
        : { name: String(item?.name ?? ""), path: String(item?.path ?? "") },
    );
  } catch {
    return [];
  }
}

function gameNameFromPath(path: string): string {
  const steam = path.match(/steam:\/\/rungameid\/(\d+)/i);
  if (steam) return `Steam game ${steam[1]}`;
  const leaf = path.split(/[\\/]/).pop() ?? path;
  return leaf.replace(/\.[^.]+$/, "") || path;
}

/**
 * The list of games a Random Game action chooses from. The list is saved as
 * JSON text, so every other action parameter stays a plain string.
 */
function GameListField({
  label,
  value,
  onChange,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
}) {
  const games = parseGames(value);
  const commit = (next: GameEntry[]) => onChange(JSON.stringify(next));
  const patch = (index: number, changes: Partial<GameEntry>) =>
    commit(games.map((game, i) => (i === index ? { ...game, ...changes } : game)));

  const isAdded = (appId: string) => {
    const steamPath = `steam://rungameid/${appId}`.toLowerCase();
    return games.some(
      (game) => game.path.trim().toLowerCase() === steamPath,
    );
  };

  const [steamOpen, setSteamOpen] = useState(false);
  const [steamGames, setSteamGames] = useState<SteamGame[]>([]);
  const [steamLoading, setSteamLoading] = useState(false);
  const [steamError, setSteamError] = useState("");
  const [steamQuery, setSteamQuery] = useState("");
  const [steamSelected, setSteamSelected] = useState<string[]>([]);

  const addGames = async () => {
    try {
      const selected = await open({
        multiple: true,
        filters: [
          { name: "Games", extensions: ["exe", "lnk", "bat", "cmd", "url"] },
          { name: "All files", extensions: ["*"] },
        ],
      });
      const paths = Array.isArray(selected)
        ? selected
        : typeof selected === "string"
          ? [selected]
          : [];
      if (paths.length === 0) return;
      commit([
        ...games,
        ...paths.map((path) => ({ name: gameNameFromPath(path), path })),
      ]);
    } catch {
      // cancelled — the dialog returned nothing
    }
  };

  const toggleSteamPicker = async () => {
    if (steamOpen) {
      setSteamOpen(false);
      return;
    }
    setSteamOpen(true);
    setSteamQuery("");
    setSteamSelected([]);
    setSteamError("");
    setSteamLoading(true);
    try {
      const list = await invoke<SteamGame[]>("list_steam_games");
      setSteamGames(list);
      if (list.length === 0) {
        setSteamError(
          "No installed Steam games found. Check the Steam path in Settings → Steam accounts.",
        );
      }
    } catch (error) {
      setSteamGames([]);
      setSteamError(String(error));
    } finally {
      setSteamLoading(false);
    }
  };

  const toggleSteamGame = (appId: string) =>
    setSteamSelected((current) =>
      current.includes(appId)
        ? current.filter((id) => id !== appId)
        : [...current, appId],
    );

  const selectedAvailable = steamSelected.filter((appId) => !isAdded(appId));

  const addSelectedSteam = () => {
    const picked = steamGames.filter(
      (game) => selectedAvailable.includes(game.appId) && !isAdded(game.appId),
    );
    if (picked.length === 0) return;
    commit([
      ...games,
      ...picked.map((game) => ({
        name: game.name,
        path: `steam://rungameid/${game.appId}`,
      })),
    ]);
    setSteamSelected([]);
    setSteamOpen(false);
    setSteamQuery("");
  };

  const steamNeedle = steamQuery.trim().toLowerCase();
  const shownSteamGames = steamGames.filter(
    (game) => !steamNeedle || game.name.toLowerCase().includes(steamNeedle),
  );

  return (
    <div>
      <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
        {label}
      </label>
      <div className="space-y-1.5">
        {games.map((game, index) => (
          <div
            key={index}
            className="rounded-lg border border-[var(--color-border)] bg-[var(--color-bg-primary)] p-1.5 space-y-1.5"
          >
            <div className="flex items-center gap-1.5">
              <span className="w-5 h-5 shrink-0 rounded-full bg-[var(--color-accent)]/15 border border-[var(--color-accent)]/30 text-[var(--color-accent)] text-[10px] font-semibold flex items-center justify-center">
                {index + 1}
              </span>
              <input
                type="text"
                value={game.name}
                onChange={(event) =>
                  patch(index, { name: event.target.value })
                }
                placeholder="Game name"
                className="flex-1 min-w-0 px-2 py-1 rounded-md bg-[var(--color-bg-card)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] placeholder:text-[var(--color-text-muted)] outline-none focus:border-[var(--color-accent)] transition-colors"
              />
              <IconButton
                label="Remove game"
                danger
                onClick={() => commit(games.filter((_, i) => i !== index))}
              >
                ✕
              </IconButton>
            </div>
            <input
              type="text"
              value={game.path}
              onChange={(event) =>
                patch(index, { path: event.target.value })
              }
              placeholder="C:\\Games\\game.lnk  or  steam://rungameid/123456"
              className="w-full px-2 py-1 rounded-md bg-[var(--color-bg-card)] border border-[var(--color-border)] text-[10px] font-mono text-[var(--color-text-primary)] placeholder:text-[var(--color-text-muted)] outline-none focus:border-[var(--color-accent)] transition-colors"
            />
          </div>
        ))}
      </div>
      {games.length === 0 && (
        <p className="text-[10px] text-[var(--color-text-muted)] py-1">
          No games yet. Add the games you want to pick from.
        </p>
      )}
      <div className="mt-1.5 grid grid-cols-2 gap-1.5">
        <button
          type="button"
          onClick={() => void addGames()}
          className="flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-lg text-[11px] font-medium bg-[var(--color-accent)]/15 border border-[var(--color-accent)]/40 text-[var(--color-accent)] hover:bg-[var(--color-accent)]/25 transition-colors cursor-pointer"
        >
          <span className="text-sm leading-none">＋</span>
          Add game…
        </button>
        <button
          type="button"
          onClick={() => void toggleSteamPicker()}
          className={`flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-lg text-[11px] font-medium border transition-colors cursor-pointer ${
            steamOpen
              ? "bg-[var(--color-accent)]/20 border-[var(--color-accent)]/60 text-[var(--color-accent)]"
              : "bg-[var(--color-bg-primary)] border-[var(--color-border)] text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)] hover:border-[var(--color-border-hover)]"
          }`}
        >
          <span className="text-sm leading-none">🎮</span>
          {steamOpen ? "Close list" : "Add from Steam…"}
        </button>
      </div>
      {steamOpen && (
        <div className="mt-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-bg-primary)] p-2 space-y-1.5">
          <input
            autoFocus
            value={steamQuery}
            onChange={(event) => setSteamQuery(event.target.value)}
            placeholder="Search your Steam games…"
            className="w-full px-2 py-1 rounded-md bg-[var(--color-bg-card)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] placeholder:text-[var(--color-text-muted)] outline-none focus:border-[var(--color-accent)]"
          />
          {steamLoading && (
            <p className="px-1 py-1.5 text-[10px] text-[var(--color-text-muted)]">
              Reading your Steam library…
            </p>
          )}
          {!steamLoading && steamError && (
            <p className="px-1 py-1.5 text-[10px] text-[var(--color-warning)] leading-relaxed">
              {steamError}
            </p>
          )}
          {!steamLoading && !steamError && shownSteamGames.length === 0 && (
            <p className="px-1 py-1.5 text-[10px] text-[var(--color-text-muted)]">
              No Steam game matches “{steamQuery}”.
            </p>
          )}
          {!steamLoading && shownSteamGames.length > 0 && (
            <div className="max-h-48 overflow-y-auto space-y-0.5">
              {shownSteamGames.map((game) => {
                const added = isAdded(game.appId);
                const picked = steamSelected.includes(game.appId);
                return (
                  <button
                    key={game.appId}
                    type="button"
                    disabled={added}
                    onClick={() => toggleSteamGame(game.appId)}
                    className={`w-full flex items-center gap-2 text-left px-2 py-1 rounded-md text-[11px] transition-colors ${
                      added
                        ? "text-[var(--color-text-muted)] cursor-default"
                        : picked
                          ? "bg-[var(--color-accent)]/20 text-[var(--color-accent)] cursor-pointer"
                          : "text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-card)] hover:text-[var(--color-text-primary)] cursor-pointer"
                    }`}
                  >
                    <span
                      className={`w-4 h-4 shrink-0 rounded border flex items-center justify-center text-[9px] ${
                        added || picked
                          ? "bg-[var(--color-accent)]/30 border-[var(--color-accent)]/60 text-[var(--color-accent)]"
                          : "border-[var(--color-border)]"
                      }`}
                    >
                      {added || picked ? "✓" : ""}
                    </span>
                    <span className="flex-1 min-w-0 truncate">{game.name}</span>
                    {added && (
                      <span className="text-[9px] uppercase tracking-wider text-[var(--color-text-muted)]">
                        Added
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          )}
          <button
            type="button"
            disabled={selectedAvailable.length === 0}
            onClick={addSelectedSteam}
            className="w-full px-2.5 py-1.5 rounded-lg text-[11px] font-medium bg-[var(--color-accent)]/15 border border-[var(--color-accent)]/40 text-[var(--color-accent)] hover:bg-[var(--color-accent)]/25 transition-colors cursor-pointer disabled:opacity-30 disabled:cursor-not-allowed"
          >
            Add selected
            {selectedAvailable.length > 0 ? ` (${selectedAvailable.length})` : ""}
          </button>
        </div>
      )}
      <p className="text-[10px] text-[var(--color-text-muted)] mt-1">
        Pick shortcuts (.lnk), .exe files, or Steam games from your installed
        library. With two or more games, a pick never repeats the same game
        twice in a row.
      </p>
    </div>
  );
}

function ParamInput({
  field,
  def,
  value,
  onChange,
  onPickApplication,
}: {
  field: ParamField;
  def: ActionDefinition;
  value: string | number | boolean;
  onChange: (value: string | boolean) => void;
  onPickApplication?: () => void;
}) {
  const [options, setOptions] = useState<string[]>(field.options ?? []);
  const [loading, setLoading] = useState(false);
  const [testMessage, setTestMessage] = useState("");
  const profiles = useAppStore((s) => s.config.profiles);

  // Older buttons store the profile name. Migrate them to the stable id so a
  // later rename cannot break the button.
  useEffect(() => {
    if (def.type !== "switch_profile" || field.key !== "profile") return;
    const current = String(value);
    if (!current) return;
    const legacy = profiles.find((p) => p.name === current && p.id !== current);
    if (legacy) onChange(legacy.id);
  }, [def.type, field.key, value, profiles, onChange]);

  useEffect(() => {
    let cancelled = false;
    if (def.loadOptions) {
      setLoading(true);
      def
        .loadOptions(field.key)
        .then((loaded) => {
          // An action that loads one field dynamically (the monitor list, the
          // audio devices) must not wipe the fixed choices of its other fields.
          if (!cancelled) {
            setOptions(loaded.length > 0 ? loaded : (field.options ?? []));
          }
        })
        .finally(() => {
          if (!cancelled) setLoading(false);
        });
    }
    return () => {
      cancelled = true;
    };
  }, [def, field.key]);

  if (def.type === "random_game" && field.key === "mode") {
    const raw = String(value);
    const mode = raw === "popup" ? "popup" : raw === "reroll" ? "reroll" : "launch";
    const optionClass = (active: boolean) =>
      `flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-lg border text-[11px] font-medium transition-colors cursor-pointer ${
        active
          ? "bg-[var(--color-accent)]/20 border-[var(--color-accent)]/60 text-[var(--color-accent)]"
          : "bg-[var(--color-bg-primary)] border-[var(--color-border)] text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)] hover:border-[var(--color-border-hover)]"
      }`;
    return (
      <div>
        <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
          {field.label}
        </label>
        <div className="grid grid-cols-2 gap-1.5">
          <button
            type="button"
            onClick={() => onChange("launch")}
            className={optionClass(mode === "launch")}
          >
            🎮 Launch game
          </button>
          <button
            type="button"
            onClick={() => onChange("popup")}
            className={optionClass(mode === "popup")}
          >
            🖥️ Popup only
          </button>
          <button
            type="button"
            onClick={() => onChange("reroll")}
            className={`${optionClass(mode === "reroll")} col-span-2`}
          >
            🎰 Hold to reroll &amp; launch
          </button>
        </div>
        <p className="text-[10px] text-[var(--color-text-muted)] mt-1">
          {mode === "popup"
            ? "Picks a game and shows its name on the monitor for 4 seconds. It does not start the game."
            : mode === "reroll"
              ? "Hold the key: the name changes on the monitor. Release the key to launch the game shown. A quick tap picks one game and launches it."
              : "Picks a game and starts it. Its name shows on the monitor while it opens."}
        </p>
      </div>
    );
  }

  if (def.type === "type_text" && field.key === "mode") {
    const mode = String(value) === "paste" ? "paste" : "type";
    const optionClass = (active: boolean) =>
      `flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-lg border text-[11px] font-medium transition-colors cursor-pointer ${
        active
          ? "bg-[var(--color-accent)]/20 border-[var(--color-accent)]/60 text-[var(--color-accent)]"
          : "bg-[var(--color-bg-primary)] border-[var(--color-border)] text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)] hover:border-[var(--color-border-hover)]"
      }`;
    return (
      <div>
        <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
          {field.label}
        </label>
        <div className="grid grid-cols-2 gap-1.5">
          <button
            type="button"
            onClick={() => onChange("type")}
            className={optionClass(mode === "type")}
          >
            ⌨️ Type the text
          </button>
          <button
            type="button"
            onClick={() => onChange("paste")}
            className={optionClass(mode === "paste")}
          >
            📋 Paste it (Ctrl+V)
          </button>
        </div>
        <p className="text-[10px] text-[var(--color-text-muted)] mt-1">
          {mode === "paste"
            ? "Copies the text to your clipboard, then presses Ctrl+V. The copied text replaces what was in your clipboard."
            : "Sends the text one character at a time, the way an on-screen keyboard does. A new line presses Enter."}
        </p>
      </div>
    );
  }

  if (field.type === "textarea") {
    return (
      <div>
        <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
          {field.label}
        </label>
        <textarea
          rows={3}
          value={String(value)}
          onChange={(event) => onChange(event.target.value)}
          placeholder={field.placeholder}
          className="w-full px-2 py-1.5 rounded-md bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] placeholder:text-[var(--color-text-muted)] outline-none focus:border-[var(--color-accent)] transition-colors resize-y"
        />
      </div>
    );
  }

  if (field.type === "gamelist") {
    return (
      <GameListField
        label={field.label}
        value={String(value)}
        onChange={onChange}
      />
    );
  }

  if (field.type === "keycapture") {
    return <ShortcutRecorder value={String(value)} onChange={onChange} />;
  }

  if (field.type === "audiofile") {
    const pickSound = async () => {
      setTestMessage("");
      try {
        const selected = await open({
          multiple: false,
          filters: [
            { name: "Audio", extensions: ["wav", "mp3", "m4a", "wma", "aac", "flac", "ogg"] },
            { name: "All files", extensions: ["*"] },
          ],
        });
        if (typeof selected === "string") onChange(selected);
      } catch {
        // ignored — the user cancelled the dialog
      }
    };

    const testSound = async () => {
      const path = String(value).trim();
      if (!path) return;
      setTestMessage("");
      try {
        await invoke<string>("execute_action", {
          actionType: "play_sound",
          params: { path },
        });
        setTestMessage("Playing…");
      } catch (error) {
        setTestMessage(String(error));
      }
    };

    return (
      <div>
        <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
          {field.label}
        </label>
        <div className="flex gap-1.5">
          <input
            type="text"
            value={String(value)}
            onChange={(event) => onChange(event.target.value)}
            placeholder={field.placeholder}
            className="flex-1 min-w-0 px-2 py-1.5 rounded-md bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] placeholder:text-[var(--color-text-muted)] font-mono outline-none focus:border-[var(--color-accent)]"
          />
          <button
            type="button"
            onClick={() => void pickSound()}
            className="px-2 py-1.5 rounded-md text-[11px] font-medium bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)] hover:border-[var(--color-border-hover)] transition-colors cursor-pointer whitespace-nowrap"
          >
            Choose…
          </button>
          <button
            type="button"
            onClick={() => void testSound()}
            disabled={!String(value).trim()}
            title="Play this sound now"
            className="w-8 flex items-center justify-center rounded-md bg-[var(--color-accent)]/15 border border-[var(--color-accent)]/40 text-[var(--color-accent)] hover:bg-[var(--color-accent)]/25 transition-colors cursor-pointer disabled:opacity-30 disabled:cursor-not-allowed"
          >
            ▶
          </button>
        </div>
        <p className="text-[10px] text-[var(--color-text-muted)] mt-1">
          {testMessage ||
            "WAV, MP3, M4A, WMA… The sound plays in the background while the next action runs."}
        </p>
      </div>
    );
  }

  if (def.type === "switch_profile" && field.key === "profile") {
    return (
      <div>
        <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
          {field.label}
        </label>
        <select
          value={String(value)}
          onChange={(event) => onChange(event.target.value)}
          className="w-full px-2 py-1.5 rounded-md bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] outline-none focus:border-[var(--color-accent)] transition-colors cursor-pointer"
        >
          <option value="" disabled>
            Choose a profile
          </option>
          {String(value) && !profiles.some((p) => p.id === String(value)) && (
            <option value={String(value)}>{String(value)} (missing)</option>
          )}
          {profiles.map((profile) => (
            <option key={profile.id} value={profile.id}>
              {profile.name}
            </option>
          ))}
        </select>
        <p className="text-[10px] text-[var(--color-text-muted)] mt-1">
          Pressing this button&apos;s key activates the selected profile.
        </p>
      </div>
    );
  }

  if (def.type === "open_application" && field.key === "path") {
    return (
      <div>
        <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
          {field.label}
        </label>
        <div className="flex gap-1.5">
          <input
            type="text"
            value={String(value)}
            onChange={(event) => onChange(event.target.value)}
            placeholder={field.placeholder}
            className="flex-1 min-w-0 px-2 py-1.5 rounded-md bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] placeholder:text-[var(--color-text-muted)] font-mono outline-none focus:border-[var(--color-accent)] transition-colors"
          />
          <button
            type="button"
            onClick={onPickApplication}
            className="px-2.5 py-1.5 rounded-md text-[11px] font-medium bg-[var(--color-accent)]/15 border border-[var(--color-accent)]/40 text-[var(--color-accent)] hover:bg-[var(--color-accent)]/25 transition-colors cursor-pointer whitespace-nowrap"
          >
            Choose app…
          </button>
        </div>
        <p className="text-[10px] text-[var(--color-text-muted)] mt-1">
          Picking an app fills its icon, name and description automatically.
        </p>
      </div>
    );
  }

  // The app that owns the music: a name you can type, and a Choose app… button
  // that lists the apps Windows has a media session for right now.
  if (def.type === "media_app" && field.key === "target") {
    return (
      <MediaAppField
        label={field.label}
        placeholder={field.placeholder}
        value={String(value)}
        onChange={onChange}
      />
    );
  }

  const isSelect = field.type === "select" || options.length > 0;

  if (field.type === "boolean") {
    const on = value === true || value === "true";
    return (
      <div className="flex items-center justify-between gap-2">
        <label className="text-[10px] text-[var(--color-text-muted)]">
          {field.label}
        </label>
        <button
          type="button"
          onClick={() => onChange(!on)}
          className={`px-2.5 py-1 rounded-md border text-[11px] font-medium transition-colors cursor-pointer ${
            on
              ? "bg-[var(--color-success)]/15 text-[var(--color-success)] border-[var(--color-success)]/30"
              : "bg-[var(--color-bg-card)] text-[var(--color-text-muted)] border-[var(--color-border)]"
          }`}
        >
          {on ? "ON" : "OFF"}
        </button>
      </div>
    );
  }

  if (isSelect) {
    return (
      <div>
        <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
          {field.label}
        </label>
        <select
          value={String(value)}
          onChange={(event) => onChange(event.target.value)}
          className="w-full px-2 py-1.5 rounded-md bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] outline-none focus:border-[var(--color-accent)] transition-colors cursor-pointer"
        >
          <option value="" disabled>
            {loading ? "Loading..." : "Select..."}
          </option>
          {String(value) !== "" && !options.some((o) => o === String(value)) && (
            <option value={String(value)}>{String(value)}</option>
          )}
          {options.map((option) => (
            <option key={option} value={option}>
              {option}
            </option>
          ))}
        </select>
        {loading && (
          <p className="text-[10px] text-[var(--color-text-muted)] mt-1">
            Detecting devices...
          </p>
        )}
      </div>
    );
  }

  return (
    <div>
      <label className="text-[10px] text-[var(--color-text-muted)] mb-1 block">
        {field.label}
      </label>
      <input
        type="text"
        value={String(value)}
        onChange={(event) => onChange(event.target.value)}
        placeholder={field.placeholder}
        className="w-full px-2 py-1.5 rounded-md bg-[var(--color-bg-primary)] border border-[var(--color-border)] text-[11px] text-[var(--color-text-primary)] placeholder:text-[var(--color-text-muted)] outline-none focus:border-[var(--color-accent)] transition-colors"
      />
    </div>
  );
}
