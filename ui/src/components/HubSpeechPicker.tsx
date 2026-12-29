import { useState } from "react";
import { formatBytes } from "../lib/format";
import {
  cancelHubSpeechDownload, downloadHubSpeechModel, listHubSpeechModels, subscribeEvent,
  type HubFile, type HuggingFaceAccessPolicy, type ModelInspection,
} from "../lib/ipc";

export function HubSpeechPicker({ policy, busy, onBusy, onModel }: {
  policy: HuggingFaceAccessPolicy;
  busy: boolean;
  onBusy: (busy: boolean) => void;
  onModel: (model: ModelInspection) => void;
}) {
  const [repository, setRepository] = useState("");
  const [subfolder, setSubfolder] = useState("");
  const [files, setFiles] = useState<HubFile[]>([]);
  const [selection, setSelection] = useState("");
  const [message, setMessage] = useState("");
  const [progress, setProgress] = useState("");
  const [downloading, setDownloading] = useState(false);
  const selected = files.find(file => file.filename === selection);
  const offline = policy === "offline";

  function resetLookup() {
    setFiles([]);
    setSelection("");
    setMessage("");
  }

  async function find() {
    if (busy || offline) return;
    resetLookup();
    onBusy(true);
    setProgress("Reading the public file list…");
    try {
      const found = await listHubSpeechModels(repository.trim(), subfolder.trim(), true);
      setFiles(found);
      if (!found.length) setMessage("No GGUF files with a published size and SHA-256 were found here.");
    } catch (error) {
      setMessage(String(error));
    } finally {
      onBusy(false);
      setProgress("");
    }
  }

  async function download(file: HubFile) {
    if (busy || offline) return;
    onBusy(true);
    setMessage("");
    setProgress("Checking the selected revision…");
    let unsubscribe: (() => void) | undefined;
    try {
      unsubscribe = await subscribeEvent("speech:hub-progress", item => {
        if (item.sha256 === file.sha256) setProgress(item.verifying ? "Verifying model…" : `Downloading ${item.percent}%`);
      });
      setDownloading(true);
      onModel(await downloadHubSpeechModel(file, true));
    } catch (error) {
      setMessage(String(error));
    } finally {
      unsubscribe?.();
      setDownloading(false);
      setProgress("");
      onBusy(false);
    }
  }

  return <details className="ow-field">
    <summary className="ow-studio-link" style={{ cursor: "pointer" }}>Find on Hugging Face…</summary>
    {offline ? <p className="ow-muted">Hugging Face access is off. You can still browse for a local file.</p> : <>
      <p className="ow-muted">Find reads the public file list from Hugging Face. Choose a compatible GGUF speech model to download separately.</p>
      <div className="ow-row ow-row--wrap" style={{gap: 8}}>
        <label className="ow-field" style={{flex:"1 1 160px"}}>Repository ID
          <input className="ow-input" value={repository} placeholder="owner/model" disabled={busy}
            onChange={e => { resetLookup(); setRepository(e.target.value); }} />
        </label>
        <label className="ow-field" style={{flex:"1 1 160px"}}>Subfolder (optional)
          <input className="ow-input" value={subfolder} placeholder="gguf" disabled={busy}
            onChange={e => { resetLookup(); setSubfolder(e.target.value); }} />
        </label>
        <button type="button" className="ow-btn ow-btn--neutral" onClick={() => void find()}
          disabled={busy || !repository.trim()}>{policy === "ask" ? "Allow once and find" : "Find models"}</button>
      </div>
      {files.length > 0 && <label className="ow-field">Repository file
        <select className="ow-select" value={selection} disabled={busy} onChange={e => setSelection(e.target.value)}>
          <option value="">Choose a GGUF file…</option>
          {files.map(file => <option key={file.filename} value={file.filename}>{file.filename} · {formatBytes(file.sizeBytes)}</option>)}
        </select>
      </label>}
      {selected && <>
        <p className="ow-muted" style={{overflowWrap:"anywhere"}}>
          {selected.repository} · {selected.revision.slice(0, 10)} · {selected.filename}
          <br/>Download this file from Hugging Face to review and save. Forgetting the model leaves the file on disk.
        </p>
        {downloading
          ? <button type="button" className="ow-btn ow-btn--neutral"
              onClick={() => void cancelHubSpeechDownload().catch(err => setMessage(String(err)))}>Cancel download</button>
          : <button type="button" className="ow-btn ow-btn--primary" disabled={busy}
              onClick={() => void download(selected)}>Download {formatBytes(selected.sizeBytes)}</button>}
      </>}
    </>}
    {progress && <p role="status">{progress}</p>}
    {message && <p role="alert">{message}</p>}
  </details>;
}
