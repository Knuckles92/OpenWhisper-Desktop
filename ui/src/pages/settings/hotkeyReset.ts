import {
  actionLibrary, DEFAULT_SETTINGS, listCleanupProfiles, listTransforms, updateSettings,
  type AppSettings,
} from "../../lib/ipc";

// The Hotkeys reset covers the standard bindings only, independent of recording
// mode, the hands-free latch and whether global shortcuts are enabled.
const labels = {
  recordToggleHotkey: "Recording",
  cancelHotkey: "Cancel",
  meetingToggleHotkey: "Meeting Mode",
  toggleHotkey: "Enable/disable",
  minimizeTrayHotkey: "Minimize to tray",
  commandModeHotkey: "Command Mode",
  scratchpadHotkey: "Scratchpad",
  switchLanguageHotkey: "Switch language",
  pasteOriginalHotkey: "Paste original",
  routeByVoiceHotkey: "Route by voice",
  walkthroughHotkey: "Walkthrough",
  screenshotHotkey: "Screenshot",
  pasteWalkthroughHotkey: "Paste latest walkthrough",
} satisfies Partial<Record<keyof AppSettings, string>>;

type Shortcut = keyof typeof labels;
const keys = Object.keys(labels) as Shortcut[];

export function standardHotkeys(settings: Pick<AppSettings, Shortcut> = DEFAULT_SETTINGS) {
  const patch = {} as Pick<AppSettings, Shortcut>;
  for (const key of keys) {
    // Store the native keypad name, even when the preview uses “Num *”.
    patch[key] = settings[key].toLowerCase().replace(/(^|\+)num /g, "$1kp ");
  }
  return patch;
}

function signature(hotkey: string) {
  return hotkey.trim().toLowerCase().replace(/kp_/g, "kp ")
    .replace(/\bnum /g, "kp ").replace(/\bcontrol\b/g, "ctrl").replace(/\boption\b/g, "alt")
    .replace(/\b(meta|super|windows|win)\b/g, "cmd").replace(/\besc\b/g, "escape")
    .split("+").map(part => part.trim()).sort().join("+");
}

type NamedBinding = { id: string; name: string; hotkey: string };

/** Settings checks each profile against the proposed shortcuts and the other
 * saved bindings. Its previous standard shortcuts will be replaced in full. */
export function profileResetConflict(
  defaults: Pick<AppSettings, Shortcut>,
  profiles: NamedBinding[],
  others: NamedBinding[],
) {
  for (const profile of profiles) {
    if (!profile.hotkey) continue;
    const candidate = signature(profile.hotkey);
    const standard = keys.find(k => defaults[k] && signature(defaults[k]) === candidate);
    const taken = standard ? labels[standard] :
      profiles.find(p => p.id !== profile.id && signature(p.hotkey) === candidate)?.name ??
      others.find(p => signature(p.hotkey) === candidate)?.name;
    if (taken) return profile.name + "’s shortcut is already used by " + taken + ". Choose another.";
  }
  return "";
}

export async function resetStandardHotkeys() {
  const defaults = standardHotkeys();
  const [{profiles}, transforms, {actions}] = await Promise.all([
    listCleanupProfiles(), listTransforms(), actionLibrary(),
  ]);
  const conflict = profileResetConflict(defaults, profiles, [...transforms, ...actions]);
  if (conflict) throw new Error(conflict);
  return updateSettings(defaults);
}
