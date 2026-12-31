import type { AppSettings, ComponentInfo, HuggingFaceAccessPolicy } from "./ipc";
import { isUsableComponent } from "./modelDownloads";
import { usesTranscribeCpp } from "./speechEngines";

export interface SpeechDownloadPlan {
  model: ComponentInfo;
  runtime?: ComponentInfo;
  gpu?: ComponentInfo;
  problem?: string;
}

export function speechDownloadPlan(model: ComponentInfo, catalog: ComponentInfo[], settings: AppSettings): SpeechDownloadPlan {
  // The native inventory resolves the device per backend, including models
  // that aren't selected. Older catalogs and the browser use the active device.
  const selected = settings.selectedModelId === model.id;
  const device = selected ? settings.computeDevice : "auto";
  const existing = catalog.find(c => c.id.startsWith("asr-nvidia-") && isUsableComponent(c));
  const fallback = selected && usesTranscribeCpp(settings.selectedBackend) ? "asr-transcribe"
    : device === "auto" ? existing?.id ?? "asr-nvidia-cpu" : "asr-nvidia-" + device;
  const id = model.runtimeId ?? fallback;
  const runtime = catalog.find(c => c.id === id || c.id === id.replace("asr-nvidia-", "nemo-speech-"));
  if (!runtime || runtime.status === "unavailable") return {model, problem:"Unavailable on this platform — " + id};
  if (runtime.restartRequired) return {model, problem:"Restart RustyWhisper to finish changing " + runtime.name};
  if (isUsableComponent(runtime)) return {model};
  const gpu = device === "auto" && id === "asr-nvidia-cpu" && model.gpuName
    ? catalog.find(c => c.id === model.gpuRuntime && c.status === "available" && !c.restartRequired)
    : undefined;
  if (runtime.downloading || gpu?.downloading) return {model, problem:"A speech runtime is downloading."};
  return {model, runtime, gpu};
}

export type ModelDecision = "once" | "always";

export function modelApproval(model: ComponentInfo, policy: HuggingFaceAccessPolicy, decision: ModelDecision) {
  if (model.kind !== "model" || model.hfOffline || model.downloading || isUsableComponent(model) ||
      model.restartRequired || model.status === "unavailable") return;
  if (policy === "offline" && decision !== "once") return;
  return {save: decision === "always" && policy === "ask",
    onceOfflineModel: policy === "offline" ? model.id : undefined};
}
