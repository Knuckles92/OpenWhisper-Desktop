import { useState } from "react";
import { CheckCircle2, FolderOpen } from "lucide-react";
import {
  importOpenWhisperData, inspectOpenWhisperImport, pickFolder,
  type ImportFolders, type ImportPreview, type StagedImport,
} from "../lib/ipc";
import "./profileImport.css";

const locations = [
  ["meetings", "Meeting recordings"],
  ["recordings", "Dictation audio"],
  ["captures", "Walkthroughs and screenshots"],
] as const;

const button = "ow-btn ow-btn--neutral ow-btn--sm";
const count = (value: number, unit: string) => value.toLocaleString() + " " + unit + (value === 1 ? "" : "s");

export function ProfileImport({ notify }: { notify: (kind: "error" | "success", message: string) => void }) {
  const [path, setPath] = useState("");
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [folders, setFolders] = useState<ImportFolders>({});
  const [stage, setStage] = useState<StagedImport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  function changeSource(next: string) {
    setPath(next);
    setPreview(null);
    setFolders({});
    setError("");
  }

  async function run(task: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await task();
    } catch (err) {
      setError(String(err));
      notify("error", String(err));
    } finally {
      setBusy(false);
    }
  }

  async function choose(kind?: keyof ImportFolders) {
    const chosen = await pickFolder();
    if (!chosen) return;
    if (kind) setFolders({ ...folders, [kind]: chosen });
    else changeSource(chosen);
  }

  if (stage) return <div className="ow-profile-import" role="status">
    <strong className="ow-row"><CheckCircle2 size={16} />Ready to import on restart</strong>
    <span>{[count(stage.importedEntries, "transcript"), count(stage.importedMeetings, "meeting"),
      count(stage.importedDictionary, "dictionary term")].join(" · ")}</span>
    <span>Quit and reopen RustyWhisper to apply the import.</span>
    {stage.warnings.length > 0 && <details>
      <summary>{count(stage.warnings.length, "import warning")}</summary>
      <ul>{stage.warnings.map((note, i) => <li key={i}>{note}</li>)}</ul>
    </details>}
  </div>;

  return <div className="ow-profile-import" aria-busy={busy}>
    <div className="ow-profile-import-row">
      <input className="ow-input ow-mono" aria-label="OpenWhisper data folder"
        placeholder="Choose the old data folder" disabled={busy} value={path}
        onChange={(e) => changeSource(e.target.value)} />
      <button type="button" className={button} disabled={busy} onClick={() => run(() => choose())}>
        <FolderOpen size={14} /> Browse
      </button>
      {!preview && <button type="button" className={button} disabled={busy || !path.trim()}
        onClick={() => run(async () => setPreview(await inspectOpenWhisperImport(path.trim())))}>
        {busy ? "Checking…" : "Review import"}
      </button>}
    </div>
    {preview && <>
      <strong>{count(preview.historyEntries, "transcript")} found</strong>
      <details open={locations.some(([id]) => !!preview.suggestedFolders[id])}>
        <summary>Custom save folders</summary>
        <p className="ow-muted">Include files stored outside the old profile. Only select folders you recognize.</p>
        {locations.map(([kind, title]) => {
          const selected = folders[kind];
          const suggested = preview.suggestedFolders[kind];
          return <div className="ow-profile-import-row" key={kind}>
            <label>
              <input type="checkbox" checked={!!selected} disabled={busy}
                onChange={() => {
                  if (!selected && !suggested) void run(() => choose(kind));
                  else setFolders({ ...folders, [kind]: selected ? null : suggested });
                }} />
              <span>{title}{(selected || suggested) && <small className="ow-muted ow-mono">{selected || suggested}</small>}</span>
            </label>
            <button type="button" disabled={busy} className={button} aria-label={"Choose " + title}
              onClick={() => run(() => choose(kind))}>Choose…</button>
          </div>;
        })}
      </details>
      <span>The import replaces this app’s data and settings on the next restart. Your old profile stays in place.</span>
      <div className="ow-profile-import-row">
        <button type="button" className="ow-btn ow-btn--primary ow-btn--sm" disabled={busy}
          onClick={() => run(async () => {
            const result = await importOpenWhisperData(path.trim(), folders);
            setStage(result);
            notify("success", "Restart RustyWhisper to apply the import.");
          })}>{busy ? "Preparing…" : "Prepare import"}</button>
        <button type="button" className={button} disabled={busy} onClick={() => changeSource(path)}>Cancel</button>
      </div>
    </>}
    {error && <span role="alert">{error}</span>}
  </div>;
}
