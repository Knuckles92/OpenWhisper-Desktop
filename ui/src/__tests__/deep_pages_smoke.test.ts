import React from "react";
import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { ThemeProvider } from "../theme";
import { DEFAULT_CORE_SETTINGS, DEFAULT_SETTINGS, type UpdateCheckResult } from "../lib/ipc";
import { DeveloperPage } from "../pages/settings/AppSystemPages";
import { CompactRecordView } from "../components/CompactRecordView";
import {
  SnapCanvas,
  SNAP_COLOR_SWATCHES,
  applyEdgeSnap,
  constrainSnapPoint,
  resolveSnapShortcut,
  summarizeAnnotations,
  type SnapAnnotationItem,
} from "../components/SnapCanvas";
import {
  MeetingModeTab,
  QuickRecordTab,
  SettingsDialog,
  WalkthroughTab,
} from "../pages";

const noop = () => {};
const noopAsync = async () => {};

function renderWithTheme(node: React.ReactElement): string {
  return renderToStaticMarkup(React.createElement(ThemeProvider, null, node));
}

describe("Deep Pages SSR smoke tests (QuickRecordTab, WalkthroughTab, MeetingModeTab, SettingsDialog, SnapCanvas)", () => {
  const holdSettings = {
    ...DEFAULT_SETTINGS, recordMode: "hold" as const, globalHotkeysEnabled: true,
    recordToggleHotkey: "kp *", cancelHotkey: "kp -", overlayLook: "hidden" as const,
  };
  const quickRecord = (unsavedPreview = "", handsFree?: boolean) =>
    renderWithTheme(
      React.createElement(QuickRecordTab, {
        unsavedPreview,
        onDismissPreview: noop,
        dictationState: handsFree === undefined ? "idle" : "recording",
        handsFree,
        runtimeStatus: null,
        onDictationStateChange: noop,
        settings: handsFree === undefined ? DEFAULT_SETTINGS : holdSettings,
        onUpdateSettings: noopAsync,
        onOpenSettings: noop,
        onOpenTranscriptViewer: noop,
        onNotify: noop,
      })
    );

  it("switches from release to press on a hands-free latch, even with the overlay hidden", () => {
    expect(quickRecord("", false)).toContain("Release ");
    const html = quickRecord("", true);
    expect(html).not.toContain("Release ");
    expect(html).toContain("Hands-free · press Num * to stop");
    expect(html).toContain("Num -");
  });

  it("shows formatted compact shortcuts only while global hotkeys are enabled", () => {
    const compact = (globalHotkeysEnabled: boolean) => renderWithTheme(
      React.createElement(CompactRecordView, {
        settings: { ...holdSettings, globalHotkeysEnabled }, handsFree: true,
        dictationState: "recording", onDictationStateChange: noop, onNotify: noop,
      })
    );
    const html = compact(true);
    expect(html).toContain("Hands-free · press Num * to stop");
    expect(html).toContain('title="Record (Num *)"');
    expect(html).toContain('title="Stop recording (Num *)"');
    expect(html).toContain('title="Cancel recording (Num -)"');
    expect(html.match(/<kbd/g)).toHaveLength(3);
    expect(compact(false)).not.toMatch(/<kbd|Num [*-]|press /);
  });

  it("keeps an unsaved preview visible after returning to idle", () => {
    const html = quickRecord("Turn left on Main Street.");
    expect(html).toContain("Turn left on Main Street.");
    expect(html).toContain("Not saved to History");
    expect(html).toContain("Copy preview");
  });

  it("renders QuickRecordTab cleanly", () => {
    const html = quickRecord();
    expect(html).toContain("Standard cleanup");
    expect(html).toContain("Transcription only. No AI cleanup.");
    expect(html).toContain('aria-label="Recording options"');
    expect(html).toContain('aria-label="Change the speech engine"');
    expect(html).not.toContain('aria-label="Speech engine controls"');
  });

  it("renders WalkthroughTab cleanly", () => {
    const html = renderWithTheme(
      React.createElement(WalkthroughTab, {
        settings: DEFAULT_SETTINGS,
        onOpenSettings: noop,
        onOpenLibrary: noop,
        onNotify: noop,
      })
    );
    expect(html).toContain("Start Walkthrough");
    expect(html).toContain("Screenshot");
    expect(html).toContain("Start / finish");
    expect(html).toContain('aria-label="Copy on finish"');
    expect(html).toContain('aria-label="Written by"');
    expect(html).toContain('value="agent_task"');
    expect(html).toContain('value="both"');
  });

  it("reflects the saved re-transcription guard on the Developer page", () => {
    for (const enabled of [false, true]) {
      const ctx = {
        settings: DEFAULT_SETTINGS, diagnostics: null, onUpdateSettings: noopAsync, onPatchCore: noopAsync,
        core: { ...DEFAULT_CORE_SETTINGS, meeting_redecode_coverage_guard: enabled },
      };
      const html = renderWithTheme(React.createElement(DeveloperPage, { ctx }));
      expect(html).toContain(`aria-checked="${enabled}" aria-label="Keep the live transcript if re-transcription is much shorter"`);
    }
  });

  it("renders MeetingModeTab cleanly", () => {
    const renderMeeting = (developerMode: boolean) => renderWithTheme(
      React.createElement(MeetingModeTab, {
        pendingMeeting: null,
        setupRequested: false,
        onSetupShown: noop,
        onMeetingShown: noop,
        settings: { ...DEFAULT_SETTINGS, developerMode },
        onUpdateSettings: noopAsync,
        onOpenSettings: noop,
        onOpenMeetingReader: noop,
        onNotify: noop,
      })
    );
    const html = renderMeeting(false);
    expect(html).not.toContain("Load demo meeting");
    expect(renderMeeting(true)).toContain("Load demo meeting");
    expect(html).toContain("Just me");
    expect(html).toContain("Share in browser");
    expect(html).toContain("My own agent");
    expect(html).toContain("No one");
  });

  const generalSettings = (updateInfo: UpdateCheckResult | null) =>
    renderWithTheme(
      React.createElement(SettingsDialog, {
        open: true,
        initialDestination: "general",
        settings: DEFAULT_SETTINGS,
        updateInfo,
        setUpdateInfo: noop,
        onUpdateSettings: noopAsync,
        onResetSettings: noopAsync,
        onOpenGuidedSetup: noop,
        onOpenStats: noop,
        onClose: noop,
        onNotify: noop,
      })
    );
  it("shows a cached result only after a configured source has been checked", () => {
    const unchecked = generalSettings(null);
    expect(unchecked).toContain("Settings");
    expect(unchecked).toContain("Check now");
    expect(unchecked).not.toContain("Up to date");
    const noFeed: UpdateCheckResult = {
      currentVersion: "0.1.0", latestVersion: "0.1.0", updateAvailable: false,
      channel: "stable", sourceConfigured: false, releaseNotes: "No feed configured",
      checkedAt: "", downloadUrl: null, sha256: null, stagedComponents: [],
    };
    expect(generalSettings(noFeed)).toContain("No feed configured");
    expect(generalSettings(noFeed)).not.toContain("Up to date");
    expect(generalSettings({ ...noFeed, sourceConfigured: true, releaseNotes: "" })).toContain("Up to date");
  });

  it("renders SnapCanvas with Ellipse (O), Infill, Edge Snap (S), and Auto Mode F8/F9 controls", () => {
    const html = renderWithTheme(
      React.createElement(SnapCanvas, {
        title: "Snap Test",
        autoMode: true,
        initialRegionLimit: { x: 10, y: 20, w: 300, h: 200 },
      })
    );
    expect(html).toContain("Ellipse");
    expect(html).toContain("Infill");
    expect(html).toContain("Snap");
    expect(html).toContain("Auto Mode Live Desktop");
    expect(html).toContain("F8");
    expect(html).toContain("F9");
    expect(html).toContain("Region 300×200");
  });
});

