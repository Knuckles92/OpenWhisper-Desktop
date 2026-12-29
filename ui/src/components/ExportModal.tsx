import { useMemo, useState } from "react";
import { Calendar, Copy, Download, FileAudio, Files, FileText } from "lucide-react";
import { Badge, Modal, SegmentedControl, Switch } from ".";
import {
  exportHistory,
  serializeHistoryEntries,
  type HistoryEntry,
  type HistoryExportFormat,
} from "../lib/ipc";

export interface ExportModalProps {
  open: boolean;
  selectedEntry: HistoryEntry | null;
  allEntries: HistoryEntry[];
  onClose: () => void;
  onNotify: (message: string) => void;
}

type ExportTextVariant = "cleaned" | "raw" | "both";

const FORMAT_OPTIONS: ReadonlyArray<{
  id: HistoryExportFormat;
  label: string;
  ext: string;
  desc: string;
}> = [
  { id: "txt", label: "Plain Text", ext: ".txt", desc: "Clean transcript text" },
  { id: "md", label: "Markdown", ext: ".md", desc: "Headings, metadata & tags" },
  { id: "json", label: "JSON", ext: ".json", desc: "Structured full record" },
  { id: "csv", label: "CSV", ext: ".csv", desc: "Spreadsheet-ready rows" },
  { id: "srt", label: "SubRip", ext: ".srt", desc: "Timed video subtitles" },
  { id: "vtt", label: "WebVTT", ext: ".vtt", desc: "Web video captions" },
];

function applyTextVariant(entry: HistoryEntry, variant: ExportTextVariant): HistoryEntry {
  if (variant === "cleaned") return entry;
  if (variant === "raw") {
    return { ...entry, text: entry.rawText || entry.text };
  }
  const combined =
    entry.rawText && entry.rawText !== entry.text
      ? `${entry.text}\n\n[Raw ASR]\n${entry.rawText}`
      : entry.text;
  return { ...entry, text: combined };
}

