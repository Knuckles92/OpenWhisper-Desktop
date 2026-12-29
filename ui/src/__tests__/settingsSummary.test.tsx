import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { DEFAULT_CORE_SETTINGS, DEFAULT_SETTINGS, type TextEndpoint } from "../lib/ipc";
import { settingsSummary } from "../lib/settingsSummary";
import { TextEndpointEditor } from "../pages/settings/TextEndpoints";
import { ThinkingSelect } from "../pages/settings/ThinkingSelect";

const server: TextEndpoint = {
  id: "ollama", name: "Ollama", apiKeyEnv: "", baseUrl: "http://[::1]:11434/v1",
  protocol: "chat", builtin: true, inUse: true,
};

describe("Settings summaries", () => {
  it("shows the nearest supported effort, breaking ties down, without changing the saved value", () => {
    const render = (levels: ("low" | "high")[]) => renderToStaticMarkup(
      <ThinkingSelect label="Thinking level" saved="medium" levels={levels}
        onSave={() => { throw new Error("display must not write"); }} />);
    expect(render(["high", "low"])).toContain("Your Medium setting runs at Low here.");
    expect(render([])).toMatch(/<select[^>]*disabled[^>]*>.*Provider default/);
  });

  it("uses the configured server address even for local presets and custom profiles", () => {
    const settings = {...DEFAULT_SETTINGS, cleanupProvider:"local-llm", meetingLlmProvider:"custom_lab"};
    const lab = {...server, id:"custom_lab", builtin:false, name:"Lab", baseUrl:"https://localhost.example.org"};
    const first = settingsSummary(settings, DEFAULT_CORE_SETTINGS, [], [server, lab], null);
    expect(first.cleanup.local).toBe(true);
    expect(first.meeting.local).toBe(false);
    expect(first.meeting.name).toBe("Lab");
    const moved = settingsSummary(settings, DEFAULT_CORE_SETTINGS, [], [
      {...server,baseUrl: lab.baseUrl}, {...lab,baseUrl: "http://127.0.0.1:1234/v1"},
    ], null);
    expect(moved.cleanup.local).toBe(false);
    expect(moved.meeting.local).toBe(true);
  });

  it("distinguishes remote dictation, independent meeting speech and a signed-in agent", () => {
    const settings = {...DEFAULT_SETTINGS, selectedBackend:"remote" as const, meetingResolvedModel:"whisper-base"};
    const core = {...DEFAULT_CORE_SETTINGS, meeting_language:"de", meeting_agent_core:"codex", meeting_agent_models:{codex:"Example"}};
    const first = settingsSummary(settings, core, [], [], "Office");
    expect(first.voice).toBe("Remote · Office");
    expect(first.meetingVoice).toBe("whisper-base · German");
    expect(first.meeting.detail).toBe("Codex · Example");
    const second = settingsSummary(settings, {...core, meeting_speech_separate:true,
      meeting_asr_source:"remote", meeting_agent_core:"none"}, [], [], "Office");
    expect(second.meetingVoice).toBe("Office · German");
    expect(second.meeting.detail).toContain("Off");
  });

  it("keeps secrets out of the endpoint editor", () => {
    const html = renderToStaticMarkup(<TextEndpointEditor provider="openai" add close={() => {}} onChange={() => {}} />);
    expect(html).toContain("API key variable");
    expect(html).toContain("Responses");
    expect(html).toContain("Chat Completions");
    expect(html).not.toContain('type="password"');
  });
});
