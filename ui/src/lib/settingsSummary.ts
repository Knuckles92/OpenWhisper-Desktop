import { formatLanguageLabel } from "./dictationLanguages";
import type { AppSettings, CoreSettings, SpeechModelInfo, TextEndpoint } from "./ipc";

const names: Record<string, string> = {
  openai: "OpenAI", anthropic: "Anthropic", google: "Google Gemini", groq: "Groq",
  openrouter: "OpenRouter", opencode_zen: "OpenCode Zen", opencode_go: "OpenCode Go",
  claude_code: "Claude Code", codex: "Codex", opencode_cli: "OpenCode", typesafe: "TypeSafe",
  remote_host: "Paired computer", text_model: "Text model", none: "Off · pulses & MCP",
  external_mcp: "External MCP agent", installed_agent: "Installed agent", "installed-agent": "Installed agent",
};
const aliases: Record<string, string> = { local: "ollama", "local-llm": "ollama", lmstudio: "lm_studio" };
const label = (id: string) => Object.hasOwn(names, id) ? names[id] : id;

// Match the desktop profile's loopback check. A local server preset can be
// pointed at a different machine. Its name alone cannot establish locality.
function loopback(endpoint?: TextEndpoint) {
  if (!endpoint) return false;
  try {
    return ["127.0.0.1", "localhost", "[::1]"].includes(new URL(endpoint.baseUrl).hostname);
  } catch { return false; }
}

export function settingsSummary(settings: AppSettings, core: CoreSettings, models: SpeechModelInfo[],
  endpoints: TextEndpoint[], paired: string | null | undefined) {
  const speechName = (key: string) => models.find(model => model.id === key)?.name || key;
  const voice = settings.selectedBackend === "remote" ? "Remote · " + (paired || "not paired") :
    settings.selectedBackend === "openai_api" ? settings.speechServiceName + " · " + settings.selectedModelId :
    speechName(settings.selectedModelId);

  const remote = core.meeting_speech_separate && core.meeting_asr_source === "remote";
  const meetingId = (core.meeting_speech_separate && core.meeting_asr_model) ||
    settings.meetingResolvedModel || settings.selectedModelId;
  const meetingVoice = (remote ? paired || "Remote computer" : speechName(meetingId)) +
    " · " + formatLanguageLabel(core.meeting_language);

  function text(id: string, model: string) {
    const key = Object.hasOwn(aliases, id) ? aliases[id] : id;
    const endpoint = endpoints.find(ep => ep.id === key);
    const name = endpoint?.name || (key === "remote_host" && paired) || label(key);
    return { name, local: loopback(endpoint), detail: name + " · " + (model || "default model") };
  }
  const runner = settings.cleanupProvider;
  const cleanup = text(runner.startsWith("installed-agent:") ? runner.slice("installed-agent:".length) :
    ["installed_agent", "installed-agent"].includes(runner) ? settings.cleanupInstalledAgentId || runner : runner,
    settings.cleanupModel);

  const agent = core.meeting_agent_core;
  const meeting = ["none", "external_mcp", "remote_host"].includes(agent)
    ? {name: label(agent), local: false, detail: agent === "remote_host" && paired ? paired : label(agent)}
    : ["claude_code", "codex", "opencode_cli"].includes(agent)
      ? text(agent, core.meeting_agent_models[agent])
      : text(settings.meetingLlmProvider, settings.meetingLlmModel);

  const after = [core.meeting_end_report && "Report", core.meeting_end_polish && "Polish",
    core.meeting_end_redecode && "Re-decode"].filter(Boolean).join(" · ") || "Off";
  const fast = core.typesafe_enabled ? label(core.typesafe_provider) : "Off";
  return { voice, meetingVoice, remote, cleanup, meeting, after, fast };
}
