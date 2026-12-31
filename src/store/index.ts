import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import type {
  AppConfig,
  Profile,
  ProfileApp,
  ProfilePage,
  MacroButton,
  KeyboardLayout,
} from "../types";
import {
  allKeysForLayout,
  keyLabel,
  legacySlotForPhysicalKey,
  normalizeLayout,
} from "../lib/keyboardLayouts";

function generateId(): string {
  return crypto.randomUUID().slice(0, 8);
}

/** Returns a copy of the config with one profile replaced. */
function withProfile(
  config: AppConfig,
  profileId: string,
  update: (profile: Profile) => Profile,
): AppConfig {
  return {
    ...config,
    profiles: config.profiles.map((profile) =>
      profile.id === profileId ? update(profile) : profile,
    ),
  };
}

function withButtons(
  config: AppConfig,
  profileId: string,
  update: (buttons: MacroButton[]) => MacroButton[],
): AppConfig {
  return withProfile(config, profileId, (profile) => ({
    ...profile,
    buttons: update(profile.buttons),
    pages: (profile.pages ?? []).map((page) => ({
      ...page,
      buttons: update(page.buttons),
    })),
    updatedAt: Date.now(),
  }));
}

function physicalIdForLegacyKey(key: number): string | undefined {
  if (key >= 1 && key <= 9) return `Numpad${key}`;
  if (key === 10) return "NumpadDivide";
  if (key === 11) return "NumpadMultiply";
  return undefined;
}

function createDefaultButton(key: number, physicalKeyId?: string): MacroButton {
  return {
    id: generateId(),
    key,
    physicalKeyId: physicalKeyId ?? physicalIdForLegacyKey(key),
    name: physicalKeyId ? keyLabel(physicalKeyId) : `Key ${key}`,
    icon: "",
    description: "",
    enabled: true,
    actions: [],
  };
}


function createProfileSwitchButton(
  key: 10 | 11,
  target: "Gaming" | "Normal",
): MacroButton {
  const label = key === 10 ? "/" : "*";
  return {
    id: generateId(),
    key,
    physicalKeyId: physicalIdForLegacyKey(key),
    name: target === "Gaming" ? "Switch to Gaming" : "Switch to Normal",
    icon: target === "Gaming" ? "🎮" : "🖥",
    description: `Numpad ${label} — switch to ${target} profile`,
    enabled: true,
    actions: [
      {
        id: generateId(),
        type: "switch_profile",
        name: "Switch Profile",
        params: { profile: target },
      },
    ],
  };
}

function createDefaultProfile(name: string, layout: KeyboardLayout = "numpad"): Profile {
  const buttons: MacroButton[] = [];
  for (let i = 1; i <= 9; i++) {
    buttons.push(createDefaultButton(i));
  }
  buttons.push(createProfileSwitchButton(10, "Gaming"));
  buttons.push(createProfileSwitchButton(11, "Normal"));
  return {
    id: generateId(),
    name,
    layout,
    buttons,
    createdAt: Date.now(),
    updatedAt: Date.now(),
  };
}

/**
 * First-run configuration. It must be usable on any PC: no personal account
 * names, no absolute paths that only exist on the developer's machine, and no
 * actions that silently fail. A fresh install gets one Normal profile with the
 * eleven numpad keys unassigned, ready for the user to fill in.
 */
function createDefaultConfig(): AppConfig {
  const buttons: MacroButton[] = [];
  for (let key = 1; key <= 11; key++) {
    buttons.push(createDefaultButton(key));
  }

  const normalProfile: Profile = {
    id: generateId(),
    name: "Normal",
    layout: "numpad",
    buttons,
    createdAt: Date.now(),
    updatedAt: Date.now(),
  };

  return {
    version: 1,
    activeProfileId: normalProfile.id,
    profiles: [normalProfile],
    settings: {
      general: {
        startWithWindows: false,
        minimizeToTray: true,
        startMinimized: false,
        notifications: true,
        autoSwitchProfiles: true,
        windowsNotifications: false,
        stripWindow: false,
        stripMonitor: 0,
        stripWidth: 352,
        actionPopup: true,
        callMode: true,
        callGoBack: true,
        callMonitor: "second",
        callWhatsapp: true,
      callDiscord: true,
        callDiscordAnswer: "",
        callDiscordDecline: "",
        callDiscordHangup: "",
      },
      keyboard: {
        ahkExecutablePath: "",
        ahkScriptPath: "",
      },
      steam: {
        steamExecutable: "C:\\Program Files (x86)\\Steam\\steam.exe",
        profileShortcutsFolder: "",
        profileShortcuts: {},
      },
      audio: {
        soundVolumeViewPath: "",
        devices: {},
      },
      appearance: {
        accentColor: "#7c3aed",
        buttonSize: 100,
        gridSize: 3,
      },
      images: {
        steamgriddbApiKey: "",
      },
    },
  };
}

