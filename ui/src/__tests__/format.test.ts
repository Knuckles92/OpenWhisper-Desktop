import { describe, expect, it } from "vitest";
import {
  formatAudioDuration,
  formatBytes,
  formatShortDuration,
  formatDurationMs,
  formatDurationSec,
  formatRelativeTime,
  meetingTranscriptText,
} from "../lib/format";
import { detectHotkeyConflict, hotkeyFromKeyEvent } from "../components/HotkeyCaptureInput";

describe("lib/format.ts", () => {
  it("copies meeting speech with local metadata and current names, never substituting private notes", () => {
    const turn = { id: "1", speakerKey: "p_me", speaker: "Old name", speakerColor: "", startSec: 4.9, endSec: 6, text: " Welcome. " };
    const detail = {
      title: "Review", startedAt: "2026-09-19T09:00:00",
      speakers: [{ key: "p_sam", name: "Sam" }, { key: "p_me", name: "Alex" }],
      notesMarkdown: "Private draft", summaryMarkdown: "Private summary",
      segments: [turn, { ...turn, id: "2", speakerKey: "p_sam", startSec: 3665, text: "Thanks." }],
    };
    expect(meetingTranscriptText(detail)).toBe(
      "Review\n2026-09-19 09:00\nParticipants: Alex, Sam\n\n[00:00:04] Alex: Welcome.\n[01:01:05] Sam: Thanks.\n",
    );
    expect(meetingTranscriptText({ ...detail, segments: [] })).toBe("");
    expect(meetingTranscriptText({ ...detail, segments: [{ ...turn, text: "  " }] })).toBe("");
    expect(meetingTranscriptText({ ...detail, segments: [] }, "(no transcript)")).toContain("\n(no transcript)\n");
  });

  it("formats durations in seconds and milliseconds", () => {
    expect(formatDurationSec(0)).toBe("0:00");
    expect(formatDurationSec(-12)).toBe("0:00");
    expect(formatDurationSec(5)).toBe("0:05");
    expect(formatDurationSec(75)).toBe("1:15");
    expect(formatDurationSec(3661)).toBe("1:01:01");

    expect(formatDurationMs(0)).toBe("0:00");
    expect(formatDurationMs(11_400)).toBe("0:11");
    expect(formatDurationMs(62_600)).toBe("1:03");
  });

  it("shows the recording length separately from speech and network latency", () => {
    expect(formatShortDuration(0)).toBe("0 ms");
    expect(formatShortDuration(31)).toBe("31 ms");
    expect(formatShortDuration(999)).toBe("999 ms");
    expect(formatShortDuration(1000)).toBe("1.0s");
    expect(formatShortDuration(125000)).toBe("2m 5s");
    expect(formatAudioDuration(0.31)).toBe("0.3s");
    expect(formatAudioDuration(3.7)).toBe("3.7s");
    expect(formatAudioDuration(3600)).toBe("1h");
    expect(formatAudioDuration(3780)).toBe("1h 3m");
  });

  it("formats relative timestamps cleanly", () => {
    const now = Date.now();
    expect(formatRelativeTime(new Date(now - 10_000).toISOString())).toBe("Just now");
    expect(formatRelativeTime(new Date(now - 15 * 60_000).toISOString())).toBe("15m ago");
    expect(formatRelativeTime(new Date(now - 3 * 3_600_000).toISOString())).toBe("3h ago");
    expect(formatRelativeTime(new Date(now - 4 * 86_400_000).toISOString())).toBe("4d ago");
    const oldIso = new Date(now - 20 * 86_400_000).toISOString();
    expect(formatRelativeTime(oldIso)).toBe(new Date(oldIso).toLocaleDateString());
  });

  it("formats byte sizes across B, KB, MB, and GB", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1024)).toBe("1.0 KB");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(1024 * 1024 * 2.5)).toBe("2.5 MB");
    expect(formatBytes(1024 * 1024 * 1024 * 1.25)).toBe("1.25 GB");
  });
});

describe("HotkeyCaptureInput key names", () => {
  const press = (key: string, code: string, held: string, mac: boolean) =>
    hotkeyFromKeyEvent(
      {
        key,
        code,
        ctrlKey: held.includes("c"),
        altKey: held.includes("a"),
        shiftKey: held.includes("s"),
        metaKey: held.includes("m"),
      },
      mac
    );

  it("reads the physical key on a Mac, where Option changes the character", () => {
    expect(press("®", "KeyR", "ca", true)).toBe("Ctrl+Alt+R");
    expect(press("Dead", "KeyE", "a", true)).toBe("Alt+E");
    expect(press("!", "Digit1", "sm", true)).toBe("Shift+Cmd+1");
    expect(press("≠", "Equal", "a", true)).toBe("Alt+=");
    expect(press("Escape", "Escape", "ca", true)).toBe("Ctrl+Alt+Escape");
    expect(press("*", "NumpadMultiply", "", true)).toBe("Num *");
    expect(press("Alt", "AltLeft", "a", true)).toBeNull();
  });

  it("distinguishes both Windows keypad bindings from the main keyboard", () => {
    expect(press("*", "NumpadMultiply", "", false)).toBe("Num *");
    expect(press("-", "NumpadSubtract", "", false)).toBe("Num -");
    expect(press("−", "NumpadSubtract", "c", false)).toBe("Ctrl+Num -");
    expect(press("-", "Minus", "", false)).toBe("-");
    expect(detectHotkeyConflict("Num -", [{ label: "Cancel", value: "kp -" }])).toContain("Cancel");
    expect(detectHotkeyConflict("-", [{ label: "Cancel", value: "kp -" }])).toBeNull();
  });

  it("keeps the typed character elsewhere", () => {
    expect(press("q", "KeyA", "cm", false)).toBe("Ctrl+Win+Q");
    expect(press("Dead", "KeyE", "a", false)).toBeNull();
  });
});

describe("HotkeyCaptureInput conflict detection", () => {
  it("detects reserved OS shortcuts and duplicate assignments", () => {
    expect(detectHotkeyConflict("Ctrl+C")).toContain("reserved system shortcut");
    expect(detectHotkeyConflict("Alt+F4")).toContain("reserved system shortcut");

    const others = [
      { label: "Meeting Mode", value: "Ctrl+Alt+M" },
      { label: "Walkthrough Shot", value: "Ctrl+Shift+F12" },
    ];
    expect(detectHotkeyConflict("ctrl+alt+m", others)).toContain("Meeting Mode");
    expect(detectHotkeyConflict("Num *", others)).toBeNull();
  });
});
