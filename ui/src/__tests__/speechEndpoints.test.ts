import { afterEach, expect, it } from "vitest";
import { uploadPasses } from "../lib/speechEngines";
import {
  deleteApiKey, listApiKeyStatus, listSpeechServerModels, recordingDestination, resetSettings, setApiKey,
  speechEndpointChoices, updateSettings,
} from "../lib/ipc";

afterEach(async () => { await resetSettings(); });

it("estimates five-minute inline uploads per service and model", () => {
  const settings = { selectedBackend: "openai_api", speechEndpointId: "openai", selectedModelId: "gpt-6.3-astra" } as const;
  expect(uploadPasses(settings, 300)).toBe(1);
  expect(uploadPasses(settings, 301)).toBe(2);
  expect(uploadPasses({ ...settings, speechEndpointId: "gemini", selectedModelId: "gemini-transcribe-1" }, 601)).toBe(3);
  expect(uploadPasses({ ...settings, speechEndpointId: "custom" }, 601)).toBe(1);
  expect(uploadPasses({ ...settings, selectedBackend: "remote" }, 601)).toBe(0);
});

it("restores the last model for each speech service", async () => {
  const choices = await speechEndpointChoices();
  expect(choices.map(ep => ep.id)).toEqual([
    "openai", "groq", "assemblyai", "cohere", "gemini", "speaches", "localai", "vllm", "whisper_cpp", "custom",
  ]);
  await updateSettings({ selectedBackend: "openai_api", speechEndpointId: "gemini" });
  await updateSettings({ selectedModelId: "gemini-transcribe-1" });
  await updateSettings({ speechEndpointId: "openai", selectedModelId: "gpt-6.3-astra" });
  expect((await updateSettings({ speechEndpointId: "gemini" })).selectedModelId).toBe("gemini-transcribe-1");
  expect((await recordingDestination()).speechDestination).toContain("Google Gemini");
  await updateSettings({ selectedBackend: "parakeet_unified" });
  expect((await recordingDestination()).speechDestination).toBeNull();
  expect((await updateSettings({ selectedBackend: "openai_api" })).selectedModelId).toBe("gemini-transcribe-1");
});

it("requires a URL and remembers an optional variable name for a custom server", async () => {
  await updateSettings({ selectedBackend: "openai_api" });
  await expect(updateSettings({ speechEndpointId: "custom" })).rejects.toThrow(/URL/);
  const server = { id: "custom", model: "my-asr", baseUrl: "http://localhost:8000/v1", apiKeyEnv: "LOCAL_KEY" };
  const settings = await updateSettings({ speechEndpointId: "custom", speechServer: server });
  expect(settings.speechDestination).toContain("localhost:8000");
  const choice = async () => (await speechEndpointChoices()).find(ep => ep.id === "custom")!;
  expect(await choice()).toMatchObject(server);
  const account = (await choice()).credentialProvider!;
  expect(account).toMatch(/^speech_server_/);
  await expect(listSpeechServerModels("custom")).rejects.toThrow("LOCAL_KEY");
  await setApiKey(account, "fake-speech-secret");
  expect(await listSpeechServerModels("custom")).toContain("my-asr");
  expect(JSON.stringify(await listApiKeyStatus())).not.toContain("fake-speech-secret");
  await updateSettings({ speechServer: { ...server, model: "other" } });
  expect((await choice()).credentialProvider).toBe(account);
  await updateSettings({ speechServer: { ...server, baseUrl: "http://localhost:8000/v2" } });
  expect((await choice()).credentialProvider).not.toBe(account);
  expect((await listApiKeyStatus()).find(s => s.provider === account)).toBeUndefined();
  await expect(setApiKey(account, "old")).rejects.toThrow(/changed/);
  await expect(deleteApiKey(account)).rejects.toThrow(/changed/);
  await updateSettings({ speechServer: server });
  expect((await listApiKeyStatus()).find(s => s.provider === account)?.configured).toBe(true);
  await deleteApiKey(account);
  await expect(listSpeechServerModels("custom")).rejects.toThrow("LOCAL_KEY");
});
