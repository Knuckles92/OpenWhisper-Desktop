import { describe, expect, it, vi } from "vitest";
import {
  exportKey, exportLabel, exportTargets, historyContent, historyStem, prepareHistoryExport,
} from "../lib/historyExport";
import type { HistoryEntry } from "../lib/ipc";

const row: HistoryEntry = {
  id:"a", title:"Review", source:"upload", sourceName:"clip.ogg", createdAt:"2026-12-23T00:00:00",
  text:"One, two.", rawText:"one two", durationMs:3250, wordCount:2, cleanedUp:true, version:"ai",
  modelId:"ASR", audioPath:"saved.wav", tags:[], starred:false,
  details:{fileSizeBytes:1536, cleanupProvider:"Local", cleanupModel:"Small"},
};
const md = {format:"md", raw:true, cleaned:true} as const;
const dates = {filter:true, from:"2026-12-23", to:"2026-12-23"};

describe("Transcription export", () => {
  it("compares inclusive local dates and ignores all filters for checked records", () => {
    const other = {...row, originDeviceId:"guest", createdAt:"undated", audioPath:undefined};
    const before = {...row, id:"earlier", createdAt:new Date(2026, 11, 22, 23, 59, 59).toISOString()};
    const end = {...row, id:"end", createdAt:new Date(2026, 11, 23, 23, 59, 59, 999).toISOString()};
    const empty = {...row, id:"empty", audioPath:undefined};
    const rows = [end, empty, row, before, other];
    expect(exportTargets(rows, undefined, dates, true)).toEqual([end, row]);
    expect(exportTargets(rows, undefined, dates, false)).toEqual([end, empty, row]);
    expect(exportTargets(rows, new Set([exportKey(other)]), dates, true)).toEqual([other]);
    expect(exportTargets(rows, new Set(), dates, false)).toEqual([]);
    expect(exportTargets(rows, undefined, {...dates, filter:false}, false)).toEqual(rows);
    expect(exportLabel(row)).toContain("Review — One, two.");
  });

  it("keeps date, cleanup, source and storage metadata without forcing either Markdown section", () => {
    const mixed = historyContent([row], md, undefined, false, new Date(2026, 1, 2, 14, 35));
    for (const text of ["# Transcription History Export", "1 transcription(s) · exported 2026-02-02 14:35",
      "Title: Review", "Model: ASR", "Source: clip.ogg", "Cleanup: Local · Small", "File size: 1.5 KB",
      "Audio: saved.wav", "One, two.", "### Raw\n\none two"]) expect(mixed).toContain(text);
    const noBody = {...md, raw:false, cleaned:false};
    const hidden = historyContent([{...row, title:row.text}], noBody);
    expect(hidden).not.toContain(row.text);
    expect(hidden).not.toContain(row.rawText);
    expect(historyStem(row, noBody)).toBe("20261223_000000");
    expect(historyContent([row], {...md, raw:false})).not.toContain(row.rawText);
    expect(historyContent([row], {...md, cleaned:false})).not.toContain(row.text);
    const plain = historyContent([row, row], {...noBody, format:"txt"});
    expect(plain).toContain("One, two.\n\nRaw:\none two");
    expect(plain).toContain("\n" + "-".repeat(60) + "\n\n");
  });

  it("gives even a single separate entry its own body and a local, safe filename", async () => {
    const entry = {...row, text:" ../Résumé:  Voilà!!! "};
    const docs = await prepareHistoryExport([entry], md, "combined", true, new AbortController().signal, vi.fn());
    expect(docs[0].stem).toBe("20261223_000000_Résumé-Voilà");
    expect(docs[0].content).toMatch(/^## /);
    expect(docs[0].content).not.toContain("Transcription History Export");
    expect(historyStem({...row, createdAt:"", text:""}, md)).toBe("unknown_date");
  });

  it("splits the complete saved JSON snapshot without discarding local versions or changing paired IDs", async () => {
    const own = {id:row.id, text:row.text, cleanedText:"Saved text", metadataJson:"{}"};
    const paired = {...row, originDeviceId:"paired", text:"Guest"};
    const rows = [row, paired];
    const content = JSON.stringify({format_version:1, entries:[own, paired]});
    const out = {...md, format:"json"} as const;
    const docs = await prepareHistoryExport(rows, out, content, true, new AbortController().signal, vi.fn());
    expect(docs.map(d => JSON.parse(d.content))).toEqual([own, paired]);
    const combined = await prepareHistoryExport(rows, out, content, false, new AbortController().signal, vi.fn());
    expect(combined).toEqual([{stem:"openwhisper_history", content}]);
    await expect(prepareHistoryExport([row], out, content, true, new AbortController().signal, vi.fn()))
      .rejects.toThrow("Refresh History");
  });

  it("discards the entire batch when canceled before publishing", async () => {
    const controller = new AbortController();
    const rows = Array.from({length:48}, () => row);
    const progress = vi.fn(() => controller.abort());
    expect(await prepareHistoryExport(rows, md, "unused", true, controller.signal, progress)).toEqual([]);
    expect(progress).toHaveBeenCalledTimes(1);
  });
});