export const IMAGE_DEFAULTS = {
  steamgriddbApiKey: "",
} as const;

interface AppStore {
  config: AppConfig;
  isLoading: boolean;
  isGamingMode: boolean;
  keyboardConnected: boolean;

  setActiveProfile: (profileId: string) => void;
  updateButton: (profileId: string, button: MacroButton) => void;
  removeButton: (profileId: string, buttonId: string) => void;
  ensureButtonForPhysicalKey: (
    profileId: string,
    physicalKeyId: string,
    pageId?: string | null,
  ) => string | null;
  addPage: (profileId: string, name: string) => string;
  renamePage: (profileId: string, pageId: string, name: string) => void;
  deletePage: (profileId: string, pageId: string) => void;
  /** Copies only the chosen keys of another profile's page into this page. */
  copyPageButtons: (
    targetProfileId: string,
    targetPageId: string | null,
    sourceProfileId: string,
    sourcePageId: string | null,
    buttonIds: string[],
  ) => number;
  setButtonPhysicalKey: (buttonId: string, physicalKeyId: string) => boolean;
  setProfileLayout: (profileId: string, layout: KeyboardLayout) => void;
  createProfile: (name: string) => void;
  deleteProfile: (profileId: string) => void;
  renameProfile: (profileId: string, name: string) => void;
  duplicateProfile: (profileId: string, newName: string) => void;
  setProfileLinkedApp: (profileId: string, app: string) => void;
  addProfileApp: (profileId: string, path: string) => void;
  updateProfileApp: (
    profileId: string,
    appId: string,
    patch: Partial<ProfileApp>,
  ) => void;
  removeProfileApp: (profileId: string, appId: string) => void;
  setImageSearchApiKey: (key: string) => void;
  setSteamProfilesFolder: (folder: string) => void;
  updateKeyboardSettings: (
    patch: Partial<AppConfig["settings"]["keyboard"]>,
  ) => void;
  addSteamAccount: (account: string, shortcutPath: string) => void;
  renameSteamAccount: (oldName: string, newName: string) => void;
  removeSteamAccount: (account: string) => void;
  setGamingMode: (on: boolean) => void;
  setAutoSwitchProfiles: (enabled: boolean) => void;
  setAutoSwitchBackProfile: (profileId: string) => void;
  setWindowsNotifications: (enabled: boolean) => void;
  setStripWindow: (enabled: boolean) => void;
  setStripMonitor: (monitor: number) => void;
  setStripWidth: (width: number) => void;
  setActionPopup: (enabled: boolean) => void;
  setCallSettings: (
    patch: Partial<{
      callMode: boolean;
      callProfileId: string;
      callGoBack: boolean;
      callMonitor: string;
      callWhatsapp: boolean;
      callDiscord: boolean;
      callDiscordAnswer: string;
      callDiscordDecline: string;
      callDiscordHangup: string;
    }>,
  ) => void;
  setKeyboardConnected: (connected: boolean) => void;
  loadConfig: (config: AppConfig) => void;
  saveConfig: () => Promise<void>;
}

