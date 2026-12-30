import type { AppSettings, HostModel, RuntimeStatus, SpeechBackendId, SpeechModelInfo } from "./ipc";

/** Engines that run on this computer, in the order pickers show them. */
export const LOCAL_ENGINES: ReadonlyArray<{ id: SpeechBackendId; label: string }> = [
  { id: "parakeet", label: "Parakeet" },
  { id: "parakeet_unified", label: "Parakeet Unified" },
  { id: "local_whisper", label: "Whisper" },
  { id: "cohere_transcribe", label: "Cohere Transcribe" },
  { id: "qwen_asr", label: "Qwen3-ASR" },
  { id: "nemotron", label: "Nemotron" },
  { id: "moonshine", label: "Moonshine" },
];

export function isLocalBackend(backend: string): boolean {
  return LOCAL_ENGINES.some((e) => e.id === backend);
}

/** Preview estimate before the speech worker picks a quiet cut point. */
export function uploadPasses(settings: Pick<AppSettings, "selectedBackend" | "selectedModelId" | "speechEndpointId">, seconds?: number): number {
  if (settings.selectedBackend !== "openai_api" || !seconds || seconds <= 0) return 0;
  if (settings.speechEndpointId === "gemini" ||
      (settings.speechEndpointId === "openai" && settings.selectedModelId === "gpt-6.3-astra")) {
    return Math.ceil(seconds / 300);
  }
  const first = (23 * 1024 * 1024 - 44) / 32000;
  return seconds <= first ? 1 : 1 + Math.ceil((seconds - first) / (first - 2));
}

/** Parakeet and Nemotron run on NeMo-Speech.cpp; the rest on transcribe.cpp. */
export function usesTranscribeCpp(backend: string): boolean {
  return isLocalBackend(backend) && backend !== "parakeet" && backend !== "nemotron";
}

/** Keep an existing preference while the selected engine cannot show interim words. */
export function previewUnavailableReason(
  settings: Pick<AppSettings, "selectedBackend" | "selectedModelId" | "echoCancellation">,
  models: readonly SpeechModelInfo[],
  runtime: RuntimeStatus | null,
): string {
  if (settings.echoCancellation) return "Paused while Echo cancel is on.";
  if (settings.selectedBackend === "openai_api") return "Live preview needs a local or paired speech engine.";
  const remote = settings.selectedBackend === "remote";
  const active = runtime?.ready && runtime.backend === settings.selectedBackend &&
    (remote || runtime.loadedModelId === settings.selectedModelId) ? runtime : null;
  const model = models.find((m) => m.id === (remote ? active?.loadedModelId : settings.selectedModelId));
  if (!remote && model?.id.startsWith("custom-") && !model.streamingSupported) {
    return `Live preview is disabled for ${model.name}. You can edit this model in Downloads.`;
  }
  if (active?.livePreviewSupported ?? model?.streamingSupported ?? true) return "";
  const name = model?.name || active?.loadedModelName || "this model";
  const faster = model && models.find((m) => m.backend === model.backend && m.streamingSupported);
  return faster
    ? `Live preview needs a faster model than ${name}, such as ${faster.name}.`
    : `Live preview is unavailable for ${name}.`;
}

// Shared by Quick Record and Settings, including legacy Python engines.
const families: Record<string, string> = { parakeet: "Parakeet", parakeet_unified: "Parakeet", local_whisper: "Whisper",
  cohere_transcribe: "Cohere Transcribe", qwen_asr: "Qwen3-ASR", nemotron: "Nemotron", parakeet_mlx: "Parakeet", moonshine: "Moonshine" };
const devices: Record<string, string> = {auto:"Auto", cpu:"CPU", cuda:"GPU", vulkan:"Vulkan", gpu:"GPU", metal:"Apple GPU", mps:"Apple GPU"};
export const deviceName = (id: string) => devices[id.toLowerCase()] ?? (id || "Device unknown");

/** The host reports installed NVIDIA hardware even when it is running on the CPU. */
export function remoteHardware(device = "", computeType = "", gpuName = "", memoryMib = 0) {
  const precision = computeType === "float16" ? "FP16" : computeType === "float32" ? "FP32" : computeType;
  const compute = [device.toUpperCase(), precision].filter(Boolean).join(" · ");
  const gpu = device.toLowerCase() === "cuda" ? gpuName : "";
  const memory = gpu && memoryMib > 0 ? Number((memoryMib / 1024).toPrecision(6)) + " GB" : "";
  return { compute, gpu, memory };
}
export const familyName = (m: Pick<HostModel, "family">) => families[m.family] ?? m.family;
