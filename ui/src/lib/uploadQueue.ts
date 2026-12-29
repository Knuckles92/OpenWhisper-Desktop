import type { UploadFileInput, UploadJobStatus, UploadProgressEvent } from "./ipc";
import type { ReaderPage } from "./meetingReader";

export interface QueueItem extends UploadFileInput {
  localId: string;
  jobId?: string;
  durationSec?: number;
  channels?: number;
  sampleRate?: number;
  reading?: boolean;
  previewError?: string;
  probeMissing?: boolean;
  status: "staged" | UploadJobStatus;
  progress: number;
  transcript?: string;
  rawTranscript?: string;
  sourcePart?: string;
  cleanupApplied?: boolean;
  combined?: boolean;
  splitSizeMb?: number;
  splitChunks?: number | null;
  error?: string;
}

/** Native drops and pickers supply absolute paths. Browser files with the
 * same name can come from different folders, so keep each pathless file. */
export function newUploadFiles(existing: UploadFileInput[], inputs: UploadFileInput[], windows: boolean) {
  const key = (path: string) => windows ? path.replaceAll("/", "\\").toLowerCase() : path;
  const seen = new Set(existing.flatMap(item => item.filePath ? [key(item.filePath)] : []));
  return inputs.filter(item => {
    if (!item.filePath) return true;
    const path = key(item.filePath);
    if (seen.has(path)) return false;
    seen.add(path);
    return true;
  });
}

export function uploadActive(item: { status: QueueItem["status"] }) {
  return item.status === "queued" || item.status === "transcribing" || item.status === "canceling";
}

export function previewReady(queue: QueueItem[], decodeOnHost: boolean) {
  return queue.every(item => !item.reading && (!item.previewError || decodeOnHost));
}

/** A missing header tool does not prevent FFmpeg from decoding the recording. */
export function previewFailure(error: unknown): Pick<QueueItem, "previewError" | "probeMissing" | "reading"> {
  const message = error instanceof Error ? error.message : String(error);
  if (message === "FFprobe unavailable.") return {reading:false, probeMissing:true};
  return {reading:false, previewError:message || "Could not read audio."};
}

export function stopUploads(queue: QueueItem[]): QueueItem[] {
  return queue.map(item => uploadActive(item) ? { ...item, status: "canceling" } : item);
}

/** Sending a cancellation only requests Stop. The worker still owns the
 * route until its terminal notification or the batch IPC call returns. */
export function updateUpload(item: QueueItem, ev: UploadProgressEvent): QueueItem {
  if (item.jobId !== ev.jobId || !uploadActive(item)) return item;
  if (ev.status === "stopped") {
    return { ...item, status: ev.progress > 0 ? "stopped" : "staged", error: undefined, progress: 0 };
  }
  if (item.status === "canceling" && ev.status !== "completed") return item;
  return {
    ...item,
    status: ev.status,
    progress: ev.progress,
    fileSizeBytes: ev.fileSizeBytes ?? item.fileSizeBytes,
    durationSec: ev.durationSec ?? item.durationSec,
    combined: ev.combined ?? item.combined,
    splitSizeMb: ev.splitSizeMb ?? item.splitSizeMb,
    splitChunks: ev.splitChunks ?? item.splitChunks,
    transcript: ev.transcript ?? item.transcript,
    rawTranscript: ev.rawTranscript ?? item.rawTranscript,
    sourcePart: ev.sourcePart ?? item.sourcePart,
    cleanupApplied: ev.cleanupApplied ?? item.cleanupApplied,
    error: ev.error ?? item.error,
  };
}

/** The stage shown for the active upload, with the detail Python shows beside it. */
export function uploadStageFor(item?: QueueItem): { stage: string; detail?: string } {
  if (item?.progress === 95) return { stage: "Finishing" };
  if (item?.status === "queued") return { stage: "Preparing" };
  if (item?.status !== "transcribing" || !item.splitSizeMb) return { stage: "Transcribing" };
  return item.splitChunks ? { stage: "Transcribing", detail: `${item.splitChunks} chunks` }
    : { stage: "Splitting large file", detail: `${item.splitSizeMb.toFixed(1)} MB file` };
}

const section = (name: string, text: string) => "## " + name + "\n\n" + text.trim();

export function uploadText(queue: QueueItem[], raw = false) {
  return queue.flatMap((item) => {
    const text = raw ? item.rawTranscript ?? item.transcript : item.transcript;
    if (item.status !== "completed" || !text) return [];
    return queue.length > 1 && !item.combined ? [section(item.fileName, text)] : [text];
  }).join("\n\n");
}

export function uploadPages(queue: QueueItem[], overview: string, raw: string): ReaderPage[] | undefined {
  const completed = queue.filter(item => item.status === "completed");
  if (completed.length < 2) return;
  const pages: ReaderPage[] = [{
    id: "overview", label: "Overview", tooltip: "All completed transcriptions", text: overview,
    rawText: overview !== raw ? raw : null,
  }];
  for (const item of completed) {
    const part = item.combined ? item.sourcePart : item.transcript;
    const original = item.combined ? null : item.rawTranscript;
    pages.push({
      id: "source-" + item.localId, label: "Trans. " + pages.length, tooltip: item.fileName,
      text: section(item.fileName, part ?? ""),
      rawText: original && original !== part ? section(item.fileName, original) : null,
    });
  }
  if (completed.some(item => item.cleanupApplied)) {
    pages.push({ id: "ai", label: "AI Output", tooltip: "Output after AI cleanup", text: overview });
  }
  return pages;
}
