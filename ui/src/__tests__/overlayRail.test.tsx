import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import {
  OVERLAY_ACTION_RAIL_WIDTH,
  OVERLAY_WIDTH,
  WaveformOverlay,
  resolveOverlayRailKind,
} from "../overlays";

describe("WaveformOverlay unified 44px right-side action rail", () => {
  it("resolves rail kinds consistently across every overlay state and mode", () => {
    expect(
      resolveOverlayRailKind({
        mode: "standalone",
        state: "Recording",
        showWalkthroughControls: false,
        noticeDone: false,
      })
    ).toBe("recording");

    expect(
      resolveOverlayRailKind({
        mode: "standalone",
        state: "CommandMode",
        showWalkthroughControls: false,
        noticeDone: false,
      })
    ).toBe("recording");

    for (const working of ["Processing", "CleaningUp", "MomentLargeFileSplit"] as const) {
      expect(
        resolveOverlayRailKind({
          mode: "standalone",
          state: working,
          showWalkthroughControls: false,
          noticeDone: false,
        })
      ).toBe("working");
    }

    expect(
      resolveOverlayRailKind({
        mode: "standalone",
        state: "MomentNotice",
        showWalkthroughControls: false,
        noticeDone: true,
        completedTranscript: "Ship the unified right rail.",
      })
    ).toBe("done");

    expect(
      resolveOverlayRailKind({
        mode: "standalone",
        state: "MomentNotice",
        showWalkthroughControls: false,
        noticeDone: true,
        completedTranscript: "   ",
      })
    ).toBeNull();

    for (const wt of ["Walkthrough", "WalkthroughPaused"] as const) {
      expect(
        resolveOverlayRailKind({
          mode: "standalone",
          state: wt,
          showWalkthroughControls: true,
          noticeDone: false,
        })
      ).toBe("walkthrough");
    }

    for (const nonRail of ["MomentCanceled", "Error", "MomentCopied", "Hidden"] as const) {
      expect(
        resolveOverlayRailKind({
          mode: "standalone",
          state: nonRail,
          showWalkthroughControls: false,
          noticeDone: false,
        })
      ).toBeNull();
    }

    expect(
      resolveOverlayRailKind({
        mode: "preview",
        state: "Recording",
        showWalkthroughControls: false,
        noticeDone: false,
      })
    ).toBeNull();
  });

  it("renders Stop + Cancel during plain recording and inserts Copy with live preview", () => {
    const plainHtml = renderToStaticMarkup(
      <WaveformOverlay state="Recording" controlHotkeys={{ stop: "F9", cancel: "Num -" }} />
    );
    expect(plainHtml).toContain('data-overlay-rail="recording"');
    expect(plainHtml).toContain('data-rail-action="stop"');
    expect(plainHtml).toContain('data-rail-action="cancel"');
    expect(plainHtml).not.toContain('data-rail-action="copy"');
    expect(plainHtml).toContain(`width:${OVERLAY_WIDTH - OVERLAY_ACTION_RAIL_WIDTH}px`);

    const previewHtml = renderToStaticMarkup(
      <WaveformOverlay
        state="Recording"
        previewLayout="footer"
        transcript={{ stable: "Live words", tail: "streaming" }}
      />
    );
    expect(previewHtml).toContain('data-rail-action="stop"');
    expect(previewHtml).toContain('data-rail-action="copy"');
    expect(previewHtml).toContain('data-rail-action="cancel"');
    expect(previewHtml).toContain(`width:${OVERLAY_WIDTH - OVERLAY_ACTION_RAIL_WIDTH}px`);
  });

  it("keeps the exact same content width through Processing and CleaningUp with full-height Cancel", () => {
    for (const state of ["Processing", "CleaningUp", "MomentLargeFileSplit"] as const) {
      const html = renderToStaticMarkup(<WaveformOverlay state={state} />);
      expect(html).toContain('data-overlay-rail="working"');
      expect(html).toContain('data-rail-action="cancel"');
      expect(html).not.toContain('data-rail-action="stop"');
      expect(html).toContain(`width:${OVERLAY_WIDTH - OVERLAY_ACTION_RAIL_WIDTH}px`);
    }
  });

  it("renders Copy in the right rail on Done with text and drops the rail when empty or canceled", () => {
    const doneHtml = renderToStaticMarkup(
      <WaveformOverlay
        state="MomentNotice"
        noticeDone
        completedTranscript="Finished transcript"
      />
    );
    expect(doneHtml).toContain('data-overlay-rail="done"');
    expect(doneHtml).toContain('data-rail-action="copy"');
    expect(doneHtml).not.toContain('data-rail-action="cancel"');
    expect(doneHtml).toContain(`width:${OVERLAY_WIDTH - OVERLAY_ACTION_RAIL_WIDTH}px`);

    const canceledHtml = renderToStaticMarkup(<WaveformOverlay state="MomentCanceled" />);
    expect(canceledHtml).not.toContain("ow-overlay-rail");
    expect(canceledHtml).toContain(`width:${OVERLAY_WIDTH}px`);

    const previewModeHtml = renderToStaticMarkup(
      <WaveformOverlay mode="preview" state="Processing" />
    );
    expect(previewModeHtml).not.toContain("ow-overlay-rail");
    expect(previewModeHtml).toContain(`width:${OVERLAY_WIDTH}px`);
  });

  it("renders Snap, Pause/Resume, and Done in the right rail for Walkthrough without 1-click Cancel", () => {
    const wtHtml = renderToStaticMarkup(
      <WaveformOverlay
        state="Walkthrough"
        showWalkthroughControls
        walkthroughHotkeys={{ snap: "Ctrl+Shift+S", finish: "Ctrl+Shift+W" }}
      />
    );
    expect(wtHtml).toContain('data-overlay-rail="walkthrough"');
    expect(wtHtml).toContain('data-rail-action="snap"');
    expect(wtHtml).toContain('data-rail-action="pause"');
    expect(wtHtml).toContain('data-rail-action="finish"');
    expect(wtHtml).not.toContain('data-rail-action="cancel"');
    expect(wtHtml).not.toContain('data-rail-action="stop"');

    const pausedHtml = renderToStaticMarkup(
      <WaveformOverlay state="WalkthroughPaused" showWalkthroughControls />
    );
    expect(pausedHtml).toContain("ow-overlay-pill--paused");
    expect(pausedHtml).toContain("Resume walkthrough");
  });
});
