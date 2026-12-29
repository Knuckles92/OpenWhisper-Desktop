import { describe, expect, it } from "vitest";
import { speechPackages } from "../components/SpeechSetup";
import { detectHotkeyConflict } from "../components/HotkeyCaptureInput";
import { DEFAULT_SETTINGS, type ComponentInfo } from "../lib/ipc";
import { shortcutLabel } from "../lib/format";
import { previewUnavailableReason } from "../lib/speechEngines";
import { getRuntimeStatus, listSpeechModels } from "../lib/ipc";

function component(id: string, status = "missing"): ComponentInfo {
  return {
    id, name: id, status, kind: id.startsWith("asr-") ? "runtime" : "model",
    sizeBytes: 123, version: "1", restartRequired: false, detail: "",
  };
}

describe("guided local speech setup", () => {
  const runtime = component("asr-transcribe");
  const model = component("parakeet-unified-en");
  const cpu = component("asr-nvidia-cpu");
  const vulkan = component("asr-nvidia-vulkan", "installed");
  const v3 = component("parakeet-v3");
  const catalog = [model, v3, cpu, vulkan, runtime];

  it("installs the Unified runtime before the model and skips installed packages", () => {
    expect(speechPackages(DEFAULT_SETTINGS, catalog)).toEqual([runtime, model]);
    expect(speechPackages(DEFAULT_SETTINGS, [{ ...runtime, status: "installed" }, model])).toEqual([model]);
  });

  it("reuses NeMo in auto mode and respects explicit CPU selection", () => {
    const settings = { ...DEFAULT_SETTINGS, selectedBackend: "parakeet" as const, selectedModelId: v3.id };
    expect(speechPackages(settings, catalog)).toEqual([v3]);
    expect(speechPackages({ ...settings, computeDevice: "cpu" }, catalog)).toEqual([cpu, v3]);
  });

  it("does not start partial installs for missing, unavailable or staged components", () => {
    expect(() => speechPackages(DEFAULT_SETTINGS, [runtime])).toThrow(/Unavailable/);
    expect(() => speechPackages(DEFAULT_SETTINGS, [model, { ...runtime, status: "unavailable" }])).toThrow(/Unavailable/);
    expect(() => speechPackages(DEFAULT_SETTINGS, [model, { ...runtime, restartRequired: true }])).toThrow(/Restart/);
  });
});

it("displays and compares stored keypad bindings like the shortcut editor", () => {
  expect(shortcutLabel("kp *")).toBe("Num *");
  expect(shortcutLabel("ctrl+shift+f12")).toBe("Ctrl+Shift+F12");
  expect(shortcutLabel("Ctrl+kp +")).toBe("Ctrl+Num +");
  expect(detectHotkeyConflict("Num *", [{ label: "Record", value: "kp *" }])).toContain("Record");
});

describe("live preview controls", () => {
  it("preserves the preference when echo cancellation or cloud speech pauses preview", () => {
    const local = { ...DEFAULT_SETTINGS, streamingEnabled: true, echoCancellation: false };
    expect(previewUnavailableReason(local, [], null)).toEqual("");
    expect(previewUnavailableReason({ ...local, echoCancellation: true }, [], null)).toMatch(/Echo cancel/);
    expect(previewUnavailableReason({ ...local, selectedBackend: "openai_api" }, [], null)).toMatch(/local or paired/);
    expect(local.streamingEnabled).toBe(true);
  });

  it("uses the loaded host model and suggests an available faster sibling", async () => {
    const [example] = await listSpeechModels();
    const slow = { ...example, id: "cohere-2", backend: "cohere_transcribe" as const,
      name: "Cohere Transcribe 2", streamingSupported: false };
    const nano = { ...slow, id: "cohere-nano", name: "Cohere Nano", streamingSupported: true };
    const runtime = { ...await getRuntimeStatus(), backend: "remote" as const,
      loadedModelId: slow.id, livePreviewSupported: false };
    const remote = { ...DEFAULT_SETTINGS, echoCancellation: false, selectedBackend: "remote" as const };
    expect(previewUnavailableReason(remote, [slow, nano], runtime)).toMatch(/Cohere Nano/);
    expect(previewUnavailableReason(remote, [slow, nano], null)).toEqual("");
    expect(previewUnavailableReason({ ...remote, selectedBackend: nano.backend, selectedModelId: nano.id },
      [slow, nano], runtime)).toEqual("");
  });
});
