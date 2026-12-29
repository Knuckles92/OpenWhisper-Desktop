import { describe, expect, it, vi } from "vitest";
import {
  getHistoryEntry, getRecordingProfile, listCleanupProfiles, restyleDictation,
  startProfileDictation, stopDictation, subscribeEvent, tryCleanupProfile,
} from "../lib/ipc";
import {
  meetingCapturesMic, meetingMicHint, quickRecordState, requestRestyle, stopHint, updateRecordingMeeting,
} from "../pages/quickRecord";

describe("Quick Record meeting and queue controls", () => {
  const idle = {
    live: false, uploading: false, meeting: false, engineOpen: false, unsaved: false, files: false,
  };

  it("locks inputs and file drops during a live or paused meeting but keeps dictation available", () => {
    for (const status of ["live", "paused"] as const) {
      const meeting = meetingCapturesMic(status);
      expect(quickRecordState({ ...idle, meeting })).toEqual({
        canStart: true, locked: true, view: "idle",
      });
      expect(quickRecordState({ ...idle, meeting, live: true })).toEqual({
        canStart: false, locked: true, view: "recording",
      });
    }
    for (const status of ["processing", "completed", "needs_recovery"] as const) {
      expect(quickRecordState({ ...idle, meeting: meetingCapturesMic(status) }).locked).toBe(false);
    }
  });

  it("does not promise private capture until microphone settings have loaded", () => {
    expect(meetingMicHint(null)).not.toContain("Private");
    expect(meetingMicHint("private")).toContain("Mute your call separately.");
    expect(meetingMicHint("shared")).toContain("Your mic stays in the meeting recording.");
  });

  it("preserves a newer recording when an older meeting finishes in the background", () => {
    const current = updateRecordingMeeting("old", { meetingId: "new", status: "live" });
    expect(updateRecordingMeeting(current, { meetingId: "old", status: "completed" })).toBe("new");
    expect(updateRecordingMeeting(current, { meetingId: "new", hasInsights: true })).toBe("new");
    expect(updateRecordingMeeting(current, { meetingId: "new", status: "processing" })).toBeNull();
    expect(updateRecordingMeeting(current, { meetingId: "new", deleted: true })).toBeNull();
  });

  it("returns to waiting files after closing a dictated result and keeps uploads in the queue", () => {
    const waiting = { ...idle, files: true };
    expect(quickRecordState(waiting)).toEqual({ canStart: true, locked: false, view: "upload" });
    const result = { ...waiting, result: "dictation" as const };
    expect(quickRecordState({ ...result, live: true }).view).toBe("recording");
    expect(quickRecordState({ ...result, engineOpen: true }).view).toBe("engine");
    expect(quickRecordState(result).view).toBe("transcript");
    expect(quickRecordState({ ...result, result: undefined }).view).toBe("upload");
    expect(quickRecordState({ ...waiting, result: "upload" }).view).toBe("upload");
    expect(quickRecordState({ ...waiting, uploading: true })).toEqual({
      canStart: false, locked: true, view: "upload",
    });
  });
});

describe("Quick Record profiles", () => {
  it("tries the draft without updating the profile library", async () => {
    const library = await listCleanupProfiles();
    const draft = { ...library.profiles[0], name: "Haiku", instructions: "As a haiku." };
    expect(await tryCleanupProfile("um hello", draft)).toBe("Haiku\n\num hello");
    expect(await listCleanupProfiles()).toEqual(library);
  });

  it("uses the profile toggle shortcut instead of a held recording key", () => {
    const settings = {
      globalHotkeysEnabled: true, recordMode: "hold" as const, recordToggleHotkey: "kp -",
    };
    const profile = { id: "email", name: "Email", hotkey: "ctrl+alt+e" };
    expect(stopHint(settings, profile)).toEqual({ key: "Ctrl+Alt+e", release: false });
    expect(stopHint(settings, null)).toEqual({ key: "Num -", release: true });
    expect(stopHint(settings, profile, true)).toEqual({ key: "Num -", release: false });
    expect(stopHint({ ...settings, globalHotkeysEnabled: false }, profile)).toBeNull();
  });

  it("records once and rewrites from original speech without changing the saved result", async () => {
    const defaults = await listCleanupProfiles();
    const receive = vi.fn();
    const off = await subscribeEvent("dictation:state", receive);
    await startProfileDictation("email");
    const active = await getRecordingProfile();
    expect(active?.id).toBe("email");
    expect(receive).toHaveBeenCalledWith({ state: "recording", profile: active });
    const { entry } = await stopDictation();
    off();
    expect(entry?.dictationStats?.profile).toEqual(active);
    expect(await getRecordingProfile()).toBeNull();
    expect((await listCleanupProfiles()).selectedId).toBe(defaults.selectedId);
    const text = await restyleDictation(entry!.id, "support-ticket");
    expect(text).toContain(entry!.rawText!);
    const again = await restyleDictation(entry!.id, "email");
    expect(again).not.toContain("Support ticket");
    expect((await getHistoryEntry(entry!.id))?.text).toEqual(entry?.text);
    expect((await getHistoryEntry(entry!.id))?.dictationStats).toBeUndefined();
  });

  it("drops late rewrites and errors when the result closes or changes", async () => {
    await startProfileDictation("email");
    const { entry } = await stopDictation();
    const done = vi.fn();
    const failed = vi.fn();
    requestRestyle(entry!.id, "support-ticket", done, failed)();
    requestRestyle(entry!.id, "deleted-profile", done, failed)();
    await Promise.resolve();
    expect(done).not.toHaveBeenCalled();
    expect(failed).not.toHaveBeenCalled();
    requestRestyle(entry!.id, "deleted-profile", done, failed);
    await Promise.resolve();
    expect(failed).toHaveBeenCalledOnce();
    expect(done).not.toHaveBeenCalled();
  });
});
