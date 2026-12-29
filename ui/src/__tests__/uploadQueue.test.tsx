import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { TranscriptViewerModal } from "../components/TranscriptViewerModal";
import { newUploadFiles, previewFailure, previewReady, stopUploads, updateUpload, uploadActive, uploadPages, uploadStageFor, uploadText, type QueueItem } from "../lib/uploadQueue";
import { quickRecordState } from "../pages/quickRecord";

const file = (name: string): QueueItem => ({
  fileName: name, localId: name, jobId: name, fileSizeBytes: 42, status: "completed",
  progress: 100, transcript: "Fixed " + name, rawTranscript: "Raw " + name,
});

describe("Upload reader", () => {
  it("keeps overviews and per-file originals, hides failures and labels only actual AI output", () => {
    const rows: QueueItem[] = [file("a.wav"), { ...file("failed.wav"), status: "failed" }, file("b.wav")];
    const overview = uploadText(rows);
    const raw = uploadText(rows, true);
    expect(overview).toBe("## a.wav\n\nFixed a.wav\n\n## b.wav\n\nFixed b.wav");
    expect(uploadPages(rows.slice(0, 2), overview, raw)).toBeUndefined();
    const sources = uploadPages(rows, overview, raw)!;
    expect(sources.map(page => page.label)).toEqual(["Overview", "Trans. 1", "Trans. 2"]);
    expect(sources[0].rawText).toBe(raw);
    expect(sources[1]).toMatchObject({ text: "## a.wav\n\nFixed a.wav", rawText: "## a.wav\n\nRaw a.wav", tooltip: "a.wav" });
    rows[2].cleanupApplied = true;
    const pages = uploadPages(rows, overview, raw)!;
    expect(pages.at(-1)).toMatchObject({ label: "AI Output", text: overview });
    expect(pages.at(-1)?.rawText).toBeUndefined();
    const html = renderToStaticMarkup(<TranscriptViewerModal open pages={pages} title="2 files"
      text={overview} rawText={raw} onClose={() => {}} />);
    expect(html).toContain('title="b.wav"');
    expect(html).toContain("AI Output");
    expect(html).not.toContain("## a.wav");
    expect(html).not.toContain("4 files");
    expect(html).not.toContain("failed.wav");
  });

  it("uses exact source boundaries in a combined batch, even for a multi-paragraph part", () => {
    const rows: QueueItem[] = [
      { ...file("one.wav"), combined: true, sourcePart: "First.\n\nStill first.", transcript: undefined, rawTranscript: undefined },
      { ...file("two.wav"), combined: true, sourcePart: "Second.", transcript: "Together.",
        rawTranscript: "First.\n\nStill first.\n\nSecond.", cleanupApplied: true },
    ];
    const text = uploadText(rows);
    expect(text).toBe("Together.");
    const pages = uploadPages(rows, text, uploadText(rows, true))!;
    expect(pages.map(page => page.text)).toEqual([
      "Together.", "## one.wav\n\nFirst.\n\nStill first.", "## two.wav\n\nSecond.", "Together.",
    ]);
    expect(pages.slice(1).every(page => !page.rawText)).toBe(true);
  });
});

describe("Upload queue", () => {
  it("shows the size while a large upload is split, then the number of chunks", () => {
    let item: QueueItem = { ...file("talk.wav"), status: "transcribing", progress: 5 };
    expect(uploadStageFor(item)).toEqual({ stage: "Transcribing" });
    const event = { jobId: "talk.wav", status: "transcribing" as const, progress: 10, splitSizeMb: 48.62 };
    item = updateUpload(item, { ...event, splitChunks: null });
    expect(uploadStageFor(item)).toEqual({ stage: "Splitting large file", detail: "48.6 MB file" });
    item = updateUpload(item, { ...event, splitChunks: 3 });
    expect(uploadStageFor(item)).toEqual({ stage: "Transcribing", detail: "3 chunks" });
    item = updateUpload(item, { jobId: "talk.wav", status: "transcribing", progress: 95 });
    expect(uploadStageFor(item)).toEqual({ stage: "Finishing" });
  });

  it("keeps preview-only FFprobe errors nonblocking and shows decoder guidance before local transcription", () => {
    const optional = {...file("voice.mp3"), ...previewFailure("FFprobe unavailable.")};
    const missing = {...file("voice.mp3"), ...previewFailure(new Error("Set OPENWHISPER_FFMPEG or use WAV."))};
    expect(optional.probeMissing).toBe(true);
    expect(previewReady([optional],false)).toBe(true);
    expect(missing.previewError).toContain("OPENWHISPER_FFMPEG");
    expect(previewReady([missing],false)).toBe(false);
    expect(previewReady([missing],true)).toBe(true);
  });

  it("keeps the route locked after Stop until the last terminal event", () => {
    const rows: QueueItem[] = [
      file("done"), { ...file("active"), status: "transcribing", progress: 44 },
      { ...file("waiting"), status: "queued", progress: 0 },
    ];
    const state = (items: QueueItem[]) => quickRecordState({
      live: false, uploading: items.some(uploadActive), meeting: false, engineOpen: false, unsaved: false, files: true,
    });
    const stopping = stopUploads(rows);
    expect(state(stopping)).toMatchObject({ canStart: false, locked: true });
    expect(stopping[0]).toBe(rows[0]);
    expect(updateUpload(stopping[1], { jobId: "active", status: "failed", progress: 45, error: "Canceled" })).toBe(stopping[1]);
    stopping[1] = updateUpload(stopping[1], { jobId: "active", status: "stopped", progress: 44 });
    expect(state(stopping).locked).toBe(true);
    stopping[2] = updateUpload(stopping[2], { jobId: "waiting", status: "stopped", progress: 0 });
    expect(state(stopping)).toMatchObject({ canStart: true, locked: false });
    expect(stopping.map(row => row.status)).toEqual(["completed", "stopped", "staged"]);
    expect(updateUpload(stopping[1], { jobId: "active", status: "failed", progress: 45 })).toBe(stopping[1]);
    expect(updateUpload(stopping[2], { jobId: "waiting", status: "queued", progress: 0 })).toBe(stopping[2]);
  });

  it("rejects duplicate paths but keeps distinct folders and case-sensitive filenames", () => {
    const a = { ...file("a.wav"), filePath: "D:/one/a.wav" };
    const b = { ...a, filePath: "d:\\one\\A.wav" };
    const c = { ...a, filePath: "D:/two/a.wav" };
    expect(newUploadFiles([a], [b, c, c], true)).toEqual([c]);
    expect(newUploadFiles([], [a, { ...a, filePath: "D:/one/A.wav" }], false)).toHaveLength(2);
    expect(newUploadFiles([], [file("a"), file("a")], false)).toHaveLength(2);
  });

  it("waits for pending previews and allows explicitly chosen host decoding without a local header", () => {
    const bad = { ...file("b"), previewError: "Could not read the audio header." };
    const pending = { ...file("c"), reading: true };
    expect(previewReady([file("a"), bad, pending], true)).toBe(false);
    expect(previewReady([file("a"), bad], false)).toBe(false);
    expect(previewReady([file("a"), bad], true)).toBe(true);
    expect(previewReady([file("a")], false)).toBe(true);
  });
});
