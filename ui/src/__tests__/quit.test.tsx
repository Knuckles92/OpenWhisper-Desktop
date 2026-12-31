import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { QuitConfirmation, SystemAudioPrompt } from "../components/ConsentPromptModal";
import type { ConsentRequestEvent } from "../lib/ipc";

const request: ConsentRequestEvent = {
  requestId: "test",
  kind: "quit_busy",
  title: "Quit RustyWhisper?",
  destination: "a meeting",
  detail: "Quitting now will stop this work before it finishes.",
  denyLabel: "Keep working",
  allowLabel: "Quit anyway",
};

describe("Meeting system audio", () => {
  it("keeps retry separate from microphone-only and shows commands only on Linux", () => {
    for (const platform of ["macos", "linux"] as const) {
      const systemAudio = {
        platform, title: "Check system audio", detail: "Unavailable",
        commands: platform === "linux" ? "pactl info" : "", guide: "Check your output", collapsed: true,
      };
      const html = renderToStaticMarkup(<SystemAudioPrompt submitting={false} onDecision={() => {}}
        request={{...request, systemAudio, kind: "meeting_system_audio",
          allowLabel: "Continue microphone only", denyLabel:"Go back"}} />);
      expect(html).toMatch(/<button[^>]*autoFocus[^>]*>Go back<\/button>/i);
      expect(html).toContain("Retry detection");
      expect(html).toContain("Continue microphone only");
      expect(html.includes("pactl info")).toBe(platform === "linux");
      expect(html.includes("Open System Settings")).toBe(platform === "macos");
    }
  });
});

describe("busy Quit", () => {
  it("makes keeping work the focused choice and explains the interruption", () => {
    const html = renderToStaticMarkup(
      <QuitConfirmation request={request} submitting={false} onDecision={() => {}} />
    );
    expect(html).toContain("RustyWhisper is busy with a meeting.");
    expect(html).toContain(request.detail);
    expect(html).toMatch(/<button[^>]*autoFocus[^>]*>Keep working<\/button>/i);
    expect(html).toMatch(/<button[^>]*ow-btn--danger[^>]*>Quit anyway<\/button>/);
    expect(html).not.toContain("Destination:");
  });

  it("prevents another decision while the first is being sent", () => {
    const html = renderToStaticMarkup(
      <QuitConfirmation request={request} submitting onDecision={() => {}} />
    );
    expect(html.match(/<button[^>]*disabled/g)).toHaveLength(2);
  });
});
