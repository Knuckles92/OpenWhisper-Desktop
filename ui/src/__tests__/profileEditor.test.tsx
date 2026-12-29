import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { deleteCleanupProfile, listCleanupProfiles, saveCleanupProfile, type CleanupProfile } from "../lib/ipc";
import { ProfileLibrary, ProfileTargets } from "../pages/settings/ProfileFields";
import {
  appTargets, dirtyProfile, duplicateProfile, openProfile, profileToSave, refreshProfile,
  PROFILE_APPS, suggestedProfiles,
} from "../pages/settings/profileEditor";

const email: CleanupProfile = {
  id: "email", name: "Email", instructions: "Write an email.", hotkey: "ctrl+alt+e",
  use_learned_rules: true, targets: ["Gmail"], color: "green", icon: "star",
};
const selected = openProfile(email, email.id);
const updated = { profiles: [{ ...email, hotkey: "ctrl+alt+m" }], selectedId: "" };

describe("Profile editor", () => {
  it("follows external changes when clean and closes a removed profile", () => {
    expect(refreshProfile(selected, updated)?.draft.hotkey).toBe("ctrl+alt+m");
    expect(refreshProfile(selected, updated)?.start).toBe(false);
    expect(refreshProfile(selected, { profiles: [], selectedId: "" })).toBeNull();
  });

  it("keeps an unfinished draft while following a shortcut saved elsewhere", () => {
    const editing = { ...selected, app: "my tool.exe", draft: { ...email, name: "Letter" } };
    const refreshed = refreshProfile(editing, updated)!;
    expect(refreshed.draft.name).toBe("Letter");
    expect(refreshed.app).toBe("my tool.exe");
    expect(refreshed.saved.hotkey).toBe("ctrl+alt+m");
    expect(refreshed.draft.hotkey).toBe("ctrl+alt+m");
    expect(refreshed.savedStart).toBe(false);
    expect(refreshed.start).toBe(false);
    const switched = refreshProfile(editing, { profiles: [email], selectedId: "other" })!;
    expect(switched.start).toBe(false);
    expect(switched.draft.name).toBe("Letter");
    expect(refreshProfile(editing, { profiles: [], selectedId: "" })).toBe(editing);
    const custom = refreshProfile({ ...editing, draft: { ...editing.draft, hotkey: "" } }, updated)!;
    expect(custom.draft.hotkey).toBe("");
    expect(custom.saved.hotkey).toBe("ctrl+alt+m");
  });

  it("keeps newer shortcuts and refuses to autosave a deleted draft", async () => {
    const profile = { ...email, id: "two-windows", name: "Two windows", hotkey: "" };
    try {
      await saveCleanupProfile(profile);
      await saveCleanupProfile({ ...profile, hotkey: "f16" });
      const draft = { ...profile, instructions: "Keep this draft." };
      const updated = await saveCleanupProfile(draft, undefined, "");
      expect(updated.profiles.find(p => p.id === profile.id)?.hotkey).toBe("f16");
      await expect(saveCleanupProfile({ ...draft, hotkey: "f17" }, undefined, "")).rejects.toThrow("shortcut changed");
      await deleteCleanupProfile(profile.id);
      await expect(saveCleanupProfile(draft, true, "")).rejects.toThrow("deleted");
      expect((await listCleanupProfiles()).profiles.some(p => p.id === profile.id)).toBe(false);
    } finally {
      await deleteCleanupProfile(profile.id);
    }
  });

  it("includes typed app names and the Start choice in dirty checks", () => {
    expect(dirtyProfile(selected)).toBe(false);
    expect(dirtyProfile({ ...selected, app: " gmail, " })).toBe(false);
    expect(dirtyProfile({ ...selected, start: false })).toBe(true);
    const pending = { ...selected, app: " Slack, My Tool.exe, GMAIL " };
    expect(dirtyProfile(pending)).toBe(true);
    expect(profileToSave(pending).targets).toEqual(["Gmail", "Slack", "My Tool.exe"]);
    expect(appTargets([], " My Tool.exe,my tool.exe ")).toEqual(["My Tool.exe"]);
    expect(PROFILE_APPS).toEqual(expect.arrayContaining(["Gmail", "VS Code", "Notepad"]));
    const html = renderToStaticMarkup(<ProfileTargets apps={["Gmail"]} typed="" change={vi.fn()} />);
    expect(html).toContain("Remove Gmail");
    expect(html).toContain('role="combobox"');
  });

  it("duplicates appearance and instructions without taking another profile's apps or shortcut", () => {
    const copy = duplicateProfile(email, [email, { ...email, name: "Email Copy" }]);
    expect(copy).toMatchObject({ name: "Email copy 2", targets: [], hotkey: "", color: "green", icon: "star" });
    expect(dirtyProfile(openProfile(copy, "", true, true))).toBe(true);
    expect(suggestedProfiles([email]).map(p => p.name)).not.toContain("Email");
    expect(suggestedProfiles([email])).toHaveLength(6);
    const html = renderToStaticMarkup(<ProfileLibrary profiles={[email]} start="email" edit={vi.fn()}
      create={vi.fn()} remove={vi.fn()} duplicate={vi.fn()} choose={vi.fn()} />);
    expect(html).toContain("Open the AI cleanup settings");
    expect(html).toContain("Edit Email");
    expect(html).toContain("Gmail");
  });

  it("saves the Start preference with a valid draft and preserves it after failed edits", async () => {
    const draft = duplicateProfile(email, [email]);
    try {
      expect((await saveCleanupProfile(draft, true)).selectedId).toBe(draft.id);
      await expect(saveCleanupProfile({ ...draft, name: "" }, false)).rejects.toThrow("name");
      expect((await listCleanupProfiles()).selectedId).toBe(draft.id);
      expect((await saveCleanupProfile(draft, false)).selectedId).toBe("");
    } finally {
      await deleteCleanupProfile(draft.id);
    }
  });
});
