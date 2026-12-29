import { useEffect, useRef, useState } from "react";
import { Plus, Server, Trash2 } from "lucide-react";
import {
  deleteTextEndpoint, detectLocalTextServers, listTextEndpoints, saveTextEndpoint,
  listApiKeyStatus, listCleanupModels, listCleanupProviders, type TextEndpoint,
  type TextEndpointEdit,
} from "../../lib/ipc";
import type { SettingsSharedContext } from "./destinations";
import "./textEndpoints.css";

const empty: TextEndpointEdit = { name: "", baseUrl: "", apiKeyEnv: "", protocol: "chat" };

type Change = { saved: TextEndpoint; added: boolean } | { removed: string };
type ManageProps = { provider: string; onChange: (change: Change) => void };

export function TextEndpoints({provider, onChange}: ManageProps) {
  const [mode, setMode] = useState<"add" | "manage">();
  return <div className="ow-row ow-row--wrap" style={{gap: 6}}>
    <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => setMode("add")}>
      <Plus size={13} />Add endpoint
    </button>
    <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => setMode("manage")}>
      <Server size={13} />Manage endpoints
    </button>
    {mode && <TextEndpointEditor provider={provider} add={mode === "add"} close={() => setMode(undefined)}
      onChange={change => { setMode(undefined); onChange(change); }} />}
  </div>;
}