export function ExportModal({
  open,
  selectedEntry,
  allEntries,
  onClose,
  onNotify,
}: ExportModalProps) {
  const [format, setFormat] = useState<HistoryExportFormat>("md");
  const [scope, setScope] = useState<"selected" | "all">(
    selectedEntry ? "selected" : "all"
  );
  const [textVariant, setTextVariant] = useState<ExportTextVariant>("cleaned");
  const [dateFrom, setDateFrom] = useState<string>("");
  const [dateTo, setDateTo] = useState<string>("");
  const [audioOnly, setAudioOnly] = useState<boolean>(false);
  const [oneFilePerEntry, setOneFilePerEntry] = useState<boolean>(false);

  const targetEntries = useMemo(() => {
    const base = scope === "selected" && selectedEntry ? [selectedEntry] : allEntries;
    return base
      .filter((entry) => {
        if (audioOnly && !entry.audioPath) return false;
        const createdMs = new Date(entry.createdAt).getTime();
        if (dateFrom) {
          const fromMs = new Date(`${dateFrom}T00:00:00`).getTime();
          if (Number.isFinite(fromMs) && createdMs < fromMs) return false;
        }
        if (dateTo) {
          const toMs = new Date(`${dateTo}T23:59:59.999`).getTime();
          if (Number.isFinite(toMs) && createdMs > toMs) return false;
        }
        return true;
      })
      .map((entry) => applyTextVariant(entry, textVariant));
  }, [scope, selectedEntry, allEntries, audioOnly, dateFrom, dateTo, textVariant]);

  const preview = useMemo(
    () => serializeHistoryEntries(targetEntries, format),
    [targetEntries, format]
  );

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(preview.content);
      onNotify(`Copied ${format.toUpperCase()} export to clipboard`);
    } catch {
      onNotify("Clipboard unavailable");
    }
  };

  const triggerFileDownload = (content: string, mime: string, fileName: string) => {
    const blob = new Blob([content], { type: mime });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = fileName;
    a.click();
    URL.revokeObjectURL(url);
  };

  const handleDownload = async () => {
    if (targetEntries.length === 0) return;

    try {
      if (oneFilePerEntry && targetEntries.length > 1) {
        for (const entry of targetEntries) {
          const serialized =
            textVariant === "cleaned"
              ? await exportHistory(format, [entry])
              : serializeHistoryEntries([entry], format);
          const safeSlug = entry.title
            .toLowerCase()
            .replace(/[^a-z0-9]+/g, "-")
            .replace(/^-|-$/g, "")
            .slice(0, 36);
          const fileName = `${safeSlug || entry.id}.${serialized.extension}`;
          triggerFileDownload(serialized.content, serialized.mime, fileName);
        }
        onNotify(
          `Exported ${targetEntries.length} separate .${format} files (one per entry)`
        );
        onClose();
        return;
      }

      const result =
        textVariant === "cleaned"
          ? await exportHistory(format, targetEntries)
          : serializeHistoryEntries(targetEntries, format);
      const baseName =
        targetEntries.length === 1
          ? targetEntries[0].id
          : `openwhisper-history-${new Date().toISOString().slice(0, 10)}`;
      triggerFileDownload(result.content, result.mime, `${baseName}.${result.extension}`);
      onNotify(`Exported ${targetEntries.length} item(s) as .${result.extension}`);
      onClose();
    } catch (err) {
      onNotify(`Export failed: ${String(err)}`);
    }
  };

  return (
    <Modal
      open={open}
      title="Export Transcripts"
      subtitle={
        scope === "selected" && selectedEntry
          ? selectedEntry.title
          : `${targetEntries.length} of ${allEntries.length} entries match export filters`
      }
      onClose={onClose}
      wide
      footer={
        <>
          <button
            type="button"
            className="ow-btn ow-btn--neutral"
            onClick={() => void handleCopy()}
            disabled={targetEntries.length === 0}
          >
            <Copy size={14} />
            Copy Output
          </button>
          <button
            type="button"
            className="ow-btn ow-btn--primary"
            onClick={() => void handleDownload()}
            disabled={targetEntries.length === 0}
          >
            <Download size={14} />
            {oneFilePerEntry && targetEntries.length > 1
              ? `Download ${targetEntries.length} .${format} Files`
              : `Download .${format}`}
          </button>
        </>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: "0.9rem" }}>
        {selectedEntry && allEntries.length > 1 && (
          <SegmentedControl
            compact
            fullWidth
            value={scope}
            onChange={setScope}
            options={[
              { value: "selected", label: "Selected Entry" },
              {
                value: "all",
                label: `All Filtered (${allEntries.length})`,
              },
            ]}
          />
        )}

        {/* Cleaned / Raw text variant selector */}
        <div className="ow-row ow-row--between ow-row--wrap" style={{ gap: "0.5rem" }}>
          <span className="ow-field__label" style={{ margin: 0 }}>
            Transcript Version
          </span>
          <SegmentedControl
            compact
            value={textVariant}
            onChange={setTextVariant}
            options={[
              { value: "cleaned", label: "Cleaned / Fixed" },
              { value: "raw", label: "Raw ASR" },
              { value: "both", label: "Both" },
            ]}
          />
        </div>

        {/* Date range + Audio-only + One-file-per-entry filters (HI-07) */}
        <div className="ow-tile" style={{ display: "flex", flexDirection: "column", gap: "0.65rem" }}>
          <div className="ow-grid-2">
            <label className="ow-field">
              <span className="ow-field__label">
                <Calendar size={12} /> From Date
              </span>
              <input
                type="date"
                className="ow-input"
                value={dateFrom}
                onChange={(e) => setDateFrom(e.target.value)}
              />
            </label>
            <label className="ow-field">
              <span className="ow-field__label">
                <Calendar size={12} /> To Date
              </span>
              <input
                type="date"
                className="ow-input"
                value={dateTo}
                onChange={(e) => setDateTo(e.target.value)}
              />
            </label>
          </div>

          <div className="ow-row ow-row--between ow-row--wrap" style={{ gap: "0.75rem" }}>
            <div className="ow-row" style={{ gap: "0.45rem" }}>
              <Switch
                checked={audioOnly}
                onChange={setAudioOnly}
                label="Audio recordings only"
              />
              <span style={{ fontSize: "0.82rem", fontWeight: 600 }}>
                <FileAudio size={13} style={{ verticalAlign: "-2px", marginRight: "0.25rem" }} />
                Only entries with saved audio
              </span>
            </div>

            <div className="ow-row" style={{ gap: "0.45rem" }}>
              <Switch
                checked={oneFilePerEntry}
                onChange={setOneFilePerEntry}
                label="One file per entry"
              />
              <span style={{ fontSize: "0.82rem", fontWeight: 600 }}>
                <Files size={13} style={{ verticalAlign: "-2px", marginRight: "0.25rem" }} />
                One file per entry
              </span>
            </div>
          </div>
        </div>

        <div className="ow-export-grid">
          {FORMAT_OPTIONS.map((opt) => {
            const active = format === opt.id;
            return (
              <button
                key={opt.id}
                type="button"
                className={`ow-export-tile ${active ? "ow-export-tile--active" : ""}`}
                onClick={() => setFormat(opt.id)}
              >
                <div className="ow-row ow-row--between" style={{ width: "100%" }}>
                  <span style={{ fontWeight: 700, fontSize: "0.86rem" }}>
                    {opt.label}
                  </span>
                  <span className="ow-mono" style={{ fontSize: "0.74rem", opacity: 0.8 }}>
                    {opt.ext}
                  </span>
                </div>
                <span className="ow-muted" style={{ fontSize: "0.75rem" }}>
                  {opt.desc}
                </span>
              </button>
            );
          })}
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: "0.35rem" }}>
          <div className="ow-field__label">
            <span className="ow-row" style={{ gap: "0.35rem" }}>
              <FileText size={13} />
              Live Preview ({format.toUpperCase()})
              <Badge size="sm" tone="neutral">
                {targetEntries.length} matching
              </Badge>
            </span>
            <span className="ow-muted">{preview.content.length} chars</span>
          </div>
          <pre className="ow-export-preview ow-mono ow-selectable">
            {targetEntries.length === 0
              ? "No history entries match the active date / audio filters."
              : preview.content.slice(0, 1200)}
            {preview.content.length > 1200 ? "\n… (truncated in preview)" : ""}
          </pre>
        </div>
      </div>
    </Modal>
  );
}
