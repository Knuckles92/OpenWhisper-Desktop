import { describe, expect, it } from "vitest";
import { setupAction } from "../pages/MeetingSetup";
import type { MeetingCheckResult, MeetingSetupModels } from "../lib/ipc";

const models: MeetingSetupModels = {
  speech: "Parakeet", remote: false, ready: true, speechError: null, missing: [],
  speakers: null, remoteSpeakers: null,
};
const audio: MeetingCheckResult = {
  microphone: "detected", microphoneName: "Mic", systemAudio: "detected",
};

describe("First meeting setup", () => {
  it("requires the file inspection and an audio check before enabling start", () => {
    expect(setupAction(null, audio, true)).toBeNull();
    expect(setupAction(models, null, true)).toBeNull();
    expect(setupAction(models, audio, false)).toEqual({ label: "Done", complete: true, captureOnly: false });
  });

  it("does not certify future system audio after checking only the microphone", () => {
    expect(setupAction(models, { ...audio, systemAudio: "disabled" }, true))
      .toEqual({ label: "Start Meeting", complete: false, captureOnly: false });
  });

  it("offers a provisional start only from a request to record", () => {
    const quiet = { ...audio, microphone: "quiet" } as const;
    expect(setupAction(models, quiet, false)).toBeNull();
    expect(setupAction(models, quiet, true)).toMatchObject({ label: "Start with unverified audio", complete: false });
    expect(setupAction({ ...models, ready: false, remoteSpeakers: false }, audio, true))
      .toEqual({ label: "Start with basic speaker labels", complete: false, captureOnly: false });
  });

  it("reserves audio-only capture for missing local speech files", () => {
    const missing = [{ id: "parakeet-v3", name: "Parakeet", kind: "model", status: "missing",
      version: "", sizeBytes: 1024, restartRequired: false, detail: "" }];
    const local = { ...models, ready: false, missing };
    expect(setupAction(local, audio, true)).toMatchObject({ complete: false, captureOnly: true });
    expect(setupAction({ ...local, remote: true }, audio, true)).toBeNull();
    expect(setupAction({ ...local, speechError: "Pair again" }, audio, true)).toBeNull();
  });
});
