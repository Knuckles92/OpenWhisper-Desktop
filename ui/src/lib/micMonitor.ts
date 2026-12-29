import { isTauriRuntime, startMicTest, stopMicTest, subscribeEvent } from "./ipc";
import { sampleVoiceLevel, levelToHeight } from "../overlays/loudness";

interface Monitor {
  deviceId?: string | null;
  started: (name: string) => void;
  level: (height: number, rms: number) => void;
  failed: (error: unknown) => void;
}

// Both Settings meters share a single native stream. A late start on the
// previous page must finish and close before the following page opens it.
let operations = Promise.resolve();

export function monitorMicrophone({ deviceId, started, level, failed }: Monitor) {
  let active = true;
  let opened = false;
  let off: (() => void) | undefined;
  let sample: number | undefined;
  operations = operations.then(async () => {
    if (!active) return;
    off = await subscribeEvent("audio:level", ev => {
      if (active && ev.source === "mic_test") level(ev.level, ev.rms ?? 0);
    });
    if (!active) return;
    const result = await startMicTest(deviceId);
    opened = result.active;
    if (!active) return;
    if (!opened) throw new Error("The microphone is unavailable.");
    started(result.deviceName);
    if (!isTauriRuntime()) {
      sample = window.setInterval(() => {
        const value = sampleVoiceLevel(performance.now() / 1000, 4.9);
        level(levelToHeight(value), value);
      }, 33);
    }
  }).catch(error => {
    if (active) failed(error);
  });

  return () => {
    active = false;
    if (sample !== undefined) window.clearInterval(sample);
    operations = operations.then(async () => {
      off?.();
      if (opened) await stopMicTest();
    }).catch(error => console.warn("Could not release the microphone test", error));
  };
}
