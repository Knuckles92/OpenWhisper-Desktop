import { useEffect, useId, useState } from "react";
import {
  getCoreSettings, listSpeechServerModels, patchCoreSettings, speechEndpointChoices,
  type AppSettings, type AppSettingsPatch, type CoreSettings, type SpeechChoice, type SpeechServerEdit,
} from "../lib/ipc";

interface Props {
  settings: AppSettings;
  disabled: boolean;
  save: (patch: AppSettingsPatch) => Promise<void>;
  openKeys: () => void;
}

function draftFor({ id, model, apiKeyEnv, baseUrl }: SpeechChoice): SpeechServerEdit {
  return { id, model, apiKeyEnv, baseUrl };
}

export function CloudSpeechFields({ settings, disabled, save, openKeys }: Props) {
  const modelList = useId();
  const [choices, setChoices] = useState<SpeechChoice[]>([]);
  const [draft, setDraft] = useState<SpeechServerEdit | null>(null);
  const [discovered, setDiscovered] = useState<string[]>([]);
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [style, setStyle] = useState<CoreSettings["transcript_style"] | null>(null);
  const { speechEndpointId, selectedModelId, speechDestination } = settings;

  useEffect(() => {
    if (speechEndpointId !== "cohere") return;
    let active = true;
    void getCoreSettings().then(core => {
      if (active) setStyle(core.transcript_style);
    }).catch(err => { if (active) setMessage(String(err)); });
    return () => { active = false; };
  }, [settings, speechEndpointId]);

  const changeStyle = async (transcript_style: CoreSettings["transcript_style"]) => {
    setBusy(true);
    try {
      const updated = await patchCoreSettings({ transcript_style });
      setStyle(updated.transcript_style);
      setMessage("");
    } catch (err) {
      setMessage(String(err));
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    let active = true;
    speechEndpointChoices().then(items => {
      if (!active) return;
      setChoices(items);
      const current = items.find(item => item.id === speechEndpointId);
      setDraft(current?.configurable ? draftFor(current) : null);
      setMessage("");
    }).catch(err => { if (active) setMessage(String(err)); });
    return () => { active = false; };
  }, [speechEndpointId, selectedModelId, speechDestination]);

  const service = choices.find(item => item.id === (draft?.id ?? speechEndpointId));
  if (!service) return <span className="ow-muted" role="status">{message || "Loading speech services…"}</span>;
  const locked = disabled || busy;
  const saved = draft && draft.id === speechEndpointId &&
    draft.baseUrl.trim() === service.baseUrl && draft.apiKeyEnv.trim() === service.apiKeyEnv;
  const select = (id: string) => {
    const next = choices.find(item => item.id === id);
    if (!next) return;
    setMessage("");
    setDiscovered([]);
    if (next.configurable) setDraft(draftFor(next));
    else {
      setDraft(null);
      void save({ speechEndpointId: id });
    }
  };
  const refresh = async () => {
    if (!saved) return;
    setBusy(true);
    try {
      const models = await listSpeechServerModels(service.id);
      setDiscovered(models);
      setMessage(models.length ? "" : "The server listed no speech models. You can still enter a model ID.");
    } catch (err) {
      setMessage(String(err));
    } finally {
      setBusy(false);
    }
  };
  const apply = async () => {
    if (!draft) return;
    setBusy(true);
    try {
      await save({ speechEndpointId: draft.id, speechServer: {
        id: draft.id, baseUrl: draft.baseUrl.trim(), apiKeyEnv: draft.apiKeyEnv.trim(), model: draft.model.trim(),
      } });
      // A key or URL path change can leave the displayed host and model unchanged.
      setChoices(await speechEndpointChoices());
      setMessage("");
    } catch (err) {
      setMessage(String(err));
    } finally {
      setBusy(false);
    }
  };
  return <>
    <div className="ow-qr-fields-row ow-qr-fields-row--cloud">
      <label className="ow-qr-field">
        <span className="ow-qr-field-label">Speech service</span>
        <select className="ow-qr-select" value={service.id} disabled={locked} onChange={e => select(e.target.value)}>
          {choices.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
        </select>
      </label>
      {draft ? <>
        <label className="ow-qr-field">
          <span className="ow-qr-field-label">Model ID</span>
          <input className="ow-qr-select" value={draft.model} list={modelList} disabled={locked}
            onChange={e => setDraft({ ...draft, model: e.target.value })} />
          <datalist id={modelList}>
            {discovered.map(model => <option key={model} value={model} />)}
          </datalist>
        </label>
        {service.discovery && <button className="ow-btn ow-btn--neutral ow-btn--sm" type="button"
          disabled={locked || !saved} title={saved ? "Ask this server for speech models" : "Apply server settings to list models"}
          onClick={() => void refresh()}>List models</button>}
      </> : <>
        <label className="ow-qr-field">
          <span className="ow-qr-field-label">Cloud model</span>
          <select className="ow-qr-select" value={selectedModelId} disabled={locked}
            onChange={e => void save({ selectedModelId: e.target.value })}>
            {Array.from(new Set([...service.models, selectedModelId])).map(model => <option key={model}>{model}</option>)}
          </select>
        </label>
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={openKeys}>API keys…</button>
      </>}
    </div>
    {service.id === "cohere" && <label className="ow-qr-field">
      <span className="ow-qr-field-label">Transcript style</span>
      <select className="ow-qr-select" disabled={locked || style === null} value={style ?? ""}
        onChange={event => void changeStyle(event.currentTarget.value as CoreSettings["transcript_style"])}>
        {style === null && <option value="" disabled>Loading…</option>}
        <option value="clean">Clean · Omit filler words and repetitions</option>
        <option value="verbatim">Verbatim · Keep every word</option>
      </select>
    </label>}
    {draft && <div className="ow-qr-fields-row ow-qr-fields-row--cloud">
      <label className="ow-qr-field">
        <span className="ow-qr-field-label">Server URL</span>
        <input className="ow-qr-select" type="url" value={draft.baseUrl} disabled={locked} placeholder="https://host/v1"
          onChange={e => { setDiscovered([]); setDraft({ ...draft, baseUrl: e.target.value }); }} />
      </label>
      <label className="ow-qr-field">
        <span className="ow-qr-field-label">API key variable (optional)</span>
        <input className="ow-qr-select" value={draft.apiKeyEnv} disabled={locked} placeholder="SPEECH_API_KEY"
          onChange={e => { setDiscovered([]); setDraft({ ...draft, apiKeyEnv: e.target.value }); }} />
      </label>
      <button type="button" className="ow-btn ow-btn--primary ow-btn--sm" onClick={() => void apply()}
        disabled={locked || !draft.baseUrl.trim() || !draft.model.trim()}>Apply server</button>
    </div>}
    {discovered.length > 0 && draft && <label className="ow-qr-field">
      <span className="ow-qr-field-label">Available models</span>
      <select className="ow-qr-select" value={discovered.includes(draft.model) ? draft.model : ""} disabled={locked}
        onChange={e => setDraft({ ...draft, model: e.target.value })}>
        <option value="" disabled>Choose a model…</option>
        {discovered.map(model => <option key={model}>{model}</option>)}
      </select>
    </label>}
    {saved && service.credentialProvider && <div className="ow-row ow-row--wrap" style={{ gap: "8px" }}>
      <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={locked} onClick={openKeys}>API keys…</button>
      <span className="ow-muted">Save a key for this speech server.</span>
    </div>}
    <span className="ow-muted">{speechDestination}{draft && (!saved || draft.model !== selectedModelId)
      ? " Apply server settings to change the active destination or model." : ""}</span>
    {message && <span className="ow-muted" role="status">{message}</span>}
  </>;
}
