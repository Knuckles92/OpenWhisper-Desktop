import { useEffect, useState } from "react";
import {
  discoverSpeechModels, dismissSpeechModels, forgetCustomSpeechModel, inspectCustomSpeechModel, listCustomSpeechModels,
  listSpeechModels, pickFolder, pickSpeechModelFile, registerCustomSpeechModel,
  type CustomSpeechModel, type ModelInspection, type SpeechBackendId, type SpeechModelInfo,
} from "../lib/ipc";
import { formatBytes } from "../lib/format";
import { Modal } from "./Modal";
import { LOCAL_ENGINES } from "../lib/speechEngines";
import { HubSpeechPicker } from "./HubSpeechPicker";
import type { HuggingFaceAccessPolicy } from "../lib/ipc";

const flags = [
  ["streaming", "Live text"], ["meeting", "Meetings"],
  ["multilingual", "Languages"], ["vad_gate", "Filter silent audio"],
] as const;

export function CustomSpeechDialog({ modelKey, onChange, onClose, hfAccessPolicy }: {
  modelKey: string;
  hfAccessPolicy: HuggingFaceAccessPolicy;
  onChange: (models: SpeechModelInfo[], message: string) => void;
  onClose: () => void;
}) {
  const [registered, setRegistered] = useState<CustomSpeechModel[]>([]);
  const [model, setModel] = useState<CustomSpeechModel>({ key: "", path: "", label: "", backend: "parakeet" });
  const [inspection, setInspection] = useState<ModelInspection>();
  const [checking, setBusy] = useState(true);
  const [hubBusy, setHubBusy] = useState(false);
  const busy = checking || hubBusy;
  const [error, setError] = useState("");
  const [confirmForget, setConfirmForget] = useState(false);
  useEffect(() => {
    let active = true;
    void listCustomSpeechModels().then(entries => {
      if (!active) return;
      setRegistered(entries);
      const existing = entries.find(item => item.key === modelKey);
      if (existing) setModel(existing);
      else if (modelKey) setError("This model is no longer registered.");
    }).catch(err => { if (active) setError(String(err)); })
      .finally(() => { if (active) setBusy(false); });
    return () => { active = false; };
  }, [modelKey]);

  function review(info: ModelInspection) {
    const existing = registered.find(m => m.path === info.path && (!info.backend || info.backend === m.backend));
    setInspection(info);
    setModel(existing ?? { key: "", path: info.path, label: info.label, backend: info.backend ?? model.backend });
    setError("");
  }

  async function inspect(browse: boolean) {
    setBusy(true);
    setError("");
    try {
      const path = browse ? await pickSpeechModelFile() : model.path.trim();
      if (!path) return;
      review(await inspectCustomSpeechModel(path));
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }
  async function save() {
    setBusy(true);
    setError("");
    try {
      if (confirmForget) await forgetCustomSpeechModel(model.key);
      else await registerCustomSpeechModel(model);
      onChange(await listSpeechModels(), confirmForget ? "Removed the model from this list. The file was kept." : "Local speech model saved.");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }
  const title = confirmForget ? "Forget this model?" : model.key ? "Edit local model" : "Add a local model";
  return (
    <Modal open title={title} onClose={() => { if (!busy) onClose(); }}
      footer={<>
        {!!model.key && !confirmForget &&
          <button className="ow-btn ow-btn--neutral ow-modal__aside" disabled={busy} onClick={() => setConfirmForget(true)}>Forget…</button>}
        <button className="ow-btn ow-btn--neutral" disabled={busy}
          onClick={() => confirmForget ? setConfirmForget(false) : onClose()}>Cancel</button>
        <button className={"ow-btn " + (confirmForget ? "ow-btn--danger" : "ow-btn--primary")} disabled={busy || !model.path || (!model.key && !inspection)}
          onClick={() => void save()}>{confirmForget ? "Forget model" : "Save model"}</button>
      </>}>
      {confirmForget ? (
        <p>Remove {model.label} from RustyWhisper? Your file will stay where it is.</p>
      ) : (
        <>
          <p className="ow-muted">Choose a GGUF speech model you trust. RustyWhisper reads it in place and keeps it on this computer.</p>
          <div className="ow-row ow-row--wrap">
            <input className="ow-input" aria-label="Model file" placeholder="Path to a .gguf file"
              style={{ flex: "1 1 200px" }} value={model.path} disabled={busy || !!model.key}
              onChange={e => { setModel({...model, path: e.target.value}); setInspection(undefined); }} />
            {!model.key && <button className="ow-btn ow-btn--neutral" disabled={busy}
              onClick={() => void inspect(true)}>Browse…</button>}
            <button className="ow-btn ow-btn--neutral" disabled={busy || !model.path}
              onClick={() => void inspect(false)}>Inspect</button>
          </div>
          {checking && <p role="status">Checking model…</p>}
          {!checking && !modelKey && !inspection &&
            <HubSpeechPicker policy={hfAccessPolicy} busy={busy} onBusy={setHubBusy} onModel={review} />}
          {inspection && <p className="ow-muted">
            {formatBytes(inspection.sizeBytes)} · {inspection.architecture || "Unknown architecture"}
            {inspection.builtin && " · Matches " + inspection.builtin}
            {!inspection.backend && " · Select the engine that supports this file."}
            {model.key && " · Already added. Saving updates this entry."}
          </p>}
          {(inspection || model.key) && <div className="ow-sd-grid-2" style={{ marginTop: 12 }}>
            <label className="ow-field">Display name
              <input className="ow-input" value={model.label} disabled={busy}
                onChange={e => setModel({...model, label: e.target.value})} />
            </label>
            <label className="ow-field">Engine
              <select className="ow-select" value={model.backend} disabled={busy || !!model.key}
                onChange={e => setModel({...model, backend: e.target.value as SpeechBackendId})}>
                {LOCAL_ENGINES.map(({id, label}) => <option value={id} key={id}>{label}</option>)}
              </select>
            </label>
            {model.backend === "moonshine" && <label className="ow-field">Model size
              <select className="ow-select" value={model.arch ?? ""} disabled={busy}
                onChange={e => setModel({...model, arch: e.target.value})}>
                <option value="" disabled>Choose size</option>
                <option value="small">Small</option>
                <option value="medium">Medium</option>
              </select>
            </label>}
            {flags.map(([key, label]) => <label className="ow-field" key={key}>{label}
              <select className="ow-select" disabled={busy} value={String(model[key] ?? "")}
                onChange={e => setModel({...model, [key]: e.target.value ? e.target.value === "true" : undefined})}>
                <option value="">Engine default</option>
                <option value="true">{key === "multilingual" ? "Multilingual" : "On"}</option>
                <option value="false">{key === "multilingual" ? "English only" : "Off"}</option>
              </select>
            </label>)}
          </div>}
        </>
      )}
      {error && <p role="alert">{error}</p>}
    </Modal>
  );
}

interface Candidate extends ModelInspection {
  selected: boolean;
  arch?: string;
}

export function SpeechModelDiscovery({ onChange }: {
  onChange: (models: SpeechModelInfo[], message: string) => void;
}) {
  const [rows, setRows] = useState<Candidate[]>([]);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const show = (items: ModelInspection[]) => {
    setRows(items.map(item => ({...item, selected: !!item.backend})));
  };
  useEffect(() => {
    let active = true;
    setBusy(true);
    void discoverSpeechModels(null, true).then(items => {
      if (active) show(items);
    }).catch(() => {}).finally(() => { if (active) setBusy(false); });
    return () => { active = false; };
  }, []);
  const scan = async (browse: boolean) => {
    setBusy(true);
    setError("");
    try {
      const folder = browse ? await pickFolder() : null;
      if (browse && !folder) return;
      show(await discoverSpeechModels(folder, false));
      setOpen(true);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };
  const update = (path: string, change: Partial<Candidate>) =>
    setRows(prev => prev.map(row => row.path === path ? { ...row, ...change } : row));
  const save = async (dismiss: boolean) => {
    setBusy(true);
    setError("");
    try {
      const failures = new Map<string, string>();
      const skipped: string[] = [];
      let count = 0;
      for (const item of rows) {
        if (dismiss || !item.selected || !item.backend) {
          skipped.push(item.path);
          continue;
        }
        try {
          await registerCustomSpeechModel({ key: "", backend: item.backend, path: item.path,
            label: item.label, arch: item.arch });
          count++;
        } catch (err) {
          failures.set(item.path, item.label + " · " + String(err));
        }
      }
      if (count) onChange(await listSpeechModels(), `Added ${count} local ${count === 1 ? "model" : "models"}`);
      if (skipped.length) await dismissSpeechModels(skipped);
      setRows(rows.filter(item => failures.has(item.path)));
      if (failures.size) setError([...failures.values()].join(" · "));
      else setOpen(false);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };
  const selected = rows.filter(item => item.selected);
  const invalid = selected.some(item => !item.backend || (item.backend === "moonshine" && !item.arch));
  return <>
    <div className="ow-row ow-row--wrap" style={{gap: 8}}>
      {rows.length > 0 && <>
        <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy} onClick={() => setOpen(true)}>
          Review found models ({rows.length})
        </button>
        <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy}
          onClick={() => void save(true)}>Dismiss</button>
      </>}
      <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy}
        onClick={() => void scan(false)}>Search model caches</button>
      <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy}
        onClick={() => void scan(true)}>Scan folder…</button>
    </div>
    {error && !open && <p role="alert">{error}</p>}
    <Modal open={open} title="Import local speech models" onClose={() => { if (!busy) setOpen(false); }}
      footer={<>
        <button className="ow-btn ow-btn--neutral" disabled={busy} onClick={() => setOpen(false)}>Cancel</button>
        <button className="ow-btn ow-btn--primary" disabled={busy || !selected.length || invalid}
          onClick={() => void save(false)}>Import selected ({selected.length})</button>
      </>}>
      <p className="ow-muted">{rows.length
        ? "Choose trusted GGUF files. Their locations are saved. Skipped files remain available through manual search."
        : "No additional GGUF speech models were found."}</p>
      {rows.map(item => <div key={item.path} className="ow-sd-subcard">
        <label className="ow-row"><input type="checkbox" checked={item.selected} disabled={busy}
          onChange={event => update(item.path, { selected: event.target.checked })} />
          {item.label} · {formatBytes(item.sizeBytes)}</label>
        <p className="ow-muted" style={{ overflowWrap: "anywhere", margin: "2px 0 8px" }}>{item.path}</p>
        <select className="ow-select" aria-label={"Engine for " + item.label}
          value={item.backend ?? ""} disabled={busy}
          onChange={event => update(item.path, { backend: event.target.value as SpeechBackendId, selected: true })}>
          <option value="" disabled>Choose engine</option>
          {LOCAL_ENGINES.map(({id, label}) => <option value={id} key={id}>{label}</option>)}
        </select>
        {item.backend === "moonshine" && <select className="ow-select" aria-label={"Model size for " + item.label}
          value={item.arch ?? ""} disabled={busy} onChange={event => update(item.path, {arch: event.target.value})}>
          <option value="" disabled>Choose model size</option>
          <option value="small">Small</option><option value="medium">Medium</option>
        </select>}
      </div>)}
      {error && <p role="alert">{error}</p>}
    </Modal>
  </>;
}
