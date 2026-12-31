import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { ThemeProvider } from "../theme";
import { DEFAULT_SETTINGS, getCoreSettings, getSettings, listComponents, listSpeechModels, patchCoreSettings } from "../lib/ipc";
import { SettingsDialog } from "../pages/SettingsDialog";
import { searchSettingsIndex } from "../pages/settings/destinations";

function settingsPage(destination: string, host: string | null, clientOnly = true) {
  const noop = () => {};
  const save = async () => {};
  return renderToStaticMarkup(<ThemeProvider>
    <SettingsDialog open clientOnly={clientOnly} initialDestination={destination}
      settings={{ ...DEFAULT_SETTINGS, selectedBackend: "remote", remotePairedHost: host }}
      updateInfo={null} setUpdateInfo={noop} onUpdateSettings={save} onResetSettings={save}
      onOpenGuidedSetup={noop} onOpenStats={noop} onClose={noop} onNotify={noop} />
  </ThemeProvider>);
}

describe("RustyWhisper Client", () => {
  it("offers every meeting language independently of dictation in both editions", async () => {
    for (const client of [true, false]) {
      const markup = settingsPage("meeting_voice", "Studio", client);
      const options = markup.split('aria-label="Spoken language"')[1]?.split("</select>")[0];
      expect(options?.match(/<option /g)).toHaveLength(29);
      expect(options).toContain("Detect automatically");
      expect(options).toContain('value="fr">French');
      expect(searchSettingsIndex("Spoken language", [], [], client).settings
        .some((item) => item.destination === "meeting_voice")).toBe(true);
    }
    const original = await getCoreSettings();
    const dictation = (await getSettings()).language;
    try {
      await patchCoreSettings({ meeting_language: "fr" });
      expect((await getCoreSettings()).meeting_language).toBe("fr");
      expect((await getSettings()).language).toBe(dictation);
    } finally {
      await patchCoreSettings({ meeting_language: original.meeting_language });
    }
  });

  it("shows a paired host as text and offers connection when unpaired", () => {
    const paired = settingsPage("downloads", "<b>Evil&Host</b>");
    expect(paired).toContain("Powered by &lt;b&gt;Evil&amp;Host&lt;/b&gt;");
    expect(paired).not.toContain("<b>Evil");
    expect(paired).toContain('aria-label="Host models"');
    const unpaired = settingsPage("downloads", null);
    expect(unpaired).toContain("Connect to a host");
    expect(unpaired).not.toContain('aria-label="Host models"');
    for (const page of [paired, unpaired]) {
      expect(page).not.toContain("Add local model");
      expect(page).not.toContain("Hugging Face");
      expect(page).toContain("Get Full RustyWhisper");
    }
  });

  it("keeps local engine choices exclusive to the full edition", () => {
    for (const page of ["overview", "voice_model"]) {
      const client = settingsPage(page, "Studio");
      expect(client).toContain('value="remote"');
      expect(client).toContain('value="openai_api"');
      expect(client).not.toContain('value="parakeet"');
      expect(settingsPage(page, "Studio", false)).toContain('value="parakeet"');
    }
  });

  it("removes local and sharing actions from search while keeping host models", async () => {
    const models = await listSpeechModels();
    const components = await listComponents();
    const search = (query: string, client = true) => searchSettingsIndex(query, models, components, client);
    for (const query of ["Share this computer", "Host Mode client folders", "Compute device", "Adopt existing"]) {
      expect(search(query).settings).toEqual([]);
      expect(search(query, false).settings.length).toBeGreaterThan(0);
    }
    expect(search("Parakeet").models).toEqual([]);
    expect(search("Parakeet", false).models.length).toBeGreaterThan(0);
    expect(search("Parakeet V3", false).models[0].target).toBe("model:parakeet-v3");
    expect(search("CPU AVX2", false).models[0].target).toBe("component:nemo-speech-cpu");
    expect(search("Manage host models").settings.some(s => s.destination === "downloads")).toBe(true);
  });
});
