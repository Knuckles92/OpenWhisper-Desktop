import { shortcutLabel } from "../lib/format";
import {
  restyleDictation, type AppSettings, type CoreSettings, type HistorySourceKind,
  type MeetingSummary, type MeetingUpdatedEvent, type RecordingProfile,
} from "../lib/ipc";

export function meetingCapturesMic(status: MeetingSummary["status"] | undefined) {
  return status === "live" || status === "paused";
}

export function updateRecordingMeeting(current: string | null, event: MeetingUpdatedEvent) {
  if (!event.deleted && meetingCapturesMic(event.status)) return event.meetingId;
  if (current === event.meetingId && (event.deleted || event.status)) return null;
  return current;
}

export function meetingMicHint(mode: CoreSettings["meeting_quick_record"] | null) {
  if (mode === "shared") return "Shared · Your mic stays in the meeting recording.";
  if (mode === "private") return "Private · Mic excluded from the meeting recording. Mute your call separately.";
  return "Check meeting mic settings before dictating.";
}

export function quickRecordState(state: {
  live: boolean;
  uploading: boolean;
  walkthrough?: boolean;
  meeting: boolean;
  engineOpen: boolean;
  unsaved: boolean;
  files: boolean;
  result?: HistorySourceKind;
}) {
  // A dictated result temporarily covers staged files. Upload results belong to the queue.
  const canStart = !state.live && !state.uploading && !state.walkthrough;
  const locked = !canStart || state.meeting;
  const view = state.live ? "recording"
    : state.engineOpen ? "engine"
    : state.unsaved ? "recording"
    : state.result && state.result !== "upload" ? "transcript"
    : state.files ? "upload"
    : state.result ? "transcript" : "idle";
  return { canStart, locked, view };
}

/** Profile shortcuts always toggle, even when the normal recording key is held. */
export function stopHint(
  settings: Pick<AppSettings, "globalHotkeysEnabled" | "recordToggleHotkey" | "recordMode">,
  profile: RecordingProfile | null,
  handsFree = false,
) {
  if (!settings.globalHotkeysEnabled) return null;
  const key = handsFree ? settings.recordToggleHotkey : profile?.hotkey || settings.recordToggleHotkey;
  if (!key) return null;
  return {
    key: shortcutLabel(key),
    release: !handsFree && !profile?.hotkey && settings.recordMode === "hold",
  };
}

export function handsFreeHint(key?: string) {
  return key ? `Hands-free · press ${key} to stop` : "Hands-free";
}

/** Closing the result or replacing its words invalidates both late success and late errors. */
export function requestRestyle(
  entryId: string,
  profileId: string,
  done: (text: string) => void,
  failed: (message: string) => void,
) {
  let current = true;
  void restyleDictation(entryId, profileId).then(text => {
    if (!current) return;
    if (text.trim()) done(text);
    else failed("The AI returned nothing. Your words are unchanged.");
  }, error => {
    if (current) failed(String(error));
  });
  return () => { current = false; };
}
