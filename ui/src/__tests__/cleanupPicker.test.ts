import { describe, expect, it } from "vitest";
import { offerableAgents } from "../components/CleanupAgentOffer";
import { type InstalledAgentInfo, listCleanupModels, listCleanupProviders } from "../lib/ipc";

describe("cleanup picker", () => {
  it("offers signed-in Claude and Codex agents in that order", () => {
    const agent = (id: string, signedIn: boolean | null, available = true): InstalledAgentInfo =>
      ({ id, signedIn, available, name: id, models: [] });
    expect(offerableAgents([agent("codex", true), agent("claude_code", true), agent("other", true)])
      .map(a => a.id)).toEqual(["claude_code", "codex"]);
    expect(offerableAgents([agent("codex", null), agent("claude_code", false), agent("codex", true, false)]))
      .toEqual([]);
  });
  it("offers local providers and keeps ranked provider results in order", async () => {
    expect((await listCleanupProviders()).ollama).toBe("Ollama");
    const ranked = await listCleanupModels("openrouter", "most-popular");
    expect(ranked[0]).toBe("openrouter/free");
    expect(await listCleanupModels("openrouter", "alphabetical")).toEqual([...ranked].sort());
  });
});
