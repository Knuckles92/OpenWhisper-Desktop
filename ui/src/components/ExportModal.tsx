import { useEffect, useMemo, useRef, useState } from "react";
import { Copy, Download, FileText } from "lucide-react";
import { Badge } from "./Badge";
import { Modal } from "./Modal";
import { SegmentedControl } from "./SegmentedControl";
import { ExportScope, initialDates } from "./ExportScope";
import { historyPages } from "../lib/historyControls";
import { exportKey, exportLabel, exportTargets, historyContent, prepareHistoryExport } from "../lib/historyExport";
import {
  exportHistory,
  saveHistoryExport,
  isTauriRuntime,
  type HistoryEntry,
  type HistoryExportFormat,
} from "../lib/ipc";

export interface ExportModalProps {
  open: boolean;
  selectedEntry: HistoryEntry | null;
  allEntries?: HistoryEntry[];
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
  { id: "txt", label: "Plain Text", ext: ".txt", desc: "Transcript & raw text" },
  { id: "md", label: "Markdown", ext: ".md", desc: "Headings, metadata & tags" },
  { id: "json", label: "JSON", ext: ".json", desc: "Structured full record" },
  { id: "csv", label: "CSV", ext: ".csv", desc: "Spreadsheet-ready rows" },
  { id: "srt", label: "SubRip", ext: ".srt", desc: "Timed video subtitles" },
  { id: "vtt", label: "WebVTT", ext: ".vtt", desc: "Web video captions" },
];

export function ExportModal({ open, selectedEntry, allEntries, onClose, onNotify }: ExportModalProps) {
  const [loaded, setLoaded] = useState(allEntries);
  const [loadError, setLoadError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!open || allEntries) return;
    let active = true;
    setLoadError("");
    void historyPages().then(
      entries => { if (active) setLoaded(entries); },
      error => { if (active) setLoadError(String(error)); },
    );
    return () => { active = false; };
  }, [open, allEntries, attempt]);
  if (loaded?.length || (loaded && selectedEntry)) {
    return <HistoryExportForm open={open} selectedEntry={selectedEntry} allEntries={loaded}
      onClose={onClose} onNotify={onNotify} />;
  }
  return <Modal title="Export transcripts" open={open} onClose={onClose}>
    {loadError ? <>
      <p role="alert">History could not be loaded. {loadError}</p>
      <button className="ow-btn ow-btn--primary" onClick={() => setAttempt(n => n + 1)}>Retry</button>
    </> : <p role="status">{loaded ? "No transcriptions to export yet." : "Loading transcriptions…"}</p>}
  </Modal>;
}

