import { useCallback, useEffect, useRef, useState } from "react";
import { RefreshCw } from "lucide-react";
import { changePairedEngine, getPairedEngine, type EngineField, type PairedEngine, type RemoteEngineChange, type RuntimeStatus } from "../lib/ipc";
import { formatLanguageLabel } from "../lib/dictationLanguages";
import { deviceName, familyName, remoteHardware } from "../lib/speechEngines";
import "./PairedEngineControls.css";

interface Props {
  disabled?: boolean;
  runtime: RuntimeStatus | null;
  connected?: boolean;
  computeType?: string;
  onManage: () => void;
  hideManageButton?: boolean;
}

const labels: Record<EngineField,string> = {
  device:"Device", language:"Language", compute_type:"Precision", transcript_style:"Style",
};

function choiceLabel(key: EngineField, value: string) {
  if (key === "language") return formatLanguageLabel(value);
  if (key === "device") return deviceName(value);
  if (value === "auto") return "Auto";
  if (key === "transcript_style") return value === "clean" ? "Clean" : value === "verbatim" ? "Verbatim" : value;
  return value;
}

export function PairedEngineControls({disabled,onManage,runtime,connected,computeType,hideManageButton}: Props) {
  const [state,setState] = useState<PairedEngine>();
  const [pending,setPending] = useState("");
  const [error,setError] = useState("");
  const generation = useRef(0);

  const refresh = useCallback(async (action?: RemoteEngineChange) => {
    const seq = ++generation.current;
    setPending(action ? "Changing the host engine…" : "Reading host settings…");
    try {
      if (action) await changePairedEngine(action);
      if (generation.current !== seq) return;
      const result = await getPairedEngine();
      if (generation.current !== seq) return;
      setState(result);
      setError("");
    } catch (err) {
      if (generation.current === seq) setError(String(err).replace(/^Error: /, ""));
    } finally {
      if (generation.current === seq) setPending("");
    }
  }, []);
  useEffect(() => {
    const timer = window.setTimeout(() => void refresh(), 0);
    return () => { ++generation.current; window.clearTimeout(timer); };
  }, [refresh, runtime?.loadedModelId, runtime?.deviceActive, runtime?.ready, connected, computeType]);

  const locked = disabled || !!pending || !!error;
  const controls = () => {
    if (!state) return null;
    const {engine,runtime,models,available,scope} = state;
    const {compute} = remoteHardware(state.device, state.compute_type);
    const {family,model} = engine;
    const entries = [...models];
    if (available && !entries.some(m => m.model === model && m.family === family)) entries.unshift(engine);
    const selected = entries.findIndex(m => available && m.model === model && m.family === family);
    const families = [...new Set(entries.map(m => familyName(m)))];

    const field = (key:EngineField, options:string[]) => {
      const value = runtime.selected[key] || "";
      const missing = !!value && !options.includes(value);
      const setup = key === "device" && state.can_manage
        ? runtime.dependencies.filter(d => d.installable && !options.includes(d.device)) : [];
      const noStyle = key === "transcript_style" && !options.length;
      const canChange = !noStyle && state.can_configure && (options.some(v => v !== value) || setup.length > 0);
      const tip = noStyle ? "Update RustyWhisper on the host to see and change transcript style."
        : missing ? "The saved choice is currently unavailable on the host."
        : key === "transcript_style" ? "Verbatim keeps every word. Clean leaves out filler words and repetitions." : "";
      return <label className="ow-field" title={tip}>
        <span className="ow-field__label">{labels[key]}</span>
        <select aria-label={`Host ${labels[key].toLowerCase()}`} className="ow-select" value={value} disabled={locked || !canChange}
          onChange={e => {
            const next = e.currentTarget.value;
            if (next.startsWith("setup:")) return onManage();
            if (next !== value) void refresh({op:"configure",scope,family,model,settings:{[key]:next}});
          }}>
          {!value && <option value="" disabled>{noStyle ? "Update host" : "Not reported"}</option>}
          {missing && <option value={value} disabled>{choiceLabel(key,value)} · Unavailable</option>}
          {options.map(option => <option key={option} value={option}>{choiceLabel(key,option)}</option>)}
          {setup.map(d => <option key={d.device} value={`setup:${d.device}`}>{deviceName(d.device)} · Set up on host</option>)}
        </select>
      </label>;
    };

    return <>
      <div className="ow-paired-fields">
        <label className="ow-field">
          <span className="ow-field__label">Model</span>
          <select aria-label="Host speech model" className="ow-select" value={selected} disabled={locked || !entries.some((_,i) => i !== selected)}
            onChange={e => {
              const target = entries[Number(e.currentTarget.value)];
              if (target) void refresh({op:"select",scope,family,model,target});
            }}>
            {selected < 0 && <option value={-1} disabled>{entries.length ? "Choose a model" : "No models ready"}</option>}
            {families.map(name => <optgroup label={name} key={name}>
              {entries.map((m,index) => familyName(m) === name && <option key={index} value={index}>{m.label || m.model}</option>)}
            </optgroup>)}
          </select>
        </label>
        {field("device",runtime.devices)}
        {family === "local_whisper" && Object.keys(runtime.compute_types).length > 0
          ? field("compute_type",runtime.compute_types[runtime.selected.device || ""] ?? [])
          : runtime.languages.length > 0 && field("language",runtime.languages)}
        {(!!runtime.transcript_styles?.length || family === "cohere_transcribe") &&
          field("transcript_style",runtime.transcript_styles ?? [])}
      </div>
      <div className="ow-paired-note">
        {state.available && compute && <span>Running on {compute}.</span>} Changes affect {state.host} and all connected clients.
        {!state.can_configure && state.available && " Update the host to enable runtime controls."}
        {!state.can_manage && " Remote downloads are disabled on this host."}
      </div>
    </>;
  };
  return <section className="ow-paired-engine" aria-label="Paired engine settings">
    {controls()}
    {error && <div role="alert">{error} Refresh to see the host’s current settings.</div>}
    <div className="ow-paired-actions">
      {!hideManageButton && state?.can_manage && <button type="button" className="ow-btn ow-btn--link ow-btn--sm" onClick={onManage} disabled={!!pending}>Manage host models</button>}
      <span role="status">{pending}</span>
      <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" aria-label="Refresh host controls"
        disabled={!!pending} onClick={() => void refresh()}><RefreshCw size={13}/> Refresh</button>
    </div>
  </section>;
}
