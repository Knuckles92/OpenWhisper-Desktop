import { describe, expect, it, vi } from "vitest";
import {
  actionLibrary, DEFAULT_SETTINGS, getSettings, listCleanupProfiles, listTransforms,
  saveCleanupProfile, setBindingHotkey, subscribeEvent, updateSettings,
} from "../lib/ipc";
import { dirtyProfile, openProfile, profileToSave, refreshProfile } from "../pages/settings/profileEditor";
import { profileResetConflict, resetStandardHotkeys, standardHotkeys } from "../pages/settings/hotkeyReset";

describe("Hotkeys for saved profiles, transforms and actions", () => {
  it("keeps the shortcut after leaving and returning to a valid saved profile", async () => {
    const library = await listCleanupProfiles();
    const original = library.profiles[0];
    try {
      const editor = openProfile(original, library.selectedId);
      editor.draft = { ...original, instructions: "A short ticket." };
      expect(dirtyProfile(editor)).toBe(true);
      const saved = await saveCleanupProfile(profileToSave(editor));
      const hidden = openProfile(saved.profiles[0], saved.selectedId);
      expect(dirtyProfile(hidden)).toBe(false);
      await setBindingHotkey("profile", original.id, "ctrl+alt+t");
      const reopened = refreshProfile(hidden, await listCleanupProfiles())!;
      expect(dirtyProfile(reopened)).toBe(false);
      expect(reopened.draft).toMatchObject({ hotkey: "ctrl+alt+t", instructions: "A short ticket." });
      reopened.draft = { ...reopened.draft, name: "Custom ticket" };
      const again = await saveCleanupProfile(profileToSave(reopened));
      expect(again.profiles[0]).toMatchObject({ name: "Custom ticket", hotkey: "ctrl+alt+t" });
    } finally {
      await saveCleanupProfile(original);
    }
  });

  it("refreshes the shortcut in an open profile draft without replacing its edits", async () => {
    const profile = (await listCleanupProfiles()).profiles[0];
    const draft = { ...openProfile(profile, ""), draft: { ...profile, instructions: "A short ticket." } };
    const onUpdate = vi.fn();
    const off = await subscribeEvent("openwhisper://settings-updated", onUpdate);
    try {
      await setBindingHotkey("profile", profile.id, "ctrl+alt+t");
      expect(onUpdate).toHaveBeenCalledOnce();
      const result = refreshProfile(draft, await listCleanupProfiles());
      expect(result?.draft).toMatchObject({ hotkey: "ctrl+alt+t", instructions: "A short ticket." });
      const transform = (await listTransforms())[0];
      await expect(setBindingHotkey("transform", transform.id, "ctrl+alt+t")).rejects.toThrow(profile.name);
      expect((await listTransforms())[0]).toEqual(transform);
    } finally {
      off();
      await setBindingHotkey("profile", profile.id, profile.hotkey);
    }
  });

  it("edits and clears a shortcut without rewriting saved webhook parameters", async () => {
    const before = (await actionLibrary()).actions.find(a => a.kind === "webhook")!;
    await setBindingHotkey("action", before.id, "ctrl+alt+j");
    const read = async () => (await actionLibrary()).actions.find(a => a.id === before.id);
    expect(await read()).toEqual({ ...before, hotkey: "ctrl+alt+j" });
    await setBindingHotkey("action", before.id, "");
    expect(await read()).toEqual(before);
    await expect(setBindingHotkey("action", "missing", "")).rejects.toThrow("no longer exists");
    await expect(setBindingHotkey("transform", "missing", "")).rejects.toThrow("no longer exists");
    await expect(setBindingHotkey("profile", "missing", "")).rejects.toThrow("no longer exists");
  });
});

describe("Reset hotkeys", () => {
  it("resets only the 13 standard bindings and keeps platform-specific defaults", () => {
    const desktop = standardHotkeys({ ...DEFAULT_SETTINGS, recordToggleHotkey: "Num *",
      cancelHotkey: "Num -", toggleHotkey: "Ctrl+Alt+Num *" });
    expect(desktop).toEqual({
      recordToggleHotkey: "kp *", cancelHotkey: "kp -", toggleHotkey: "ctrl+alt+kp *",
      minimizeTrayHotkey: "ctrl+alt+m", pasteWalkthroughHotkey: "ctrl+shift+f12",
      meetingToggleHotkey: "", commandModeHotkey: "", routeByVoiceHotkey: "", scratchpadHotkey: "",
      switchLanguageHotkey: "", pasteOriginalHotkey: "", walkthroughHotkey: "", screenshotHotkey: "",
    });
    expect(standardHotkeys({ ...DEFAULT_SETTINGS, recordToggleHotkey: "Ctrl+Alt+R",
      cancelHotkey: "Ctrl+Alt+Escape", toggleHotkey: "Ctrl+Alt+Shift+R" })).toEqual({
      ...desktop, recordToggleHotkey: "ctrl+alt+r", cancelHotkey: "ctrl+alt+escape", toggleHotkey: "ctrl+alt+shift+r",
    });
  });

  it("refuses a conflicting saved profile before making any changes", async () => {
    const before = await getSettings();
    const profile = (await listCleanupProfiles()).profiles[0];
    const modified = { ...profile, hotkey: "Alt+Control+M" };
    expect(profileResetConflict(standardHotkeys(), [modified], [])).toContain("Minimize to tray");
    try {
      await updateSettings({ minimizeTrayHotkey: "F8" });
      await saveCleanupProfile(modified);
      await expect(resetStandardHotkeys()).rejects.toThrow(profile.name);
      expect((await getSettings()).minimizeTrayHotkey).toBe("F8");
    } finally {
      await saveCleanupProfile(profile);
      await updateSettings({ minimizeTrayHotkey: before.minimizeTrayHotkey });
    }
  });

  it("preserves disabled global hotkeys, hold mode, latch and user shortcuts", async () => {
    const before = await getSettings();
    const profile = (await listCleanupProfiles()).profiles[0];
    const transform = (await listTransforms())[0];
    const action = (await actionLibrary()).actions[0];
    const preferences = { globalHotkeysEnabled: false, recordMode: "hold" as const, handsFreeLatch: false };
    try {
      await updateSettings({ ...preferences, scratchpadHotkey: "F8", cancelHotkey: "F7" });
      await setBindingHotkey("profile", profile.id, "ctrl+alt+t");
      await setBindingHotkey("transform", transform.id, "ctrl+alt+j");
      await setBindingHotkey("action", action.id, "ctrl+alt+d");
      const result = await resetStandardHotkeys();
      expect(result).toMatchObject({ ...preferences, ...standardHotkeys() });
      expect((await listCleanupProfiles()).profiles[0].hotkey).toBe("ctrl+alt+t");
      expect((await listTransforms())[0].hotkey).toBe("ctrl+alt+j");
      expect((await actionLibrary()).actions[0].hotkey).toBe("ctrl+alt+d");
    } finally {
      await setBindingHotkey("profile", profile.id, profile.hotkey);
      await setBindingHotkey("transform", transform.id, transform.hotkey);
      await setBindingHotkey("action", action.id, action.hotkey);
      await updateSettings(before);
    }
  });
});