const CP1252_HIGH: Record<number, number> = {
  0x20ac: 0x80, 0x201a: 0x82, 0x0192: 0x83, 0x201e: 0x84, 0x2026: 0x85,
  0x2020: 0x86, 0x2021: 0x87, 0x02c6: 0x88, 0x2030: 0x89, 0x0160: 0x8a,
  0x2039: 0x8b, 0x0152: 0x8c, 0x017d: 0x8e, 0x2018: 0x91, 0x2019: 0x92,
  0x201c: 0x93, 0x201d: 0x94, 0x2022: 0x95, 0x2013: 0x96, 0x2014: 0x97,
  0x02dc: 0x98, 0x2122: 0x99, 0x0161: 0x9a, 0x203a: 0x9b, 0x0153: 0x9c,
  0x017e: 0x9e, 0x0178: 0x9f,
};

function cp1252Bytes(input: string): Uint8Array {
  const bytes = new Uint8Array(input.length);
  for (let i = 0; i < input.length; i++) {
    const code = input.charCodeAt(i);
    bytes[i] =
      code < 0x80 ? code : CP1252_HIGH[code] ?? (code <= 0xff ? code : 0x3f);
  }
  return bytes;
}

const strictUtf8 = new TextDecoder("utf-8", { fatal: true });

/**
 * Un-scrambles double-encoded UTF-8 mojibake (e.g. an emoji that was saved
 * through a non-UTF-8 editor and shows up as "Ã°Å¸Å½Â®" instead of "🎮").
 * Leaves strings that are already valid text untouched.
 */
function repairMojibake(input: string): string {
  if (!input) return input;
  let s = input;
  const isMojibake = (str: string) => /[\u00c0-\u00ff]/.test(str);
  for (let i = 0; i < 4; i++) {
    if (!isMojibake(s)) break;
    let next: string;
    try {
      next = strictUtf8.decode(cp1252Bytes(s));
    } catch {
      break;
    }
    if (next === s || next.includes("\uFFFD")) break;
    s = next;
  }
  return s;
}

const PHYSICAL_KEY_IDS = new Set(allKeysForLayout("full").map((key) => key.id));

function inferPhysicalKeyId(button: MacroButton): string | undefined {
  const explicit = button.physicalKeyId?.trim();
  if (explicit && PHYSICAL_KEY_IDS.has(explicit)) return explicit;
  const trigger = button.trigger?.trim();
  if (trigger && PHYSICAL_KEY_IDS.has(trigger)) return trigger;
  return physicalIdForLegacyKey(button.key);
}

function normalizeButton(button: MacroButton): MacroButton {
  const physicalKeyId = inferPhysicalKeyId(button);
  return {
    ...button,
    physicalKeyId,
    icon: repairMojibake(button.icon),
    description: repairMojibake(button.description),
  };
}

export function normalizeProfile(profile: Profile): Profile {
  const cleaned: Profile & { oldKeyboardButtons?: never } = {
    ...profile,
    layout: normalizeLayout(profile.layout),
    buttons: Array.isArray(profile.buttons)
      ? profile.buttons.map(normalizeButton)
      : Array.from({ length: 11 }, (_, i) => createDefaultButton(i + 1)),
    pages: Array.isArray(profile.pages)
      ? profile.pages.map((page) => ({
          ...page,
          buttons: Array.isArray(page.buttons)
            ? page.buttons.map(normalizeButton)
            : [],
        }))
      : [],
  };
  delete cleaned.oldKeyboardButtons;
  return cleaned;
}