export function TextEndpointEditor({provider, add, close, onChange}: ManageProps & { add: boolean; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [entries, setEntries] = useState<TextEndpoint[]>([]);
  const [draft, setDraft] = useState<TextEndpointEdit>(empty);
  const [detected, setDetected] = useState<Record<string, string>>();
  const [busy, setBusy] = useState(!add);
  const [error, setError] = useState("");
  const [confirm, setConfirm] = useState<"delete" | "discard" | "change">();
  const [next, setNext] = useState<TextEndpointEdit>();
  const current = entries.find(entry => entry.id === draft.id);
  const original = current ?? empty;
  const dirty = (["name","baseUrl","apiKeyEnv","protocol"] as const).some(key => original[key] !== draft[key]);
  useEffect(() => {
    const el = dialog.current!;
    let active = true;
    el.showModal();
    if (!add) {
      void listTextEndpoints().then(list => {
        if (!active) return;
        setEntries(list);
        if (!list.length) throw Error("No saved endpoints are available.");
        setDraft(list.find(p => p.id === provider) ?? list[0]);
      }).catch(err => { if (active) setError(String(err)); })
        .finally(() => { if (active) setBusy(false); });
    }
    return () => { active = false; el.close(); };
  }, [add, provider]);

  function cancel() {
    if (busy) return;
    if (confirm) setConfirm(undefined);
    else if (dirty) setConfirm("discard");
    else close();
  }
  function select(entry: TextEndpointEdit) {
    setError("");
    if (dirty) { setNext(entry); setConfirm("change"); }
    else setDraft(entry);
  }
  async function run(action: () => Promise<void>) {
    setError("");
    setBusy(true);
    try { await action(); }
    catch (err) { setError(String(err)); }
    finally { setBusy(false); setConfirm(undefined); }
  }
  const title = add ? "Add endpoint" : "Manage endpoints";
  const preset = current?.builtin;
  const save = () => run(async () => {
    const edit: TextEndpointEdit = {
      id: draft.id, name: draft.name.trim(), baseUrl: draft.baseUrl.trim(),
      apiKeyEnv: draft.apiKeyEnv.trim(), protocol: draft.protocol,
    };
    if (edit.apiKeyEnv && !/^[A-Z_][A-Z_0-9]*$/.test(edit.apiKeyEnv)) {
      throw Error("Enter an uppercase environment variable name. Put the key itself in API keys.");
    }
    const saved = await saveTextEndpoint(edit);
    onChange({ saved, added: add });
  });
  return <dialog ref={dialog} aria-label={title} className="ow-text-endpoint"
    onKeyDown={event => event.stopPropagation()} onCancel={event => {event.preventDefault(); cancel();}}>
    <form onSubmit={event => {event.preventDefault(); if (!busy && !confirm) void save();}}>
      <h2>{title}</h2>
      <fieldset disabled={busy || Boolean(confirm)}>
        {!add && <>
          <label className="ow-field">Saved endpoint
            <select className="ow-select" value={draft.id ?? ""} onChange={event => {
              const selected = entries.find(entry => entry.id === event.target.value);
              if (selected) select(selected);
            }}>
              {entries.map(entry => <option value={entry.id} key={entry.id}>
                {entry.name}{entry.inUse ? " · In use" : ""}
              </option>)}
            </select>
          </label>
          <div className="ow-row ow-row--wrap" style={{gap: 6}}>
            <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() =>
              void run(async () => setDetected(await detectLocalTextServers()))}>Find local servers</button>
            {detected && !Object.keys(detected).length && <span role="status">No local servers responded.</span>}
            {detected && entries.filter(entry => entry.builtin && detected[entry.id]).map(entry =>
              <button type="button" key={entry.id} title={detected[entry.id]} className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => select({ ...entry, baseUrl:detected[entry.id] })}>{entry.name} · Running</button>)}
          </div>
        </>}
        <p className="ow-muted">{preset ? "Set the address of your server. Leave the key variable empty for a server without authentication."
          : "Use an OpenAI-compatible server. Check its address before sending private text."}</p>
        {!preset && <label className="ow-field">Name
          <input className="ow-input" value={draft.name} placeholder="My server" required
            onChange={e => setDraft({...draft, name:e.target.value})}/>
        </label>}
        <label className="ow-field">Base URL
          <input className="ow-input ow-mono" value={draft.baseUrl} placeholder="http://127.0.0.1:1234/v1" type="url" required
            onChange={e => setDraft({...draft, baseUrl:e.target.value})}/>
        </label>
        {!preset && <label className="ow-field">API
          <select className="ow-select" value={draft.protocol} onChange={e =>
            setDraft({...draft, protocol:e.target.value as TextEndpointEdit["protocol"]})}>
            <option value="chat">Chat Completions</option><option value="responses">Responses</option>
          </select>
        </label>}
        <label className="ow-field">API key variable
          <input className="ow-input ow-mono" value={draft.apiKeyEnv} placeholder="Optional, e.g. MY_SERVER_API_KEY"
            spellCheck={false} autoComplete="off" onChange={e => setDraft({...draft, apiKeyEnv:e.target.value})}/>
        </label>
        <p className="ow-muted">Enter the variable name here. Store its value under API keys or set it in your environment.</p>
        {current?.inUse && <p>This endpoint is in use. Choose another provider before deleting it.</p>}
        {current?.apiKeyEnv && (draft.apiKeyEnv !== current.apiKeyEnv || draft.baseUrl !== current.baseUrl) &&
          <p>After changing the server or variable, check the credential in API keys before use.</p>}
      </fieldset>
      {error && <p role="alert">{error}</p>}
      {confirm && <p role="alert">{confirm === "delete" ? "Delete " + current?.name + "?"
        : "Discard unsaved endpoint changes?"}</p>}
      <footer>
        {current && !preset && !confirm && <button type="button" disabled={busy || current.inUse}
          className="ow-btn ow-btn--danger-outline ow-btn--sm" onClick={() => setConfirm("delete")}>
          <Trash2 size={13} />Delete endpoint
        </button>}
        <button type="button" className="ow-btn ow-btn--neutral" disabled={busy} onClick={cancel}>
          {confirm ? "Keep editing" : "Cancel"}
        </button>
        {confirm ? <button type="button" className="ow-btn ow-btn--danger" disabled={busy}
          onClick={() => {
            if (confirm === "change" && next) { setDraft(next); setConfirm(undefined); }
            else if (confirm === "delete" && current) void run(async () => {
              if (!await deleteTextEndpoint(current.id)) throw Error("This endpoint could not be deleted.");
              onChange({removed:current.id});
            });
            else close();
          }}>{confirm === "delete" ? "Delete" : "Discard"}</button>
          : <button type="submit" className="ow-btn ow-btn--primary" disabled={busy || !dirty}>
            {preset ? "Save server" : "Save endpoint"}
          </button>}
      </footer>
    </form>
  </dialog>;
}

export function ModelSort({value, onChange}: { value: string; onChange: (value: string) => void }) {
  return <select className="ow-select" aria-label="Model sorting" value={value}
    onChange={event => onChange(event.target.value)}>
    <option value="alphabetical">Alphabetical</option>
    <option value="most-popular">Most popular</option>
    <option value="top-weekly">Top this week</option>
    <option value="newest">Newest</option>
    <option value="pricing-low-to-high">Lowest price</option>
    <option value="pricing-high-to-low">Highest price</option>
    <option value="context-high-to-low">Largest context</option>
    <option value="throughput-high-to-low">Highest throughput</option>
    <option value="latency-low-to-high">Lowest latency</option>
  </select>;
}

const meetingAliases: Record<string, string> = { "local-llm": "ollama", local: "ollama", lmstudio: "lm_studio" };

