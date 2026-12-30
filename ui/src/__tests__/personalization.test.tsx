import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import {
  DEFAULT_CORE_SETTINGS, DEFAULT_SETTINGS,
  deleteAppStyle, listAppStyles, upsertAppStyle,
  keepDictionaryCorrections, listDictionary, undoDictionaryCorrection,
  dictateCleanupRule, stopCleanupRule, polishCleanupRule, listCleanupRules,
} from "../lib/ipc";
import { StylesPage } from "../pages/settings/PersonalizePages";
import type { SettingsSharedContext } from "../pages/settings/destinations";

it("keeps captures and suggested rules separate from the saved library", async () => {
  const rules = await listCleanupRules();
  const phases: string[] = [];
  const canceled = dictateCleanupRule("first", p => phases.push(p.phase));
  expect(await stopCleanupRule("first", true)).toBe(true);
  expect(await canceled).toBeNull();
  expect(phases).toEqual(["listening"]);
  const result = dictateCleanupRule("second", p => phases.push(p.phase));
  expect(await stopCleanupRule("first", true)).toBe(false);
  expect(await stopCleanupRule("second", false)).toBe(true);
  expect(await result).toBe("capitalize Kubernetes");
  expect(phases.at(-1)).toBe("transcribing");
  expect(await polishCleanupRule("please capitalize Kubernetes", "ollama", "local")).toBe("Capitalize Kubernetes.");
  expect(await polishCleanupRule("please capitalize Kubernetes", "installed-agent", "local")).toBeNull();
  expect(await listCleanupRules()).toEqual(rules);
});

it("forgets individual new corrections and prevents stale undo after Keep all", async () => {
  const [forgot, kept] = (await listDictionary()).filter(row => row.new && row.learned);
  expect(await undoDictionaryCorrection(forgot.id)).toBe(true);
  expect(await keepDictionaryCorrections()).toBe(1);
  expect(await undoDictionaryCorrection(kept.id)).toBe(false);
  const words = await listDictionary();
  expect(words.find(row => row.id === kept.id)).toMatchObject({ learned: true, new: false });
  expect(words.some(row => row.id === forgot.id)).toBe(false);
});

it("offers app and site choices plus all four style categories and an inherited tone", () => {
  const ctx = {
    settings: { ...DEFAULT_SETTINGS, cleanupEnabled: true },
    core: { ...DEFAULT_CORE_SETTINGS, app_context_enabled: true, app_styles_enabled: true },
  } as unknown as SettingsSharedContext;
  const markup = renderToStaticMarkup(<StylesPage ctx={ctx} />);
  expect(markup.match(/list="style-app-choices"/g)).toHaveLength(2);
  expect(markup).toContain('value="Google Chat"');
  expect(markup).toContain('value="VS Code"');
  expect(markup).toContain('value="work" selected="">Work messages');
  expect(markup).toContain('value="personal">Personal messages');
  expect(markup).toContain('value="email">Email');
  expect(markup).toContain('value="other">Other');
  expect(markup).toContain('value="inherit" selected="">Follow style');
  expect(markup).toContain('value="very_casual">Very casual');
});

it("changes a category without duplicating the same app under another case", async () => {
  const first = await upsertAppStyle({
    appName: "Trail Log", category: "personal", tone: "inherit",
    customInstruction: "", enabled: true,
  });
  try {
    const edited = await upsertAppStyle({
      appName: "trail log", category: "work", tone: "very_casual",
      customInstruction: "Use bullets.", enabled: true,
    });
    expect(edited.id).toBe(first.id);
    const rules = (await listAppStyles()).filter(row => row.appName.toLowerCase() === "trail log");
    expect(rules).toEqual([edited]);
  } finally {
    await deleteAppStyle(first.id);
  }
});
