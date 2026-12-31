import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { App } from "../App";
import {
  ConsentPromptModal,
  ExportModal,
  RemotePairModal,
  StatsModal,
  WalkthroughColumn,
} from "../components";
import { DEFAULT_SETTINGS, type HistoryEntry } from "../lib/ipc";
import { WaveformOverlay } from "../overlays";
import { ScratchpadView, SetupWizard } from "../pages";
import { ThemeProvider } from "../theme";

const SAMPLE_ENTRY: HistoryEntry = {
  id: "hist-ssr-1",
  title: "SSR Smoke Entry",
  text: "Cleaned transcript **with markdown**.",
  rawText: "cleaned transcript with markdown",
  createdAt: "2026-12-27T12:00:00.000Z",
  durationMs: 6500,
  wordCount: 5,
  source: "dictation",
  modelId: "parakeet-tdt-0.6b-v2",
  appContext: "VS Code",
  tags: ["smoke"],
  starred: true,
  cleanedUp: true,
  audioPath: "recordings/hist-ssr-1.wav",
};

const noop = () => {};
const noopAsync = async () => {};

describe("SSR renderToStaticMarkup smoke tests for core pages, modals, and overlays", () => {
  it("renders App shell cleanly", () => {
    const html = renderToStaticMarkup(<App />);
    expect(html).toContain("RustyWhisper");
    expect(html).toContain("Quick Record");
  });

  it("renders ScratchpadView cleanly", () => {
    const scratchHtml = renderToStaticMarkup(
      <ThemeProvider>
        <ScratchpadView onNotify={noop} />
      </ThemeProvider>
    );
    expect(scratchHtml).toContain("Dictate &amp; Append");
    expect(scratchHtml).toContain("Transform");
    expect(scratchHtml).toContain("Pin");
  });

  it("renders StatsModal, ExportModal, SetupWizard, ConsentPromptModal, and RemotePairModal", () => {
    const statsHtml = renderToStaticMarkup(
      <ThemeProvider>
        <StatsModal open onClose={noop} />
      </ThemeProvider>
    );
    expect(statsHtml).toContain("Stats");
    // The counts themselves load after the first paint.
    expect(statsHtml).toContain("Hosting");
    expect(statsHtml).toContain("Connected host");

    const exportHtml = renderToStaticMarkup(
      <ThemeProvider>
        <ExportModal
          open
          selectedEntry={SAMPLE_ENTRY}
          allEntries={[SAMPLE_ENTRY]}
          onClose={noop}
          onNotify={noop}
        />
      </ThemeProvider>
    );
    expect(exportHtml).toContain("Export transcripts");
    expect(exportHtml).toContain("Selected transcriptions");
    expect(exportHtml).toContain("1 of 1 selected");
    expect(exportHtml).toContain("Include raw transcript");
    expect(exportHtml).toContain("One file per entry");

    const wizardHtml = renderToStaticMarkup(
      <ThemeProvider>
        <SetupWizard
          open
          onProgress={async () => true}
          settings={DEFAULT_SETTINGS}
          speechReady={false}
          onUpdateSettings={noopAsync}
          onClose={noop}
          onComplete={noop}
          onNotify={noop}
        />
      </ThemeProvider>
    );
    expect(wizardHtml).toContain("RustyWhisper");
    const clientHtml = renderToStaticMarkup(
      <ThemeProvider>
        <SetupWizard open clientOnly settings={DEFAULT_SETTINGS} speechReady={false}
          onProgress={async () => true} onUpdateSettings={noopAsync} onClose={noop} />
      </ThemeProvider>
    );
    expect(clientHtml).toContain("Connect");
    expect(clientHtml).toContain("Host AI");
    expect(clientHtml).not.toContain("Get started");
    expect(clientHtml).not.toContain("Host setup");

    const consentHtml = renderToStaticMarkup(
      <ThemeProvider>
        <ConsentPromptModal onNotify={noop} />
      </ThemeProvider>
    );
    expect(consentHtml).toBe("");

    const pairHtml = renderToStaticMarkup(
      <ThemeProvider>
        <RemotePairModal open onClose={noop} onNotify={noop} />
      </ThemeProvider>
    );
    expect(pairHtml).toContain("Pair another computer");
  });

  it.each(["header", "footer"] as const)("shows %s live words during ordinary recording", (layout) => {
    const html = renderToStaticMarkup(
      <WaveformOverlay
        state="Recording"
        previewLayout={layout}
        transcript={{ stable: "Hello", tail: "world" }}
      />
    );
    expect(html).toContain(`data-preview="${layout}"`);
    expect(html).toContain("Hello");
    expect(html).toContain("world");
    expect(html).toContain(layout === "header" ? "__header-canvas" : "__canvas");
  });

  it("renders WaveformOverlay with language chip and WalkthroughColumn cleanly", () => {
    const overlayHtml = renderToStaticMarkup(
      <WaveformOverlay
        state="Recording"
        look="ribbon"
        languageCode="en"
        languageName="English"
        languageChoices={["auto", "en", "es"]}
        draggable
      />
    );
    expect(overlayHtml).toContain("ow-overlay-pill");
    expect(overlayHtml).toContain("EN");

    const hiddenHtml = renderToStaticMarkup(<WaveformOverlay state="Hidden" />);
    expect(hiddenHtml).toBe("");

    const colHtml = renderToStaticMarkup(
      <WalkthroughColumn detail={{ id: "demo", title: "Live Walkthrough", shots: [], shotCount: 0,
        createdAt: "", durationSec: 65, status: "capturing", writeupMarkdown: "", exportFormat: "markdown" }}
        onSnap={() => {}} onEdit={() => {}} onFinish={() => {}} onTogglePause={() => {}} onCancel={() => {}}/>
    );
    expect(colHtml).toContain("Snap to close this section");
    expect(colHtml).toContain("Undo last capture");
    expect(colHtml).toContain("1:05");
  });
});
