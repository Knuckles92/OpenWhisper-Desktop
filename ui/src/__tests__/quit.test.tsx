import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { QuitConfirmation } from "../components/ConsentPromptModal";
import type { ConsentRequestEvent } from "../lib/ipc";

const request: ConsentRequestEvent = {
  requestId: "test",
  kind: "quit_busy",
  title: "Quit OpenWhisper?",
  destination: "a meeting",
  detail: "Quitting now will stop this work before it finishes.",
  denyLabel: "Keep working",
  allowLabel: "Quit anyway",
};

describe("busy Quit", () => {
  it("makes keeping work the focused choice and explains the interruption", () => {
    const html = renderToStaticMarkup(
      <QuitConfirmation request={request} submitting={false} onDecision={() => {}} />
    );
    expect(html).toContain("OpenWhisper is busy with a meeting.");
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