describe("SnapCanvas geometry, edge snapping, and keyboard shortcut helpers", () => {
  it("Shift-constrains box to square, ellipse to circle, and arrow to 45-degree angles", () => {
    const start = { x: 100, y: 100 };
    const raw = { x: 180, y: 130 };

    expect(constrainSnapPoint("box", start, raw, false)).toEqual(raw);
    expect(constrainSnapPoint("box", start, raw, true)).toEqual({ x: 180, y: 180 });
    expect(constrainSnapPoint("ellipse", start, { x: 60, y: 40 }, true)).toEqual({
      x: 40,
      y: 40,
    });

    const arrowZero = constrainSnapPoint("arrow", start, { x: 200, y: 115 }, true);
    expect(Math.round(arrowZero.y)).toBe(100);
    expect(arrowZero.x).toBeGreaterThan(200);

    const arrow45 = constrainSnapPoint("arrow", start, { x: 200, y: 190 }, true);
    expect(Math.abs((arrow45.x - 100) - (arrow45.y - 100))).toBeLessThan(1e-6);
  });

  it("snaps coordinates to nearby screen/window guide edges when enabled", () => {
    const nearEdge = { x: 48, y: 71 };
    const snapped = applyEdgeSnap(nearEdge, true);
    expect(snapped.point).toEqual({ x: 44, y: 74 });
    expect(snapped.snappedX).toBe(44);
    expect(snapped.snappedY).toBe(74);

    const unsnapped = applyEdgeSnap(nearEdge, false);
    expect(unsnapped.point).toEqual(nearEdge);
    expect(unsnapped.snappedX).toBeNull();
    expect(unsnapped.snappedY).toBeNull();
  });

  it("resolves tool shortcuts (A/B/O/P/H/T/N/R), colors (1-4), S, F8/F9, and Undo/Redo", () => {
    expect(resolveSnapShortcut("a", false, false)).toEqual({ kind: "tool", tool: "arrow" });
    expect(resolveSnapShortcut("b", false, false)).toEqual({ kind: "tool", tool: "box" });
    expect(resolveSnapShortcut("o", false, false)).toEqual({ kind: "tool", tool: "ellipse" });
    expect(resolveSnapShortcut("p", false, false)).toEqual({ kind: "tool", tool: "pen" });
    expect(resolveSnapShortcut("h", false, false)).toEqual({ kind: "tool", tool: "highlight" });
    expect(resolveSnapShortcut("t", false, false)).toEqual({ kind: "tool", tool: "text" });
    expect(resolveSnapShortcut("n", false, false)).toEqual({ kind: "tool", tool: "step" });
    expect(resolveSnapShortcut("r", false, false)).toEqual({ kind: "tool", tool: "redact" });
    expect(resolveSnapShortcut("s", false, false)).toEqual({ kind: "toggle_snap" });
    expect(resolveSnapShortcut("F8", false, false)).toEqual({ kind: "toggle_keep_marks" });
    expect(resolveSnapShortcut("F9", false, false)).toEqual({ kind: "clear_marks" });
    expect(resolveSnapShortcut("1", false, false)).toEqual({
      kind: "color",
      index: 0,
      color: SNAP_COLOR_SWATCHES[0],
    });
    expect(resolveSnapShortcut("4", false, false)).toEqual({
      kind: "color",
      index: 3,
      color: SNAP_COLOR_SWATCHES[3],
    });
    expect(resolveSnapShortcut("z", true, false)).toEqual({ kind: "undo" });
    expect(resolveSnapShortcut("y", true, false)).toEqual({ kind: "redo" });
    expect(resolveSnapShortcut("z", true, true)).toEqual({ kind: "redo" });
  });

  it("summarizes ellipse and box annotations with infill cleanly", () => {
    const sample: SnapAnnotationItem[] = [
      {
        id: "1",
        tool: "ellipse",
        color: "#0a84ff",
        strokeWidth: 4,
        start: { x: 10, y: 10 },
        end: { x: 100, y: 100 },
        infill: true,
      },
      {
        id: "2",
        tool: "box",
        color: "#ff453a",
        strokeWidth: 4,
        start: { x: 20, y: 20 },
        end: { x: 80, y: 80 },
        infill: true,
      },
    ];
    expect(summarizeAnnotations(sample)).toBe("1 ellipse, 1 box");
  });
});
