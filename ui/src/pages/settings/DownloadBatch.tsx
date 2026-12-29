import { useState } from "react";
import { Modal } from "../../components/Modal";
import { formatBytes } from "../../lib/format";
import { estimatedSize, modelDownloads } from "../../lib/modelDownloads";
import type { ComponentInfo } from "../../lib/ipc";

function size(items: ComponentInfo[]) {
  const bytes = estimatedSize(items);
  return bytes === null ? "Size unknown" : `About ${formatBytes(bytes)}`;
}

function count(items: ComponentInfo[]) {
  return `${items.length} ${items.length === 1 ? "model" : "models"}`;
}

export function DownloadBatch({ missing, selected, visible, onSelect, busy, offline, batch }: {
  missing: ComponentInfo[];
  selected: ComponentInfo[];
  visible: ComponentInfo[];
  onSelect: (ids: Set<string>) => void;
  busy: boolean;
  offline: boolean;
  batch: ReturnType<typeof modelDownloads.snapshot>;
}) {
  const [plan, setPlan] = useState<ComponentInfo[]>([]);
  const locked = busy || offline;
  const available = visible.filter(c => !selected.includes(c));
  const current = batch.items[batch.current];
  const start = () => {
    if (!plan.length || locked) return;
    void modelDownloads.run(plan);
    setPlan([]);
  };
  return <>
    {!batch.running && (missing.length > 0 || selected.length > 0) &&
      <div className="ow-row ow-row--wrap" style={{gap:6}}>
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
          title="Select all missing models in the filtered list" disabled={locked || !available.length}
          onClick={() => onSelect(new Set([...selected, ...visible].map(c => c.id)))}>Select all</button>
        <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm"
          disabled={!selected.length || busy} onClick={() => onSelect(new Set())}>Clear</button>
        <small className="ow-muted" style={{flex:"1 1 150px"}} aria-live="polite">
          {selected.length ? `${selected.length} selected · ${size(selected)}` : "Select models to download together."}
        </small>
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
          title="Review all missing models, including those outside this filter"
          disabled={locked || !missing.length} onClick={() => setPlan(missing)}>Download all…</button>
        <button type="button" className="ow-btn ow-btn--primary ow-btn--sm"
          disabled={locked || !selected.length} onClick={() => setPlan(selected)}>
          {selected.length ? `Download ${count(selected)}…` : "Download selected"}
        </button>
      </div>}
    {batch.items.length > 0 && <div className="ow-sd-subcard" role="status">
      {batch.running ? <div className="ow-row ow-row--wrap" style={{gap:8}}>
        <span style={{flex:"1 1 180px"}}>
          Downloading {batch.current + 1} of {batch.items.length} · {current.name}
          {batch.progress && <small className="ow-muted" style={{display:"block"}}>
            {batch.progress.status === "verifying" ? "Verifying…" :
              `${formatBytes(batch.progress.bytesDownloaded)} of ${formatBytes(batch.progress.totalBytes)}`}
          </small>}
        </span>
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={batch.stopped}
          onClick={modelDownloads.stop}>{batch.stopped ? "Stopping after current…" : "Stop after current"}</button>
      </div> : <>
        {batch.stopped && batch.completed < batch.items.length && "Stopped · "}
        Downloaded {batch.completed} of {count(batch.items)}
        {batch.failures.length > 0 && ` · ${batch.failures.length} failed`}
      </>}
      {batch.failures.map((failure, i) => <div key={i} className="ow-muted" style={{overflowWrap:"anywhere"}}>{failure}</div>)}
    </div>}
    {plan.length > 0 && <Modal open title={`Download ${count(plan)}?`}
      onClose={() => setPlan([])}
      footer={<>
        <button autoFocus className="ow-btn ow-btn--neutral" type="button" onClick={() => setPlan([])}>Cancel</button>
        <button className="ow-btn ow-btn--primary" type="button" disabled={locked} onClick={start}>
          Download {count(plan)}
        </button>
      </>}>
      <div className="ow-list" style={{maxHeight:"33vh", overflowY:"auto"}}>
        {plan.map(item => <div key={item.id} className="ow-row ow-row--between ow-row--wrap">
          <span>{item.name}</span><span className="ow-muted">{item.sizeBytes ? formatBytes(item.sizeBytes) : "Size unknown"}</span>
        </div>)}
      </div>
      <p><strong>{size(plan)} in total</strong></p>
      <p className="ow-selectable" style={{overflowWrap:"anywhere"}}>{plan[0].modelsDir}</p>
      <p className="ow-muted">Download these files from Hugging Face one at a time. You can close Settings and return to Downloads to stop after the current model. Install any missing runtime separately under Components.</p>
    </Modal>}
  </>;
}
