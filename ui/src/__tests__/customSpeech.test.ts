import { expect, it } from "vitest";
import {
  discoverSpeechModels, dismissSpeechModels, forgetCustomSpeechModel, inspectCustomSpeechModel,
  getRuntimeStatus, listCustomSpeechModels, listSpeechModels, registerCustomSpeechModel,
  downloadHubSpeechModel, listHubSpeechModels, resetSettings, updateSettings,
} from "../lib/ipc";
import { previewUnavailableReason } from "../lib/speechEngines";

it("applies a custom file's language presets and preview opt-out even with stale runtime data", async () => {
  const key = await registerCustomSpeechModel({
    path: "/local/Multilingual.gguf", label: "Private model", key: "",
    backend: "parakeet_unified", multilingual: true, streaming: false,
  });
  try {
    const settings = await updateSettings({
      selectedBackend: "parakeet_unified", selectedModelId: key, streamingEnabled: true, echoCancellation: false,
    });
    expect(settings.languageOptions).toEqual(["en", "ru", "es", "fr", "pt", "zh"]);
    const models = await listSpeechModels();
    const runtime = await getRuntimeStatus();
    expect(runtime.loadedModelId).toBe(key);
    expect(runtime.livePreviewSupported).toBe(false);
    expect(previewUnavailableReason(settings, models, {...runtime, livePreviewSupported:true})).toMatch(/disabled for Private model/);
    expect(settings.streamingEnabled).toBe(true);
  } finally {
    await resetSettings();
    await forgetCustomSpeechModel(key);
  }
});

it("reviews a compatible hub file before registration and blocks both network steps when offline", async () => {
  try {
    await updateSettings({hfAccessPolicy:"ask"});
    await expect(listHubSpeechModels("owner/repo", "gguf", false)).rejects.toThrow(/Confirm/);
    const [choice] = await listHubSpeechModels("owner/repo", "gguf", true);
    expect(choice.filename).toBe("gguf/Whisper tiny.gguf");
    await expect(downloadHubSpeechModel(choice, false)).rejects.toThrow(/Confirm/);
    const model = await downloadHubSpeechModel(choice, true);
    expect(model.backend).toBe("local_whisper");
    expect((await listCustomSpeechModels()).some(item => item.path === model.path)).toBe(false);
    await updateSettings({hfAccessPolicy:"offline"});
    await expect(listHubSpeechModels("owner/repo", "", true)).rejects.toThrow(/offline/);
    await expect(downloadHubSpeechModel(choice, true)).rejects.toThrow(/offline/);
  } finally {
    await resetSettings();
  }
});

it("keeps dismissed models available in manual scans and edits a local model by file", async () => {
  const path = "/local/Local Parakeet.gguf";
  await expect(inspectCustomSpeechModel("/local/invalid.wav")).rejects.toThrow(/gguf/);
  await dismissSpeechModels([path]);
  expect(await discoverSpeechModels("/local", true)).toEqual([]);
  expect((await discoverSpeechModels("/local", false))[0].path).toBe(path);
  const model = { path, label: "Private", key: "", backend: "parakeet" as const };
  const key = await registerCustomSpeechModel(model);
  expect(await registerCustomSpeechModel({...model, label: "Edited"})).toBe(key);
  expect((await listSpeechModels()).find(item => item.id === key)?.name).toBe("Edited");
  expect(await discoverSpeechModels("/local", false)).toEqual([]);
  await forgetCustomSpeechModel(key);
  expect((await listCustomSpeechModels()).find(item => item.key === key)).toBeUndefined();
  expect(await discoverSpeechModels("/local", false)).toHaveLength(1);
});
