import { useCallback, useEffect, useRef, useState } from "react";
import { RefreshCw } from "lucide-react";
import { Modal, SegmentedControl } from "../../components";
import { changeHostModel, getHostModels, type HostModel, type HostModelChange,
  type HostModelCatalog, type HostModelJob, type SpeechModelInfo } from "../../lib/ipc";
import { formatBytes } from "../../lib/format";
import { deviceName, familyName, remoteHardware } from "../../lib/speechEngines";
import { dependencyState, engineName, modelConfirmation, modelState } from "./hostModelState";
import "./hostModels.css";

function Job({ job }: {job: HostModelJob}) {
  if (job.state === "failed") return <p role="alert">{job.error || "The host couldn’t complete the transfer."}</p>;
  if (job.state === "restart_required") return <p role="status">Restart RustyWhisper on the host to activate {job.label}.</p>;
  if (!["downloading", "installing"].includes(job.state)) return null;
  return <div className="hm-job" role="status">
    {job.state === "installing" ? "Installing" : "Downloading"} {job.label} on the host…
    <progress aria-label={job.label} max={job.total || 1} value={job.total > 0 ? job.done : undefined}/>
    {job.total > 0 && <span>{Math.min(100, Math.round(100 * job.done/job.total))}%</span>}
  </div>;
}

