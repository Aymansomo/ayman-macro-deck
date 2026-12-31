import type { ActionDefinition } from "../types";
import { invoke } from "@tauri-apps/api/core";
import { useAppStore } from "../store";
import { listMonitors } from "./backend";

export const ACTION_REGISTRY: ActionDefinition[] = [
  {
    type: "open_application",
    name: "Open Application",
    description:
      "Launch an application or open a shortcut — optionally on a chosen monitor, full screen or one half",
    icon: "📂",
    paramSchema: [
      { key: "path", label: "Application Path", type: "path", placeholder: "C:\\...\\app.exe or .lnk" },
      {
        key: "monitor",
        label: "Monitor",
        type: "select",
        dynamic: "monitors",
        defaultValue: "Primary",
      },
      {
        key: "placement",
        label: "Where",
        type: "select",
        options: ["keep", "full", "left", "right", "top", "bottom"],
        defaultValue: "keep",
      },
    ],
    async loadOptions(paramKey) {
      if (paramKey !== "monitor") return [];
      try {
        const monitors = await listMonitors();
        return ["Primary", ...monitors.map((monitor) => monitor.name)];
      } catch {
        return ["Primary"];
      }
    },
  },
  {
    type: "open_url",
    name: "Open URL",
    description: "Open a URL in the default browser",
    icon: "🌐",
    paramSchema: [
      { key: "url", label: "URL", type: "text", placeholder: "https://..." },
    ],
  },
  {
    type: "switch_steam_account",
    name: "Switch Steam Account",
    description: "Switch Steam account via shortcut",
    icon: "🎮",
    paramSchema: [
      {
        key: "account",
        label: "Account Name",
        type: "select",
        placeholder: "Select an account...",
      },
      {
        key: "waitUntilOpen",
        label: "Wait until account is open",
        type: "boolean",
        defaultValue: true,
      },
    ],
    async loadOptions(paramKey) {
      if (paramKey === "account") {
        return Object.keys(
          useAppStore.getState().config.settings.steam.profileShortcuts,
        );
      }
      return [];
    },
  },
  {
    type: "launch_steam_game",
    name: "Launch Steam Game",
    description: "Launch a Steam game by App ID",
    icon: "🎮",
    paramSchema: [
      { key: "appId", label: "Steam App ID", type: "text", placeholder: "1817070" },
      { key: "name", label: "Game Name", type: "text", placeholder: "Spider-Man" },
    ],
  },
  {
    type: "launch_epic_game",
    name: "Launch Epic Game",
    description: "Launch a game via Epic Games Store URI",
    icon: "🔫",
    paramSchema: [
      { key: "uri", label: "Epic URI", type: "text", placeholder: "com.epicgames.launcher://..." },
    ],
  },
  {
    type: "random_game",
    name: "Random Game",
    description:
      "Pick one game from your list at random — launch it, show its name on the monitor, or hold to reroll before launch",
    icon: "🎲",
    paramSchema: [
      {
        key: "mode",
        label: "When pressed",
        type: "select",
        options: ["launch", "popup", "reroll"],
        defaultValue: "launch",
      },
      { key: "games", label: "Games to pick from", type: "gamelist" },
    ],
  },
  {
    type: "change_audio_device",
    name: "Change Audio Device",
    description: "Switch default audio output device",
    icon: "🎧",
    paramSchema: [
      { key: "device", label: "Device", type: "select", dynamic: "audio_devices" },
    ],
    async loadOptions(paramKey) {
      if (paramKey === "device" || paramKey === "audio_devices") {
        const svv = useAppStore.getState().config.settings.audio.soundVolumeViewPath;
        try {
          const devices = await invoke<string[]>("list_audio_devices", {
            soundVolumeViewPath: svv,
          });
          return devices;
        } catch {
          return [];
        }
      }
      return [];
    },
  },
  {
    type: "run_command",
    name: "Run Command",
    description: "Execute a shell command",
    icon: "💻",
    paramSchema: [
      { key: "command", label: "Command", type: "text", placeholder: "cmd.exe" },
      { key: "args", label: "Arguments (comma-separated)", type: "text", placeholder: "/c, echo, hello" },
    ],
  },
  {
    type: "run_ahk_script",
    name: "Run AHK Script",
    description: "Execute an AutoHotkey script",
    icon: "📜",
    paramSchema: [
      { key: "scriptPath", label: "Script Path", type: "path", placeholder: "E:\\...\\script.ahk" },
    ],
  },
  {
    type: "open_folder",
    name: "Open Folder",
    description: "Open a folder in File Explorer",
    icon: "📁",
    paramSchema: [
      { key: "path", label: "Folder Path", type: "path", placeholder: "C:\\Users\\..." },
    ],
  },
  {
    type: "move_window",
    name: "Move / Focus Window",
    description:
      "Bring an app's window to the front, or move it to a monitor — full screen or one half",
    icon: "🪟",
    paramSchema: [
      {
        key: "target",
        label: "App or window title",
        type: "text",
        placeholder: "Discord  ·  Discord.exe  ·  a window title",
      },
      {
        key: "monitor",
        label: "Monitor",
        type: "select",
        dynamic: "monitors",
        defaultValue: "Primary",
      },
      {
        key: "placement",
        label: "Where",
        type: "select",
        options: ["keep", "full", "left", "right", "top", "bottom"],
        defaultValue: "keep",
      },
    ],
    async loadOptions(paramKey) {
      if (paramKey !== "monitor") return [];
      try {
        const monitors = await listMonitors();
        return [
          "Primary",
          ...monitors.map((monitor) => monitor.name),
        ];
      } catch {
        return ["Primary"];
      }
    },
  },
  {
    type: "window_control",
    name: "Window Control",
    description:
      "Minimize, maximize, restore or pin a window on top. Leave the app empty to use the app in front",
    icon: "🪟",
    paramSchema: [
      {
        key: "command",
        label: "Do",
        type: "select",
        options: ["minimize", "maximize", "restore", "pin", "unpin"],
        defaultValue: "minimize",
      },
      {
        key: "target",
        label: "App or window title",
        type: "text",
        placeholder: "App in front  ·  Discord.exe  ·  a window title",
        defaultValue: "active",
      },
    ],
  },
  {
    type: "call_control",
    name: "Call Control",
    description:
      "Answer, decline or hang up the call that is ringing or active in WhatsApp or Discord. Put these keys in your Call profile",
    icon: "📞",
    paramSchema: [
      {
        key: "command",
        label: "Do",
        type: "select",
        options: ["answer", "decline", "hangup"],
        defaultValue: "answer",
      },
    ],
  },
  {
    type: "close_app",
    name: "Close / Kill App",
    description:
      "Close an app by its executable name; Force kill when it hangs",
    icon: "⛔",
    paramSchema: [
      {
        key: "target",
        label: "Executable",
        type: "text",
        placeholder: "Discord.exe  ·  FortniteClient-Win64-Shipping.exe",
      },
      {
        key: "force",
        label: "Force kill",
        type: "boolean",
        defaultValue: false,
      },
    ],
  },
  {
    type: "toggle_gaming_mode",
    name: "Toggle Gaming Mode",
    description: "Toggle ScrollLock-based gaming mode",
    icon: "🎯",
    paramSchema: [],
  },
  {
    type: "keyboard_shortcut",
    name: "Keyboard Shortcut",
    description:
      "Click Record and press a key combination, e.g. Ctrl+A. Turn on Repeat while held to send it again and again while the key is down",
    icon: "⌨️",
    paramSchema: [
      { key: "keys", label: "Keys", type: "keycapture", placeholder: "Ctrl+Shift+M" },
      {
        key: "repeat",
        label: "Repeat while held",
        type: "boolean",
        defaultValue: false,
      },
      {
        key: "repeatMs",
        label: "Repeat every (ms)",
        type: "select",
        options: ["50", "100", "150", "250"],
        defaultValue: "100",
      },
    ],
  },
  {
    type: "type_text",
    name: "Type Text / Paste",
    description:
      "Type a word or sentence into the app in front, or paste it with Ctrl+V — good for chat commands, codes and messages",
    icon: "📝",
    paramSchema: [
      {
        key: "text",
        label: "Text",
        type: "textarea",
        placeholder: "Hello! Good game",
      },
      {
        key: "mode",
        label: "How",
        type: "select",
        options: ["type", "paste"],
        defaultValue: "type",
      },
    ],
  },
  {
    type: "discord_mute",
    name: "Discord: Mute Mic",
    description:
      "Toggles your Discord mic. Set the same keys in Discord → Settings → Keybinds → Toggle Mute",
    icon: "🎙️",
    paramSchema: [
      {
        key: "keys",
        label: "Keys",
        type: "keycapture",
        defaultValue: "Ctrl+Shift+M",
        placeholder: "Ctrl+Shift+M",
      },
    ],
  },
  {
    type: "discord_deafen",
    name: "Discord: Headset (Deafen)",
    description:
      "Toggles Discord deafen. Set the same keys in Discord → Settings → Keybinds → Toggle Deafen",
    icon: "🎧",
    paramSchema: [
      {
        key: "keys",
        label: "Keys",
        type: "keycapture",
        defaultValue: "Ctrl+Shift+D",
        placeholder: "Ctrl+Shift+D",
      },
    ],
  },
  {
    type: "discord_hotkey",
    name: "Discord: Any Keybind",
    description:
      "Sends any keybind you set in Discord (push to talk, camera, streamer mode, …)",
    icon: "💬",
    paramSchema: [
      {
        key: "keys",
        label: "Keys",
        type: "keycapture",
        placeholder: "Ctrl+Shift+V",
      },
    ],
  },
  {
    type: "play_sound",
    name: "Play Sound",
    description: "Play an audio file such as a WAV or MP3",
    icon: "🎵",
    paramSchema: [
      {
        key: "path",
        label: "Sound file",
        type: "audiofile",
        placeholder: "C:\\Sounds\\click.wav",
      },
    ],
  },
  {
    type: "media_play_pause",
    name: "Play / Pause Music",
    description: "Pause or resume whatever music is playing",
    icon: "⏯️",
    paramSchema: [],
  },
  {
    type: "media_next",
    name: "Skip Track",
    description: "Skip to the next song (Spotify, browser, any player)",
    icon: "⏭️",
    paramSchema: [],
  },
  {
    type: "media_previous",
    name: "Previous Track",
    description: "Go back to the previous song",
    icon: "⏮️",
    paramSchema: [],
  },
  {
    type: "media_stop",
    name: "Stop Music",
    description: "Stop the current music playback",
    icon: "⏹️",
    paramSchema: [],
  },
  {
    type: "media_app",
    name: "Control One App's Music",
    description:
      "Play, pause or skip only the app you name instead of every player — e.g. pause Spotify without touching a game's music",
    icon: "🎧",
    paramSchema: [
      {
        key: "target",
        label: "App",
        type: "text",
        placeholder: "sonora  ·  spotify  ·  chrome",
      },
      {
        key: "command",
        label: "Do",
        type: "select",
        options: ["toggle", "play", "pause", "next", "previous"],
        defaultValue: "toggle",
      },
    ],
  },
  {
    type: "volume_up",
    name: "Volume Up",
    description: "Increase system volume",
    icon: "🔊",
    paramSchema: [],
  },
  {
    type: "volume_down",
    name: "Volume Down",
    description: "Decrease system volume",
    icon: "🔉",
    paramSchema: [],
  },
  {
    type: "mute",
    name: "Mute/Unmute",
    description: "Toggle system mute",
    icon: "🔇",
    paramSchema: [],
  },
  {
    type: "mic_mute",
    name: "Mute Microphone (system)",
    description:
      "Mute or unmute the default microphone for every app at once — Discord, the game's voice chat, a browser",
    icon: "🎤",
    paramSchema: [],
  },
  {
    type: "open_page",
    name: "Open Page (Folder)",
    description: "Jump to a deck page, or back to the main page",
    icon: "📁",
    paramSchema: [
      {
        key: "page",
        label: "Page",
        type: "select",
        placeholder: "Main page (back)",
      },
    ],
    async loadOptions() {
      const state = useAppStore.getState();
      const profile = state.config.profiles.find(
        (candidate) => candidate.id === state.config.activeProfileId,
      );
      return ["Main", ...(profile?.pages ?? []).map((page) => page.name)];
    },
  },
  {
    type: "stop_all_audio",
    name: "Stop All Sound",
    description: "Stop every sound this deck is playing and the current music",
    icon: "🔕",
    paramSchema: [],
  },
  {
    type: "lock_workstation",
    name: "Lock PC",
    description: "Lock Windows immediately",
    icon: "🔒",
    paramSchema: [],
  },
  {
    type: "sleep_pc",
    name: "Sleep",
    description: "Put the PC to sleep",
    icon: "🌙",
    paramSchema: [],
  },
  {
    type: "sign_out",
    name: "Sign Out",
    description: "Sign out of the current Windows user",
    icon: "🚪",
    paramSchema: [],
  },
  {
    type: "restart_pc",
    name: "Restart PC",
    description:
      "Restart Windows. Needs a second press within 5 seconds (or a hold) to confirm",
    icon: "🔄",
    paramSchema: [],
  },
  {
    type: "shutdown_pc",
    name: "Shut Down PC",
    description:
      "Shut Windows down. Needs a second press within 5 seconds (or a hold) to confirm",
    icon: "⏻",
    paramSchema: [],
  },
  {
    type: "show_desktop",
    name: "Show Desktop",
    description: "Minimise everything (Win+D)",
    icon: "🖥️",
    paramSchema: [],
  },
  {
    type: "task_manager",
    name: "Task Manager",
    description: "Open Windows Task Manager",
    icon: "📊",
    paramSchema: [],
  },
  {
    type: "screenshot",
    name: "Screenshot",
    description: "Save a screenshot of every monitor to Pictures",
    icon: "📸",
    paramSchema: [],
  },
  {
    type: "obs_clip",
    name: "OBS: Save Clip",
    description:
      "Start OBS Studio if it is closed, keep the last seconds of gameplay in the replay buffer and save it as a clip",
    icon: "🎬",
    paramSchema: [
      {
        key: "seconds",
        label: "Clip length",
        type: "select",
        options: ["15", "30", "60", "90", "120"],
        defaultValue: "60",
      },
    ],
  },
  {
    type: "obs_buffer_stop",
    name: "OBS: Stop Clip Buffer",
    description:
      "Stop the replay buffer so nothing more is kept in memory — the next OBS: Save Clip press starts it again",
    icon: "⏸️",
    paramSchema: [],
  },
  {
    type: "obs_record_start",
    name: "OBS: Start Recording",
    description:
      "Start OBS Studio if it is closed and begin recording until OBS: Stop Recording is pressed",
    icon: "⏺️",
    paramSchema: [],
  },
  {
    type: "obs_record_stop",
    name: "OBS: Stop Recording",
    description: "Stop the OBS recording and save the file",
    icon: "⏹️",
    paramSchema: [],
  },
  {
    type: "empty_recycle_bin",
    name: "Empty Recycle Bin",
    description: "Delete everything in the Recycle Bin",
    icon: "🗑️",
    paramSchema: [],
  },
  {
    type: "switch_profile",
    name: "Switch Profile",
    description: "Jump to any profile when this button's key is pressed",
    icon: "🔄",
    paramSchema: [
      { key: "profile", label: "Switch to profile", type: "select", placeholder: "Choose a profile" },
    ],
    async loadOptions() {
      const profiles = useAppStore.getState().config.profiles;
      return profiles.map((p) => p.name);
    },
  },
];

export function getActionDef(type: string): ActionDefinition | undefined {
  return ACTION_REGISTRY.find((a) => a.type === type);
}

export function createAction(type: string): import("../types").ButtonAction {
  const def = getActionDef(type);
  const params: Record<string, string | number | boolean> = {};
  if (def) {
    for (const field of def.paramSchema) {
      if (field.defaultValue !== undefined) {
        params[field.key] = field.defaultValue;
      } else {
        params[field.key] = "";
      }
    }
  }
  return {
    id: crypto.randomUUID().slice(0, 8),
    type,
    name: def?.name ?? type,
    params,
  };
}
