import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { HistorySidebar, SidebarEdgeTab } from "../components";

const noop = () => {};

describe("HistorySidebar slide-over drawer", () => {
  it("stays mounted in its closed drawer wrapper with inert/aria-hidden and no premature empty flash", () => {
    const html = renderToStaticMarkup(
      <HistorySidebar
        open={false}
        mode="history"
        edgeTab={<SidebarEdgeTab open={false} label="History" onToggle={noop} />}
        onClose={noop}
        onOpenMeetingReader={noop}
        onOpenCalendar={noop}
        onOpenWalkthroughLibrary={noop}
        onOpenTranscriptViewer={noop}
        onNotify={noop}
      />
    );

    expect(html).toContain('class="ow-sidebar-drawer "');
    expect(html).not.toContain("ow-sidebar-drawer--open");
    expect(html).toContain('id="historyEdgeTab"');
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain('id="historySidebar"');
    expect(html).toContain('aria-hidden="true"');
    expect(html).toContain("inert");
    expect(html).not.toContain("No history yet");
  });

  it("opens inside the same drawer wrapper with interactive controls and edge tab synced", () => {
    const html = renderToStaticMarkup(
      <HistorySidebar
        open
        mode="meetings"
        edgeTab={<SidebarEdgeTab open label="Past Meetings" onToggle={noop} />}
        onClose={noop}
        onOpenMeetingReader={noop}
        onOpenCalendar={noop}
        onOpenWalkthroughLibrary={noop}
        onOpenTranscriptViewer={noop}
        onNotify={noop}
      />
    );

    expect(html).toContain("ow-sidebar-drawer ow-sidebar-drawer--open");
    expect(html).toContain("ow-edge-tab ow-edge-tab--open");
    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain('aria-hidden="false"');
    expect(html).not.toContain("inert");
    expect(html).toContain("Past Meetings");
    expect(html).not.toContain("No past meetings yet");
  });
});