function HistoryExportForm({
  open, selectedEntry, allEntries, onClose, onNotify,
}: Required<ExportModalProps>) {
  const [format, setFormat] = useState<HistoryExportFormat>("md");
  const [selected, setSelected] = useState(Boolean(selectedEntry));
  const [checked, setChecked] = useState(() => new Set(selectedEntry ? [exportKey(selectedEntry)] : []));
  const [dates, setDates] = useState(initialDates);
  const [audioOnly, setAudioOnly] = useState(false);
  const [cleaned, setCleaned] = useState(true);
  const [raw, setRaw] = useState(true);
  const [variant, setVariant] = useState<ExportTextVariant>("cleaned");
  const [separate, setSeparate] = useState(false);
  const [status, setStatus] = useState("");
  const [progress, setProgress] = useState<{done: number; title: string; saving?: boolean}>();
  const [json, setJson] = useState<{rows: HistoryEntry[]; content?: string; error?: string}>();
  const exporting = useRef<AbortController | null>(null);
  useEffect(() => () => exporting.current?.abort(), []);

  const entries = useMemo(() => {
    // A paired record opened directly may be absent from the local index.
    if (selectedEntry?.storedOn && !allEntries.some(e => exportKey(e) === exportKey(selectedEntry))) {
      return [selectedEntry, ...allEntries];
    }
    return allEntries;
  }, [selectedEntry, allEntries]);
  const items = useMemo(() => entries.map(e => ({id: exportKey(e), label: exportLabel(e)})), [entries]);
  const targets = useMemo(() => exportTargets(selected ? entries : allEntries, selected ? checked : undefined,
    dates, audioOnly), [entries, allEntries, checked, selected, dates, audioOnly]);
  const extra = format === "srt" || format === "vtt" || format === "csv";
  const rows = useMemo(() => !extra || variant === "cleaned" ? targets : targets.map(e => ({
    ...e, text: variant === "raw" ? e.rawText || e.text : e.rawText && e.text !== e.rawText
      ? e.text + "\n\n[Raw ASR]\n" + e.rawText : e.text,
  })), [extra, variant, targets]);

  useEffect(() => {
    if (!open || format !== "json" || !rows.length) return;
    let active = true;
    void exportHistory("json", rows).then(
      result => { if (active) setJson({rows, content:result.content}); },
      error => { if (active) setJson({rows, error:String(error)}); },
    );
    return () => { active = false; };
  }, [open, format, rows]);

  const currentJson = json?.rows === rows ? json : undefined;
  const output = useMemo(() => ({format, raw, cleaned}), [format, raw, cleaned]);
  const content = useMemo(() => rows.length && (format !== "json" || currentJson?.content)
    ? historyContent(rows, output, currentJson?.content) : undefined, [rows, output, format, currentJson]);
  const close = () => {
    if (exporting.current) {
      if (!progress?.saving) exporting.current.abort();
    } else onClose();
  };
  const copy = async () => {
    if (!content) return;
    try {
      await navigator.clipboard.writeText(content);
      onNotify("Copied " + format.toUpperCase() + " export to clipboard");
    } catch {
      onNotify("Clipboard unavailable");
    }
  };
  const save = async () => {
    if (!content || exporting.current) return;
    const controller = new AbortController();
    exporting.current = controller;
    setStatus("");
    setProgress({done:0, title:""});
    try {
      const docs = await prepareHistoryExport(rows, output, content, separate, controller.signal,
        (done, title) => setProgress({done, title}));
      if (controller.signal.aborted) {
        setStatus("Export canceled. No files were written.");
        return;
      }
      setProgress({done:rows.length, title:"", saving:true});
      const destination = await saveHistoryExport(format, separate, docs);
      if (destination) {
        onNotify("Exported " + rows.length + (rows.length === 1 ? " transcription" : " transcriptions") + " to " + destination);
        onClose();
      }
    } catch (err) {
      setStatus("Could not export history. " + String(err));
    } finally {
      exporting.current = null;
      setProgress(undefined);
    }
  };

  return <Modal open={open} title="Export transcripts" wide onClose={close}
    subtitle={rows.length + " of " + (selected ? entries : allEntries).length + (selected ? " selected" : " match export filters")}
    footer={progress ? <>
      <div className="ow-meeting-export__progress" role="status">
        <progress value={progress.done} max={rows.length} />
        {progress.saving ? "Saving files…" :
          "Preparing " + progress.done + " of " + rows.length + (progress.title ? " — " + progress.title : "")}
      </div>
      {!progress.saving && <button className="ow-btn ow-btn--neutral" onClick={close}>Cancel</button>}
    </> : <>
      <button type="button" className="ow-btn ow-btn--neutral" onClick={() => void copy()} disabled={!content}>
        <Copy size={14} /> Copy Output
      </button>
      <button type="button" className="ow-btn ow-btn--primary" onClick={() => void save()} disabled={!content}>
        <Download size={14} /> {isTauriRuntime() ? separate ? "Choose folder…" : "Save as…" :
          separate && rows.length > 1 ? "Download " + rows.length + " ." + format + " Files" : "Download ." + format}
      </button>
    </>}>
    <fieldset className="ow-export-scope" disabled={!!progress}>
      <ExportScope selected={selected} onScope={setSelected} noun="transcriptions" checked={checked}
        onChecked={setChecked} items={items} from={dates.from} to={dates.to} dateFilter={dates.filter}
        onDates={(filter, from, to) => setDates({filter, from, to})}
        only={audioOnly} onOnly={setAudioOnly} onlyLabel="Only entries with saved audio" />

        <div className="ow-export-grid">
          {FORMAT_OPTIONS.map((opt) => {
            const active = format === opt.id;
            return (
              <button
                key={opt.id}
                aria-pressed={active}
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

      {format === "md" && <div className="ow-export-scope__row">
        <label><input type="checkbox" checked={cleaned} onChange={e => setCleaned(e.target.checked)} />
          Include cleaned transcript</label>
        <label><input type="checkbox" checked={raw} onChange={e => setRaw(e.target.checked)} />
          Include raw transcript</label>
      </div>}
      {format === "json" && <span className="ow-muted">
        JSON includes all saved transcript versions and metadata. Paired records include only details shared with this device.
      </span>}
      {extra && <div className="ow-export-scope__row">
        Transcript Version
        <SegmentedControl compact value={variant} onChange={setVariant} options={[
          {value:"cleaned", label:"Cleaned / Fixed"}, {value:"raw", label:"Raw ASR"}, {value:"both", label:"Both"},
        ]} />
      </div>}
      <label><input type="checkbox" checked={separate} onChange={e => setSeparate(e.target.checked)} />
        One file per entry</label>
      <span className="ow-muted">{separate
        ? "Each transcription gets a dated filename. Existing files are kept."
        : "Combined document · openwhisper_history." + format}</span>
      {status && <div role="status">{status}</div>}
      <div className="ow-field__label">
        <span className="ow-row ow-row--wrap">
          <FileText size={13} /> {separate ? "Combined copy preview" : "Live Preview"} ({format.toUpperCase()})
          <Badge size="sm" tone="neutral">{rows.length} matching</Badge>
        </span>
      </div>
      <pre className="ow-export-preview ow-mono ow-selectable">
        {!rows.length ? "No transcriptions match the selected criteria." :
          content?.slice(0, 1200) ?? currentJson?.error ?? "Reading saved records…"}
        {content && content.length > 1200 ? "\n… (truncated in preview)" : ""}
      </pre>
    </fieldset>
  </Modal>;
}
