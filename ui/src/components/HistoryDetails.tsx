import { Sparkles } from "lucide-react";
import { formatAudioDuration, formatBytes, formatShortDuration } from "../lib/format";
import type { HistoryEntry } from "../lib/ipc";

const levels: Record<string, string> = {
  light: "Light", medium: "Medium", high: "High", custom: "Custom", profile: "Profile",
};
const providers: Record<string, string> = {
  openai: "OpenAI", openrouter: "OpenRouter", anthropic: "Anthropic", gemini: "Gemini",
  ollama: "Ollama", claude_code: "Claude Code", codex: "Codex",
};

export function HistoryCleanupChip({ entry }: {
  entry: Pick<HistoryEntry, "version" | "details" | "cleanedUp">;
}) {
  if (entry.version === "original") {
    return <span className="ow-chip ow-chip--neutral" title="AI edit undone. This is what you said.">Original</span>;
  }
  const { cleanupLevel, cleanupProvider, cleanupModel } = entry.details ?? {};
  if (!entry.cleanedUp && !cleanupModel) return null;
  const level = cleanupLevel && levels[cleanupLevel.toLowerCase()];
  const provider = cleanupProvider && (providers[cleanupProvider.toLowerCase()] ?? cleanupProvider);
  const model = [provider, cleanupModel].filter(Boolean).join(" · ");
  const label = cleanupModel ? [level || provider, cleanupModel].filter(Boolean).join(" · ") : level || "AI cleaned";
  const title = cleanupModel
    ? "Transcript cleaned with " + model + (level ? " (" + level + ")" : "")
    : "Transcript was cleaned (model not recorded)";
  return (
    <span className="ow-chip ow-chip--purple ow-history-cleanup" title={title}>
      <Sparkles size={10} /><span>{label}</span>
    </span>
  );
}

export function HistoryRecordingDetails({ entry }: {
  entry: Pick<HistoryEntry, "durationMs" | "details" | "dictationStats">;
}) {
  const time = entry.details?.transcriptionMs ?? entry.dictationStats?.transcriptionMs;
  const size = entry.details?.fileSizeBytes ?? entry.dictationStats?.fileSizeBytes;
  return <>
    <dt>Audio duration</dt><dd>{formatAudioDuration(entry.durationMs / 1000)}</dd>
    {time != null && <><dt>Transcription time</dt><dd>{formatShortDuration(time)}</dd></>}
    {size != null && <><dt>File size</dt><dd>{formatBytes(size)}</dd></>}
  </>;
}
