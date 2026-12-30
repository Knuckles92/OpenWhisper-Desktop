import { createContext, useEffect, useState } from "react";
import {
  getModeRecordings,
  subscribeEvent,
  type ModeRecording,
  type ModeRecordings,
} from "../lib/ipc";

export const MeetingClock = createContext<ModeRecording | null>(null);
export const OtherRecording = createContext<"dictation" | "walkthrough" | null>(null);

// The rail and the meeting page share one clock even when the page is unmounted.
// Anchor it to capture time instead of counting timer callbacks while the window sleeps.
export function useModeRecordings() {
  const [recordings, setRecordings] = useState<ModeRecordings>({ meeting: null, walkthrough: null });
  useEffect(() => {
    let mounted = true;
    let revision = 0;
    let timer: number | undefined;
    const refresh = async () => {
      if (!mounted || document.hidden) return;
      const ticket = ++revision;
      const next = await getModeRecordings().catch(() => null);
      if (!mounted || !next || ticket !== revision) return;
      window.clearInterval(timer);
      const meeting = next.meeting;
      setRecordings(next);
      if (meeting && !meeting.paused) {
        const start = performance.now();
        timer = window.setInterval(() => {
          const elapsedSec = meeting.elapsedSec + Math.floor((performance.now() - start) / 1000);
          setRecordings({ ...next, meeting: { ...meeting, elapsedSec } });
        }, 1000);
      }
    };
    // Read current state after subscribing so a late event about an older meeting
    // or finishing a background report cannot clear a newer recording.
    const listeners = Promise.all([
      subscribeEvent("meeting:updated", refresh),
      subscribeEvent("walkthrough:updated", refresh),
      subscribeEvent("walkthrough:removed", refresh),
    ]);
    void listeners.then(refresh);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      mounted = false;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
      void listeners.then(stops => stops.forEach(stop => stop()));
    };
  }, []);
  return recordings;
}