export function HostModelsPage({host, local}: {host:string; local: SpeechModelInfo[]}) {
  const [catalog, setCatalog] = useState<HostModelCatalog>();
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [mode, setMode] = useState<"model"|"engine">("model");
  const [filter, setFilter] = useState("all");
  const [status, setStatus] = useState("all");
  const [search, setSearch] = useState("");
  const [expanded, setExpanded] = useState("");
  const [devices, setDevices] = useState<Record<string, string>>({});
  const [ask, setAsk] = useState<ReturnType<typeof modelConfirmation>>(null);
  const scope = useRef<string | undefined>(undefined);
  const generation = useRef(0);
  const bannerDevice = useRef<HTMLSelectElement>(null);
  const inFlight = useRef(false);

  const load = useCallback(async (action?: HostModelChange) => {
    if (inFlight.current) return;
    const seq = ++generation.current;
    inFlight.current = true;
    setBusy(action?.op === "select_model" ? "Loading model on host…" : action ? "Starting transfer…" : "Reading host models…");
    try {
      if (action) await changeHostModel(action);
      if (generation.current !== seq) return;
      const next = await getHostModels(scope.current);
      if (generation.current !== seq) return;
      scope.current = next.scope;
      setCatalog(next);
      setError("");
    } catch (err) {
      if (generation.current === seq) setError(String(err).replace(/^Error: /, ""));
    } finally {
      if (generation.current === seq) {
        inFlight.current = false;
        setBusy("");
      }
    }
  }, []);
  useEffect(() => {
    void load();
    return () => { generation.current++; inFlight.current = false; };
  }, [load]);
  useEffect(() => {
    if (!catalog || busy || error || ask) return;
    if (catalog.download.state !== "downloading" && catalog.installation.state !== "installing" && !catalog.engine_loading) return;
    const timer = window.setTimeout(() => void load(), 2000);
    return () => window.clearTimeout(timer);
  }, [catalog, busy, error, ask, load]);

  const engine = catalog?.engine;
  const {compute, gpu, memory} = remoteHardware(engine?.device, engine?.compute_type, engine?.gpu, engine?.memory_mib);
  const summary = !engine ? `Connecting to ${host}…` : catalog?.engine_loading ? `Loading engine on ${host}…`
    : [engine.available ? "Running" : "Not ready", engine.label || "No engine",
      engine.available && compute, engine.available && gpu, engine.available && memory && memory + " VRAM"].filter(Boolean).join(" · ");
  const disabled = !!error || !!busy;
  const models = catalog?.models ?? [];
  const group = (m: HostModel) => mode === "engine" && catalog ? engineName(catalog,m) : familyName(m);
  const groups = [...new Set(models.map(group))];
  const installed = (items: HostModel[]) => items.filter(m => m.cached).length;
  const entries = [
    {id:"all", name:"All models", count:`${installed(models)}/${models.length}`},
    {id:"installed", name:"Installed", count:String(installed(models))},
    ...groups.map(name => {
      const items = models.filter(m => group(m) === name);
      return {id:name, name, count:`${installed(items)}/${items.length}`};
    }),
  ];
  const filtered = models.filter(m => (filter === "all" || (filter === "installed" ? m.cached : group(m) === filter))
    && (status === "all" || m.cached === (status === "downloaded"))
    && [m.model,m.label,m.family,group(m),local.find(item => item.id === m.model)?.languages].join(" ").toLowerCase().includes(search.trim().toLowerCase()));
  const pickFilter = (id:string) => { setFilter(id); setExpanded(""); if (id === "installed") setStatus("all"); };
  const keyOf = (m:HostModel) => JSON.stringify([m.family,m.model]);
  const banner = mode === "engine" && groups.includes(filter) ? models.find(m => group(m) === filter) : undefined;
  const selected = (m:HostModel) => devices[(banner ?? m).family] ?? banner?.selected_device;
  const inspect = (m: HostModel) => {
    if (!catalog) return null;
    const {dep, canInstall} = modelState(catalog,m,selected(m));
    if (!dep) return null;
    return <div className="hm-device">
      <label>Run on host
        <select ref={banner ? bannerDevice : undefined} className="ow-select" value={dep.device} disabled={disabled || !catalog.can_install_runtime}
          onChange={e => setDevices({...devices,[m.family]:e.currentTarget.value})}>
          {m.dependencies.map(d => <option key={d.device} value={d.device}>{deviceName(d.device)} · {dependencyState(d)}</option>)}
        </select>
      </label>
      <small>{dep.label}{dep.reason && " · " + dep.reason}
        {canInstall && dep.download_bytes > 0 && " · " + formatBytes(dep.download_bytes)}</small>
      {(dep.update_available || !dep.ready) && <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={disabled || !canInstall}
        onClick={() => setAsk(modelConfirmation(catalog,m,dep,"install_runtime"))}>{dep.update_available ? "Update engine on host" : "Install runtime on host"}</button>}
    </div>;
  };

  return <section className="ow-host-models" aria-label="Host models">
    <header><span>{error ? `Couldn’t read models on ${host}` : summary}</span>
      <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={!!busy} onClick={() => void load()} aria-label="Refresh host models">
        <RefreshCw size={14}/> Refresh
      </button>
    </header>
    {error && <p role="alert">{error} Refresh to check the host’s current state.</p>}
    {catalog && <>
      <Job job={catalog.download}/><Job job={catalog.installation}/>
      <div className="hm-split">
        <aside>
          <SegmentedControl fullWidth compact ariaLabel="Group host models" value={mode} options={[{value:"model",label:"By Model"},{value:"engine",label:"By Engine"}]}
            onChange={v => {setMode(v);pickFilter("all");}}/>
          <select aria-label="Show host models" className="ow-select hm-group" value={filter} onChange={e => pickFilter(e.target.value)}>
            {entries.map(g => <option key={g.id} value={g.id}>{g.name} · {g.count}</option>)}
          </select>
          <nav aria-label="Host model groups">
            {entries.map((g,i) => <div key={g.id}>
              {(i === 0 || i === 2) && <div className="ow-sd-downloads-rail__section">{!i ? "Overview" : mode === "model" ? "Model families" : "Engines"}</div>}
              <button aria-pressed={g.id === filter} className={`ow-sd-downloads-rail__btn ${filter === g.id ? "ow-sd-downloads-rail__btn--active" : ""}`}
                onClick={() => pickFilter(g.id)}><span>{i > 1 && <i/>}{g.name}</span><small>{g.count}</small></button>
            </div>)}
          </nav>
        </aside>
        <div className="hm-list">
          <div className="hm-tools">
            <input type="search" aria-label="Search host models" className="ow-input" placeholder="Search host models" value={search} onChange={e => setSearch(e.target.value)}/>
            <select className="ow-select" aria-label="Download status" value={status} disabled={filter === "installed"}
              onChange={e => setStatus(e.target.value)}>
              <option value="all">All</option><option value="downloaded">Downloaded</option><option value="missing">Not downloaded</option>
            </select>
          </div>
          <div className="hm-banner">
            <strong>{entries.find(g => g.id === filter)?.name || "All models"} on {catalog.host}</strong>
            <small>{installed(models)} of {models.length} downloaded. {mode === "model" ? "Choose By Engine to manage host runtimes." : "Engine changes apply to everyone using this host."}</small>
            {banner && inspect(banner)}
          </div>
          {filtered.map(m => {
            const {active,ready,dep,canUse,canDownload} = modelState(catalog,m,selected(m));
            const key = keyOf(m);
            const open = expanded === key;
            const info = local.find(item => item.id === m.model);
            const details = [info?.description, info?.languages].filter(Boolean).join(" · ");
            const loading = catalog.download.state === "downloading" && catalog.download.family === m.family && catalog.download.model === m.model;
            return <article key={key} className={active ? "is-active" : ""}>
              <button className="hm-summary" aria-expanded={open} onClick={() => setExpanded(open ? "" : key)}>
                <span><strong>{m.label}</strong><span>{m.download_size}</span></span>
                <span><span className={`hm-tag ${active ? "live" : m.cached ? "cached" : ""}`}>{active ? "Active on host" : m.cached ? "Downloaded" : "Not downloaded"}</span>
                  <span className="hm-tag runtime" data-engine={catalog.engine_by_backend[m.family]}>{engineName(catalog,m)}</span>
                  {!open && <span className="hm-desc" title={details}>{details}</span>}
                </span>
              </button>
              {!m.cached ? <button className="ow-btn ow-btn--sm hm-action" disabled={disabled || !canDownload}
                onClick={() => setAsk(modelConfirmation(catalog,m,dep,"download_model"))}>{loading ? "Downloading…" : "Download"}</button>
              : !ready ? <button className="ow-btn ow-btn--sm hm-action" onClick={() => {
                if (banner) bannerDevice.current?.focus();
                else setExpanded(key);
              }}>{dep?.update_required ? "Update engine" : "Set up runtime"}</button>
              : !active && <button className="ow-btn ow-btn--sm hm-action" disabled={disabled || !canUse}
                onClick={() => setAsk(modelConfirmation(catalog,m,dep,"select_model"))}>Use on host</button>}
              {open && <div className="hm-detail">
                {details && <small>{details}</small>}
                {!banner && inspect(m)}
                {!dep && !ready && <small>Set up this model’s runtime on {catalog.host}.</small>}
              </div>}
            </article>;
          })}
          {!filtered.length && <small>No matching models</small>}
        </div>
      </div>
    </>}
    <small role="status">{busy || "Downloads use the host’s network and storage and continue if you close this page."}</small>
    {ask && <Modal open title={ask.title} onClose={() => setAsk(null)} footer={<>
      <button autoFocus className="ow-btn ow-btn--neutral" onClick={() => setAsk(null)}>Cancel</button>
      <button className="ow-btn ow-btn--primary" onClick={() => { setAsk(null); void load(ask.request); }}>{ask.action}</button>
    </>}>{ask.text}</Modal>}
  </section>;
}