export function MeetingTextModel({ctx}: {ctx: SettingsSharedContext}) {
  const { settings, onUpdateSettings } = ctx;
  const savedProvider = meetingAliases[settings.meetingLlmProvider] ?? settings.meetingLlmProvider;
  const [provider, setProvider] = useState(savedProvider);
  const [model, setModel] = useState(settings.meetingLlmModel);
  const [saving, setSaving] = useState(false);
  const [revision, setRevision] = useState(0);
  const [providers, setProviders] = useState<Record<string, string>>({});
  const [models, setModels] = useState<string[]>([]);
  const [hint, setHint] = useState("");
  const [loading, setLoading] = useState(false);
  const [sort, setSort] = useState("alphabetical");
  const request = useRef(0);

  useEffect(() => {
    setProvider(savedProvider);
    setModel(settings.meetingLlmModel);
  }, [savedProvider, settings.meetingLlmModel]);

  function stage(next: string) {
    setProvider(next);
    setModel(next === savedProvider ? settings.meetingLlmModel : settings.meetingModelMemory?.[next] ?? "");
  }

  async function apply() {
    setSaving(true);
    try {
      await onUpdateSettings({meetingLlmProvider: provider, meetingLlmModel: model.trim()});
    } finally { setSaving(false); }
  }

  useEffect(() => {
    let active = true;
    void listCleanupProviders().then(list => {
      if (active) setProviders(list);
    }).catch(error => { if (active) setHint(String(error)); });
    return () => { active = false; };
  }, [revision]);
  useEffect(() => {
    setModels([]);
    setHint("");
    setLoading(false);
    return () => { ++request.current; };
  }, [provider, revision]);

  async function listModels(order = sort) {
    const id = ++request.current;
    setLoading(true);
    setModels([]);
    setHint("");
    try {
      const values = await listCleanupModels(provider, provider === "openrouter" ? order : "alphabetical");
      if (id !== request.current) return;
      setModels(values);
      if (!values.length) setHint("No models returned. Enter a model ID manually.");
    } catch (error) {
      if (id === request.current) setHint(String(error));
    } finally {
      if (id === request.current) setLoading(false);
    }
  }
  const dirty = savedProvider !== provider || settings.meetingLlmModel !== model.trim();
  return <>
    <div className="ow-sd-grid-2">
      <label className="ow-field">
        <span className="ow-field__label">Provider</span>
        <select className="ow-select" value={provider} disabled={saving}
          onChange={event => stage(event.target.value)}>
          {!providers[provider] && <option value={provider}>{provider}</option>}
          {Object.entries(providers).filter(([id]) => !meetingAliases[id] && id !== "remote_host")
            .map(([id, name]) => <option value={id} key={id}>{name}</option>)}
        </select>
      </label>
      <label className="ow-field">
        <span className="ow-field__label">Model ID</span>
        <input className="ow-input ow-mono" value={model} disabled={saving}
          placeholder="e.g. qwen2.5-7b-instruct or gpt-4o-mini"
          onChange={event => setModel(event.target.value)}/>
      </label>
    </div>
    <div className="ow-row ow-row--wrap" style={{gap:6}}>
      <TextEndpoints provider={provider} onChange={change => {
        setRevision(value => value + 1);
        void listApiKeyStatus().then(ctx.setApiKeyStatuses).catch(error => ctx.onNotify("error", String(error)));
        if ("saved" in change && change.added) stage(change.saved.id);
        if ("removed" in change && change.removed === provider) stage(savedProvider);
      }} />
      <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={loading}
        onClick={() => void listModels()}>{loading ? "Looking up models…" : "List models"}</button>
    </div>
    {provider === "openrouter" && <ModelSort value={sort} onChange={value => {
      setSort(value);
      void listModels(value);
    }} />}
    {models.length > 0 && <select aria-label="Available models" className="ow-select"
      value={models.includes(model) ? model : ""}
      disabled={saving} onChange={event => setModel(event.target.value)}>
      <option value="" disabled>Choose a model</option>
      {models.map(id => <option value={id} key={id}>{id}</option>)}
    </select>}
    {hint && <small role="status" className="ow-muted">{hint}</small>}
    <div className="ow-row ow-row--between ow-row--wrap" style={{gap:8}}>
      <span className="ow-muted" style={{fontSize:12, overflowWrap:"anywhere", minWidth:0}}>
        In use · {providers[savedProvider] ?? savedProvider} · {settings.meetingLlmModel || "Default model"}
      </span>
      <button type="button" className="ow-btn ow-btn--primary ow-btn--sm"
        disabled={saving || !dirty || !model.trim()} onClick={() => void apply()}>
        {saving ? "Applying…" : "Apply model"}
      </button>
    </div>
  </>;
}
