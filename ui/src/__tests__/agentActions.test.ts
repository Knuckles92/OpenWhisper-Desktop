import { describe, expect, it } from "vitest";
import { actionLibrary, deleteAutomationAction, listInstalledAgents, saveActionEdit } from "../lib/ipc";
import { changeAgentFields, preferredAgent, presetDraft } from "../pages/settings/ActionsPage";

describe("Agent hotkey", () => {
  it("preserves an available pick across rescans without creating an action", async () => {
    const agents = await listInstalledAgents();
    expect(preferredAgent(agents, "codex")).toBe("codex");
    expect(preferredAgent(agents, "opencode_cli")).toBe("claude_code");
    expect(preferredAgent([{ ...agents[0], id: "unrelated", available: true }], "")).toBe("");
    expect((await actionLibrary()).actions.some((a) => a.id === "agent")).toBe(false);
  });

  it("sets up once then updates the same saved agent and its default voice cues", async () => {
    const { presets, actions } = await actionLibrary();
    const draft = presetDraft(presets.find((p) => p.id === "agent")!, actions, "codex");
    expect(draft).toMatchObject({ id: "agent", spoken_names: ["Codex"], params: { agent: "codex", mode: "handoff" } });
    try {
      const saved = await saveActionEdit({ baseline: null, draft });
      const next = changeAgentFields(saved, { agent: "claude_code", surface: "app", folder: "/work" });
      await saveActionEdit({ baseline: saved, draft: next });
      expect((await actionLibrary()).actions.filter((a) => a.id === "agent")).toEqual([{
        ...next, description: "Coding tasks for Claude Code", spoken_names: ["Claude Code"],
        params: { ...draft.params, agent: "claude_code", surface: "app", folder: "/work" },
      }]);
    } finally {
      await deleteAutomationAction("agent");
    }
  });

  it("uses paired hosts only for approved quick answers, never as the default local agent", async () => {
    const { presets } = await actionLibrary();
    const preset = presets.find((p) => p.id === "agent")!;
    const draft = presetDraft(preset, [], "remote_host");
    expect(draft.spoken_names).toEqual(["Paired host"]);
    expect(draft.params).toMatchObject({ agent: "remote_host", mode: "ask" });
    expect(draft.params.output).not.toBe("none");
    expect(changeAgentFields(draft, { mode: "handoff" }).params.mode).toBe("ask");
    expect(changeAgentFields(presetDraft(preset, [], "codex"), { agent: "remote_host" }).params.mode).toBe("ask");
    expect(preferredAgent([], "remote_host")).toBe("");
  });

  it("keeps personalized voice cues and switches an unsupported app destination to Auto", async () => {
    const { presets } = await actionLibrary();
    const preset = presets.find((p) => p.id === "agent")!;
    const first = presetDraft(preset, [], "codex");
    const draft = presetDraft(preset, [{ ...first, id: "another" }], "codex");
    expect(draft.spoken_names).toEqual([]);
    const custom = { ...draft, description: "My helper", spoken_names: ["assistant"],
      params: { ...draft.params, surface: "app" as const, folder: "/work" } };
    expect(changeAgentFields(custom, { agent: "opencode_cli" })).toEqual({
      ...custom, params: { ...custom.params, agent: "opencode_cli", surface: "auto" },
    });
    expect(custom.params.surface).toBe("app");
  });
});