export const useAppStore = create<AppStore>((set, get) => ({
  config: createDefaultConfig(),
  isLoading: true,
  isGamingMode: false,
  keyboardConnected: false,

  setActiveProfile: (profileId) =>
    set((state) => ({
      config: { ...state.config, activeProfileId: profileId },
    })),

  updateButton: (profileId, button) =>
    set((state) => ({
      config: withButtons(state.config, profileId, (buttons) =>
        buttons.map((b) => (b.id === button.id ? button : b)),
      ),
    })),

  removeButton: (profileId, buttonId) =>
    set((state) => ({
      config: withButtons(state.config, profileId, (buttons) =>
        buttons.filter((b) => b.id !== buttonId),
      ),
    })),

  addPage: (profileId, name) => {
    const page: ProfilePage = {
      id: generateId(),
      name: name.trim() || "Page",
      buttons: [],
    };
    set((state) => ({
      config: withProfile(state.config, profileId, (profile) => ({
        ...profile,
        pages: [...(profile.pages ?? []), page],
        updatedAt: Date.now(),
      })),
    }));
    return page.id;
  },

  renamePage: (profileId, pageId, name) =>
    set((state) => ({
      config: withProfile(state.config, profileId, (profile) => ({
        ...profile,
        pages: (profile.pages ?? []).map((page) =>
          page.id === pageId
            ? { ...page, name: name.trim() || page.name }
            : page,
        ),
      })),
    })),

  deletePage: (profileId, pageId) =>
    set((state) => ({
      config: withProfile(state.config, profileId, (profile) => ({
        ...profile,
        pages: (profile.pages ?? []).filter((page) => page.id !== pageId),
      })),
    })),

  copyPageButtons: (
    targetProfileId,
    targetPageId,
    sourceProfileId,
    sourcePageId,
    buttonIds,
  ) => {
    if (targetProfileId === sourceProfileId || buttonIds.length === 0) return 0;
    const source = get().config.profiles.find(
      (profile) => profile.id === sourceProfileId,
    );
    if (!source) return 0;
    const sourceButtons = sourcePageId
      ? (source.pages ?? []).find((page) => page.id === sourcePageId)?.buttons
      : source.buttons;
    if (!sourceButtons) return 0;

    const picked = sourceButtons.filter((button) =>
      buttonIds.includes(button.id),
    );
    if (picked.length === 0) return 0;

    // New ids everywhere: a copied key must not collide with the original.
    const copies: MacroButton[] = picked.map((button) => ({
      ...structuredClone(button),
      id: generateId(),
      actions: button.actions.map((action) => ({
        ...structuredClone(action),
        id: generateId(),
      })),
      longPressActions: button.longPressActions?.map((action) => ({
        ...structuredClone(action),
        id: generateId(),
      })),
      alternateActions: button.alternateActions?.map((action) => ({
        ...structuredClone(action),
        id: generateId(),
      })),
    }));

    set((state) => ({
      config: withProfile(state.config, targetProfileId, (profile) => {
        const scope = targetPageId
          ? (profile.pages ?? []).find((page) => page.id === targetPageId)
              ?.buttons ?? []
          : profile.buttons;
        // Only the picked keys change: each copy takes its own slot and the
        // rest of the page stays as it was.
        const merged = [...scope];
        for (const copy of copies) {
          const index = merged.findIndex((button) =>
            copy.physicalKeyId
              ? button.physicalKeyId === copy.physicalKeyId
              : button.key === copy.key && !button.physicalKeyId,
          );
          if (index >= 0) merged[index] = copy;
          else merged.push(copy);
        }
        return targetPageId
          ? {
              ...profile,
              pages: (profile.pages ?? []).map((page) =>
                page.id === targetPageId ? { ...page, buttons: merged } : page,
              ),
              updatedAt: Date.now(),
            }
          : { ...profile, buttons: merged, updatedAt: Date.now() };
      }),
    }));
    return copies.length;
  },

  ensureButtonForPhysicalKey: (profileId, physicalKeyId, pageId) => {
    const profile = get().config.profiles.find((p) => p.id === profileId);
    if (!profile || !PHYSICAL_KEY_IDS.has(physicalKeyId)) return null;

    const page = pageId
      ? (profile.pages ?? []).find((candidate) => candidate.id === pageId)
      : undefined;
    const scope = page ? page.buttons : profile.buttons;
    const existing = scope.find(
      (button) => button.physicalKeyId === physicalKeyId,
    );
    if (existing) return existing.id;

    const slot = legacySlotForPhysicalKey(physicalKeyId);
    const newId = generateId();
    const button: MacroButton = {
      id: newId,
      key: slot ?? 0,
      physicalKeyId,
      name: keyLabel(physicalKeyId),
      icon: "",
      description: "",
      enabled: true,
      actions: [],
    };
    set((state) => ({
      config: page
        ? withProfile(state.config, profileId, (target) => ({
            ...target,
            pages: (target.pages ?? []).map((candidate) =>
              candidate.id === page.id
                ? { ...candidate, buttons: [...candidate.buttons, button] }
                : candidate,
            ),
            updatedAt: Date.now(),
          }))
        : withProfile(state.config, profileId, (target) => ({
            ...target,
            buttons: [...target.buttons, button],
            updatedAt: Date.now(),
          })),
    }));
    return newId;
  },

  setButtonPhysicalKey: (buttonId, physicalKeyId) => {
    const id = physicalKeyId.trim();
    if (!id) return false;
    const state = get();
    const profile = state.config.profiles.find((p) =>
      p.buttons.some((button) => button.id === buttonId),
    );
    if (!profile) return false;
    if (
      profile.buttons.some(
        (button) => button.id !== buttonId && button.physicalKeyId === id,
      )
    ) {
      return false;
    }
    set((current) => ({
      config: {
        ...current.config,
        profiles: current.config.profiles.map((p) =>
          p.id === profile.id
            ? {
                ...p,
                buttons: p.buttons.map((button) =>
                  button.id === buttonId
                    ? { ...button, physicalKeyId: id, trigger: undefined }
                    : button,
                ),
                updatedAt: Date.now(),
              }
            : p,
        ),
      },
    }));
    return true;
  },

  setProfileLayout: (profileId, layout) =>
    set((state) => ({
      config: {
        ...state.config,
        profiles: state.config.profiles.map((p) =>
          p.id === profileId
            ? { ...p, layout: normalizeLayout(layout), updatedAt: Date.now() }
            : p,
        ),
      },
    })),

  setProfileLinkedApp: (profileId, app) =>
    set((state) => ({
      config: {
        ...state.config,
        profiles: state.config.profiles.map((p) =>
          p.id === profileId
            ? { ...p, linkedApp: app.trim() || undefined }
            : p,
        ),
      },
    })),

  addProfileApp: (profileId, path) =>
    set((state) => ({
      config: withProfile(state.config, profileId, (profile) => ({
        ...profile,
        apps: [
          ...(profile.apps ?? []),
          {
            id: generateId(),
            path: path.trim(),
            args: "",
            placement: "keep",
          },
        ],
      })),
    })),

  updateProfileApp: (profileId, appId, patch) =>
    set((state) => ({
      config: withProfile(state.config, profileId, (profile) => ({
        ...profile,
        apps: (profile.apps ?? []).map((app) =>
          app.id === appId ? { ...app, ...patch } : app,
        ),
      })),
    })),

  removeProfileApp: (profileId, appId) =>
    set((state) => ({
      config: withProfile(state.config, profileId, (profile) => ({
        ...profile,
        apps: (profile.apps ?? []).filter((app) => app.id !== appId),
      })),
    })),

  createProfile: (name) => {
    const profile = createDefaultProfile(name);
    set((state) => ({
      config: {
        ...state.config,
        profiles: [...state.config.profiles, profile],
      },
    }));
  },

  deleteProfile: (profileId) =>
    set((state) => {
      const remaining = state.config.profiles.filter(
        (p) => p.id !== profileId,
      );
      const newActive =
        state.config.activeProfileId === profileId
          ? remaining[0]?.id ?? ""
          : state.config.activeProfileId;
      return {
        config: {
          ...state.config,
          activeProfileId: newActive,
          profiles: remaining,
        },
      };
    }),

  renameProfile: (profileId, name) =>
    set((state) => ({
      config: {
        ...state.config,
        profiles: state.config.profiles.map((p) =>
          p.id === profileId ? { ...p, name, updatedAt: Date.now() } : p,
        ),
      },
    })),

  duplicateProfile: (profileId, newName) =>
    set((state) => {
      const original = state.config.profiles.find(
        (p) => p.id === profileId,
      );
      if (!original) return state;
      const duplicate: Profile = {
        ...structuredClone(original),
        id: generateId(),
        name: newName,
        createdAt: Date.now(),
        updatedAt: Date.now(),
      };
      return {
        config: {
          ...state.config,
          profiles: [...state.config.profiles, duplicate],
        },
      };
    }),

  setImageSearchApiKey: (key) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          images: {
            ...IMAGE_DEFAULTS,
            ...state.config.settings.images,
            steamgriddbApiKey: key,
          },
        },
      },
    })),

  setSteamProfilesFolder: (folder) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          steam: { ...state.config.settings.steam, profileShortcutsFolder: folder },
        },
      },
    })),

  updateKeyboardSettings: (patch) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          keyboard: { ...state.config.settings.keyboard, ...patch },
        },
      },
    })),

  addSteamAccount: (account, shortcutPath) =>
    set((state) => {
      const trimmed = account.trim();
      const path = shortcutPath.trim();
      if (!trimmed || !path) return state;
      const steam = state.config.settings.steam;
      if (steam.profileShortcuts[trimmed] === path) return state;
      return {
        config: {
          ...state.config,
          settings: {
            ...state.config.settings,
            steam: {
              ...steam,
              profileShortcuts: { ...steam.profileShortcuts, [trimmed]: path },
            },
          },
        },
      };
    }),

  renameSteamAccount: (oldName, newName) =>
    set((state) => {
      const trimmed = newName.trim();
      const steam = state.config.settings.steam;
      const shortcuts = steam.profileShortcuts;
      if (!trimmed || !(oldName in shortcuts) || trimmed === oldName)
        return state;
      if (trimmed in shortcuts) return state;
      const next = { ...shortcuts };
      next[trimmed] = next[oldName];
      delete next[oldName];
      return {
        config: {
          ...state.config,
          settings: {
            ...state.config.settings,
            steam: { ...steam, profileShortcuts: next },
          },
        },
      };
    }),

  removeSteamAccount: (account) =>
    set((state) => {
      const steam = state.config.settings.steam;
      if (!(account in steam.profileShortcuts)) return state;
      const next = { ...steam.profileShortcuts };
      delete next[account];
      return {
        config: {
          ...state.config,
          settings: {
            ...state.config.settings,
            steam: { ...steam, profileShortcuts: next },
          },
        },
      };
    }),

  setGamingMode: (on) => set({ isGamingMode: on }),

  setStripWindow: (enabled) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          general: {
            ...state.config.settings.general,
            stripWindow: enabled,
          },
        },
      },
    })),

  setStripMonitor: (monitor) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          general: {
            ...state.config.settings.general,
            stripMonitor: monitor,
          },
        },
      },
    })),

  setStripWidth: (width) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          general: {
            ...state.config.settings.general,
            stripWidth: Math.max(140, Math.min(520, Math.round(width))),
          },
        },
      },
    })),

  setWindowsNotifications: (enabled) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          general: {
            ...state.config.settings.general,
            windowsNotifications: enabled,
          },
        },
      },
    })),

  setAutoSwitchProfiles: (enabled) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          general: {
            ...state.config.settings.general,
            autoSwitchProfiles: enabled,
          },
        },
      },
    })),
  setAutoSwitchBackProfile: (profileId) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          general: {
            ...state.config.settings.general,
            autoSwitchBackProfileId: profileId || undefined,
          },
        },
      },
    })),
  setActionPopup: (enabled) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          general: {
            ...state.config.settings.general,
            actionPopup: enabled,
          },
        },
      },
    })),
  setCallSettings: (patch) =>
    set((state) => ({
      config: {
        ...state.config,
        settings: {
          ...state.config.settings,
          general: {
            ...state.config.settings.general,
            ...patch,
          },
        },
      },
    })),
  setKeyboardConnected: (connected) => set({ keyboardConnected: connected }),
  loadConfig: (config) =>
    set({
      config: {
        ...config,
        profiles: config.profiles.map(normalizeProfile),
        settings: {
          ...config.settings,
          steam: {
            ...config.settings.steam,
            profileShortcutsFolder:
              config.settings.steam?.profileShortcutsFolder ?? "",
          },
          images: { ...IMAGE_DEFAULTS, ...config.settings?.images },
        },
      },
      isLoading: false,
    }),
  saveConfig: () => {
    const { config } = get();
    const json = JSON.stringify(config);
    return invoke<void>("save_config", { config: json }).catch(() => {
      localStorage.setItem("macrodeck-config", json);
    });
  },
}));
