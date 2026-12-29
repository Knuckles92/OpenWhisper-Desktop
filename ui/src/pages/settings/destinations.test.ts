import { describe, expect, it } from "vitest";
import {
  SETTINGS_CHAPTERS,
  SETTINGS_DESTINATIONS,
  getDestinationMeta,
  resolveSettingsDestination,
  searchSettingsIndex,
} from "./destinations";
import { listComponents, listSpeechModels } from "../../lib/ipc";

describe("SettingsDialog destinations & search index", () => {
  it("registers Home plus all 30 destinations across 6 chapters with zero duplicates", () => {
    expect(SETTINGS_CHAPTERS).toHaveLength(6);
    const chapterDestinations = SETTINGS_CHAPTERS.flatMap((c) => c.destinations);
    expect(chapterDestinations).toHaveLength(30);
    expect(new Set(chapterDestinations).size).toBe(30);
    // Home (overview) + 30 chapter pages = 31 total destination entries
    expect(SETTINGS_DESTINATIONS).toHaveLength(31);
    for (const id of chapterDestinations) {
      expect(getDestinationMeta(id).id).toBe(id);
    }
  });

  it("maps legacy and alias destination keys cleanly", () => {
    expect(resolveSettingsDestination(undefined)).toBe("overview");
    expect(resolveSettingsDestination("home")).toBe("overview");
    expect(resolveSettingsDestination("engine")).toBe("voice_model");
    expect(resolveSettingsDestination("audio")).toBe("recording");
    expect(resolveSettingsDestination("ai")).toBe("cleanup");
    expect(resolveSettingsDestination("meetings")).toBe("meeting_intelligence");
    expect(resolveSettingsDestination("meeting_ai")).toBe("meeting_intelligence");
    expect(resolveSettingsDestination("automation")).toBe("mcp");
    expect(resolveSettingsDestination("remote")).toBe("remote_engine");
    expect(resolveSettingsDestination("backup")).toBe("backup");
    expect(resolveSettingsDestination("appearance")).toBe("appearance");
    expect(resolveSettingsDestination("hotkeys")).toBe("hotkeys");
    expect(resolveSettingsDestination("api_keys")).toBe("api_keys");
  });

  it("searches settings, models, and help entries cleanly", async () => {
    const [models, components] = await Promise.all([listSpeechModels(), listComponents()]);
    const parakeet = searchSettingsIndex("parakeet", models, components);
    expect(parakeet.models.length).toBeGreaterThan(0);

    const mcp = searchSettingsIndex("mcp", models, components);
    expect(mcp.settings.some((h) => h.destination === "mcp")).toBe(true);

    const rules = searchSettingsIndex("learned rules", models, components);
    expect(rules.settings.some((h) => h.destination === "cleanup_rules")).toBe(true);
  });
});
