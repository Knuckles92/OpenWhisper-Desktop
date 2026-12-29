import { useCallback, useEffect, useState } from "react";
import {
  deletePairedRecord, getMeetingDetail, getPairedMeeting, listPairedRecords, subscribeEvent,
  type HistoryEntry, type MeetingDetail, type MeetingSummary, type PairedKind, type PairedRecordList, type RecordLocation,
} from "./ipc";

type Card = HistoryEntry | MeetingSummary;
type Location = RecordLocation & { originDeviceName?: string };

export function locationLabel(item: Location) {
  if (item.storedOn) return `On ${item.storedOn.host}`;
  if (item.alsoOn) return `Also on ${item.alsoOn.host}`;
  return item.originDeviceName ? `From ${item.originDeviceName}` : "";
}

export function recordKey(item: Pick<Card, "id" | "storedOn">) {
  return item.storedOn ? `${item.storedOn.scope}:${item.id}` : item.id;
}

function timestamp(item: Card) {
  return Date.parse("startedAt" in item ? item.startedAt : item.createdAt);
}

// An incoming copy from another computer is never a duplicate of our copy.
// Retain the local fields and reference when we have both.
export function mergeCopies<T extends Card>(local: T[], remote: T[], list: PairedRecordList | null): T[] {
  if (!list || !remote.length) return local;
  const items = local.slice();
  const own = new Map<string, number>();
  local.forEach((row, index) => {
    if (!row.originDeviceId && !row.originDeviceName) own.set(row.id, index);
  });
  const audio = new Set(list.recordings);
  for (const row of remote) {
    const copy = { host: list.host, scope: list.scope, hasAudio: audio.has(row.id) };
    const at = own.get(row.id);
    if (at !== undefined) items[at] = { ...items[at], alsoOn: copy };
    else items.push({ ...row, storedOn: copy });
  }
  return items.sort((a,b) => timestamp(b) - timestamp(a));
}

export async function openMeeting(item: Pick<MeetingSummary, "id" | "storedOn" | "alsoOn">): Promise<MeetingDetail | null> {
  if (item.storedOn) {
    const { detail, hasAudio, hasScreenshots, editableId } = await getPairedMeeting(item.storedOn.scope, item.id);
    return { ...detail, storedOn: { ...item.storedOn, hasAudio, hasScreenshots, editableId } };
  }
  const local = await getMeetingDetail(item.id);
  return local && { ...local, alsoOn: item.alsoOn };
}

const updated = new EventTarget();

export async function removePairedCopy(item: Card) {
  if (!item.storedOn) throw new Error("No paired copy selected.");
  const ok = await deletePairedRecord(item.storedOn.scope, "startedAt" in item ? "meeting" : "dictation", item.id);
  updated.dispatchEvent(new Event("change"));
  if (!ok) throw new Error("The copy is no longer on " + item.storedOn.host + ".");
}

// Keep a slow host off the local rendering path. Never poll during recording or
// send search text to another computer as the user types.
export function usePairedRecords(kind: PairedKind | null, limit: number, refreshToken?: number) {
  const [version, bump] = useState(0);
  const refresh = useCallback(() => bump(n => n + 1), []);
  const [list, setList] = useState<PairedRecordList | null>(null);
  const [notice, setNotice] = useState("");
  useEffect(() => {
    setNotice("");
    setList(null);
    if (!kind) return;
    let active = true;
    const pending = window.setTimeout(() => setNotice("Checking paired computer…"), 400);
    void listPairedRecords(kind, limit).then((rows) => {
      if (active) { setList(rows); setNotice(""); }
    }).catch((err) => {
      if (active) setNotice(String(err));
    }).finally(() => window.clearTimeout(pending));
    const stop = subscribeEvent("remote:status_changed", refresh);
    updated.addEventListener("change", refresh);
    return () => {
      active = false;
      window.clearTimeout(pending);
      updated.removeEventListener("change", refresh);
      void stop.then(unlisten => unlisten());
    };
  }, [kind, version, limit, refreshToken, refresh]);
  return { list, notice, refresh };
}
