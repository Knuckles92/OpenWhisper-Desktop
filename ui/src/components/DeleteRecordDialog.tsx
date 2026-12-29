import { useState } from "react";
import { getCoreSettings, patchCoreSettings, type MeetingSummary, type HistoryEntry } from "../lib/ipc";
import { Modal } from "./Modal";

type RecordItem = MeetingSummary | HistoryEntry;

function preference(item: RecordItem) {
  if (item.storedOn || item.alsoOn || item.originDeviceId || item.originDeviceName) return;
  if ("source" in item && item.source === "failed_recording") return;
  return "startedAt" in item ? "confirm_meeting_delete" : "confirm_history_entry_delete";
}

/** Check at the time of the click, including changes saved in another window. */
export async function confirmDeletion(item: RecordItem): Promise<boolean> {
  const key = preference(item);
  if (!key) return true;
  try {
    return (await getCoreSettings())[key] !== false;
  } catch {
    return true;
  }
}

export function DeleteRecordDialog({ item, onCancel, onDelete, onWarning }: {
  item: RecordItem;
  onCancel: () => void;
  onDelete: (audio: boolean) => void;
  onWarning: (text: string) => void;
}) {
  const meeting = "startedAt" in item;
  const retry = !meeting && item.source === "failed_recording";
  const [audio, setAudio] = useState(retry);
  const [remember, setRemember] = useState(false);
  const key = preference(item);
  const title = item.storedOn ? `Delete from ${item.storedOn.host}?` : meeting ? "Delete meeting?" : "Delete this record?";
  const message = item.storedOn
    ? `This permanently removes the record and its recordings from ${item.storedOn.host}.`
    : item.originDeviceId
    ? `This removes the record and files kept here for ${item.originDeviceName || "another computer"}. That computer will lose access to this copy.`
    : item.alsoOn
    ? `This removes only the copy on this computer. The copy on ${item.alsoOn.host} stays there.`
    : meeting ? "This removes the local transcript, notes and insights." : "This removes the local History entry.";

  return <Modal open title={title} onClose={onCancel} footer={
    <div className="ow-row" style={{ gap: 8 }}>
      <button type="button" className="ow-btn ow-btn--neutral" autoFocus onClick={onCancel}>Cancel</button>
      <button type="button" className="ow-btn ow-btn--danger" onClick={() => {
        if (key && remember) void patchCoreSettings({ [key]: false })
          .catch(() => onWarning("Could not save the confirmation preference."));
        onDelete(audio);
      }}>Delete</button>
    </div>
  }>
    <strong>{item.title}</strong>
    <p className="ow-muted">{message} This cannot be undone.</p>
    {!item.storedOn && !item.originDeviceId &&
      (meeting ? item.hasAudio !== false || item.hasRecordingFolder : item.audioPath) &&
      <label className="ow-row" style={{ gap: 8 }}>
        <input type="checkbox" checked={audio} onChange={e => setAudio(e.target.checked)} />
        {meeting ? "Also delete the saved meeting recordings and captures" : "Also delete the saved recording if no other entry uses it"}
      </label>}
    {retry && audio && <p>This may be your only copy. You won’t be able to retry the recording.</p>}
    {key && <label className="ow-row" style={{ gap: 8, marginTop: 10 }}>
      <input type="checkbox" checked={remember} onChange={e => setRemember(e.target.checked)} />
      Don’t ask me again for local {meeting ? "meetings" : "History entries"}. Keep future recordings.
    </label>}
  </Modal>;
}
