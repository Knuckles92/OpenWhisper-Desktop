// Browser-only examples for the small preview inventory. The desktop uses
// ow-core's pinned catalog and resolves each link by model ID and kind.
import type { AppSettings, ComponentInfo, CoreSettings, DownloadProfile, SpeechModelInfo } from "./ipc";

export function previewProfiles(models: SpeechModelInfo[], components: ComponentInfo[], settings: AppSettings, core: CoreSettings) {
  const dictation = settings.selectedBackend === "remote" ? "" : settings.selectedModelId;
  const meeting = core.meeting_speech_separate
    ? (core.meeting_asr_source === "remote" ? "" : core.meeting_asr_model || dictation)
    : dictation;
  const profiles: DownloadProfile[] = [];
  for (const m of models) {
    if (m.backend === "openai_api" || m.backend === "remote") continue;
    const custom = m.id.startsWith("custom-");
    const unified = m.id === "parakeet-unified-en";
    const oruk = m.id.startsWith("orukeet");
    const repo = unified ? "handy-computer/parakeet-unified-en-0.6b-gguf" :
      oruk ? "oruk/orukeet" : "nvidia/parakeet-tdt-0.6b-v3";
    const source = "https://huggingface.co/" + repo;
    profiles.push({
      id: m.id, tags: m.languages, description: m.description,
      usage: [m.id === dictation && "Dictation", m.id === meeting && "Meetings"].filter(Boolean).join(" · "),
      notice: custom ? "Only load files from publishers you trust." : "",
      facts: custom ? [["Origin", "Local file"], ["Local format", "GGUF"]] : [
        ["Origin", m.name], ["Repository", repo], ["Maintainer", repo.split("/")[0]],
        ["Engine", unified ? "Parakeet Unified" : "Parakeet"], ["Family", m.family],
        ["Languages", m.languages], ["Tasks", "Speech transcription and meetings"],
        ["Parameters", unified ? "618 million" : oruk ? "627 million" : "600 million"],
        ["Published speed", "Test on your hardware"], ["Memory guidance", "Allow space for decoding and weights."],
        ["Download size", m.sizeMb + " MB"], ["Local format", "GGUF Q8"],
        ["License", unified ? "NVIDIA Open Model License" : oruk ? "CC-BY-SA-4.0" : "CC-BY-4.0"],
        ["Download host", "huggingface.co"], ["Version", "Preview"], ["Download checks", "File size and SHA-256"],
      ],
      bestFor: "Local dictation and meetings",
      tradeoffs: [unified ? "English speech only." : "A compatible speech runtime is required."],
      sourceNote: "Preview data. The desktop uses pinned model releases.",
      links: custom ? [] : [
        {kind: "repository", label:"Hugging Face", url:source},
        {kind: "origin", label:"Original", url:source},
        {kind: "license", label:"License", url:source+"#license"},
      ],
    });
  }
  for (const c of components.filter(c => c.kind !== "model")) {
    const vad = c.kind === "vad";
    const source = vad ? "https://github.com/snakers4/silero-vad" : "https://github.com/NVIDIA/NeMo-Speech.cpp";
    profiles.push({
      id:c.id, tags: c.kind, usage:"", description:c.detail, notice:"",
      facts:[["Origin",c.name],["Source", "Pinned release " + c.version], ["Maintainer", vad ? "Silero" : "NVIDIA"],
        ["Requires", c.id.includes("cuda") ? "Compatible NVIDIA GPU" : "CPU"],
        ["Payload",c.name],["Download size","Preview"],["Install size", (c.sizeBytes/1e6).toFixed(1)+" MB"],
        ["Local format",vad ? "ONNX" : "Native libraries"],["License",vad ? "MIT" : "Apache-2.0"]],
      bestFor:vad ? "Detecting speech" : "Parakeet and Nemotron",
      tradeoffs:["Speech models download separately."],sourceNote:"Preview data. The desktop verifies archives before extraction.",
      links:[{kind:"repository",label:"Releases",url:source+"/releases"},{kind:"origin",label:"Project",url:source}],
    });
  }
  return profiles;
}
