import { useEffect, useRef, useState, type MutableRefObject } from "react";
import { Clipboard, Globe, MessageSquare, Mic, Plus, Server, Terminal, WandSparkles, Zap } from "lucide-react";
import { HotkeyCaptureInput, Modal, SegmentedControl, SettingTile, Switch } from "../../components";
import {
  actionLibrary, voiceRoutingStatus, copyActionSecret, deleteAutomationAction, detectHotkeyConflicts,
  hookNeedsHttps, listCleanupProfiles, listInstalledAgents, listTransforms, pickActionProgram, pickFolder,
  saveActionEdit, setActionEnabled, tryActionEdit,
  type ActionEdit, type ActionLibrary, type ActionOutput, type ActionParams, type ActionPreset,
  type InstalledAgentInfo, type SavedAction, type SavedActionKind, type TestAutomationActionResult,
} from "../../lib/ipc";
import { useKept } from "../../lib/useKept";
import type { SettingsSharedContext } from "./destinations";

const kinds = {
  clipboard: [Clipboard, "Copy your words to the clipboard."],
  open_link: [Globe, "Open a web address or a new chat with your words filled in."],
  program: [Terminal, "Run a program with your words on its input."],
  webhook: [Server, "Send your words to a web address in a signed request."],
  agent: [WandSparkles, "Start a session or ask a coding agent for a quick answer."],
  channel: [MessageSquare, "Send your words to a listening Claude Code session."],
  scripts: [Zap, "Broadcast to scripts is unavailable because the recipients cannot be verified."],
} as const;
const agents = [
  ["claude_code", "Claude Code", "CC"], ["codex", "Codex", "Cx"], ["opencode_cli", "OpenCode", "OC"],
] as const;
const agentName = (id?: string) => id === "remote_host"
  ? "Paired host" : agents.find(([key]) => key === id)?.[1] ?? "Coding agent";

function pairedAgentParams(params: ActionParams): ActionParams {
  if (params.agent !== "remote_host") return params;
  return { ...params, mode: "ask", surface: "auto",
    output: !params.output || params.output === "none" ? "scratchpad" : params.output };
}
const agentSample = "Say hello in one short sentence.";
const sampleWords = "What's on my calendar tomorrow?";
const availableAgent = (found: InstalledAgentInfo[], id: string) =>
  found.some((a) => (a.id === id || a.id === id + "-cli") && a.available);

export function preferredAgent(found: InstalledAgentInfo[], previous: string) {
  const available = agents.filter(([id]) => availableAgent(found, id));
  return available.find(([id]) => id === previous)?.[0] ?? available[0]?.[0] ?? "";
}

export function changeAgentFields(a: SavedAction, changes: ActionParams): SavedAction {
  const params = pairedAgentParams({ ...a.params, ...changes });
  if (params.agent === "opencode_cli" && params.surface === "app") params.surface = "auto";
  const next = { ...a, params };
  if (a.id === "agent" && params.agent !== a.params.agent) {
    const before = agentName(a.params.agent);
    const after = agentName(params.agent);
    if (a.description === "Coding tasks for " + before) next.description = "Coding tasks for " + after;
    if (a.spoken_names.length === 1 && a.spoken_names[0] === before) next.spoken_names = [after];
  }
  return next;
}

export function presetDraft(preset: ActionPreset, actions: SavedAction[], agent: string): SavedAction {
  const used = new Set(actions.flatMap((a) => [a.name, ...a.spoken_names]).map((v) => v.trim().toLowerCase()));
  let name = preset.name;
  for (let n = 2; used.has(name.toLowerCase()); n++) name = preset.name + " " + n;
  const identified = preset.id === "agent";
  const selected = agent || preset.params.agent;
  const label = agentName(selected);
  return {
    id: identified ? "agent" : "", name, kind: preset.kind, enabled: true,
    shaping: preset.shaping, params: preset.kind === "agent" ? pairedAgentParams({ ...preset.params, agent: selected }) : preset.params,
    description: identified ? "Coding tasks for " + label : "", hotkey: "",
    spoken_names: identified && !used.has(label.toLowerCase()) ? [label] : [],
  };
}
const outputs = { none: "Nowhere", paste: "Paste it where I was", scratchpad: "Scratchpad", notice: "A notice", clipboard: "Clipboard" };
const normal = "ow-btn ow-btn--neutral ow-btn--sm";
const primary = "ow-btn ow-btn--primary ow-btn--sm";
type Choice = { id: string; name: string };
type Leave = MutableRefObject<null | ((leave: () => void) => void)>;

function KindIcon({ kind }: { kind: SavedActionKind }) {
  const Icon = kinds[kind][0];
  return <span className={`ow-action-icon ow-action-icon--${kind}`}><Icon size={16} /></span>;
}

export function actionSummary(a: SavedAction) {
  const p = a.params;
  const destination = p.output && p.output !== "none" ? " · " + outputs[p.output] : "";
  if (a.kind === "agent") return p.mode === "ask" ? `Ask ${agentName(p.agent)} for a quick answer${destination}`
    : `Start a session with ${agentName(p.agent)}${p.new_folder ? " in a new folder" : ""}`;
  if (a.kind === "program") return (p.program?.split(/[/\\]/).pop() || "Choose a program") + destination;
  if (a.kind === "open_link" || a.kind === "webhook") {
    try {
      const url = new URL(p.template ?? p.url ?? "");
      if (a.kind === "webhook") return `Send to ${url.host}${destination}`;
      if (url.protocol === "claude:") return "Open a new Claude chat";
      if (url.protocol === "codex:") return "Open a new ChatGPT chat";
      return "Open " + url.host;
    } catch { return "Check the address"; }
  }
  return kinds[a.kind][1];
}

export function trialFeedback(result: TestAutomationActionResult) {
  const message = result.message || (result.ok ? "Action completed." : "Action failed.");
  const output = result.output?.trim().replace(/\r\n?/g, "\n") || "";
  const shown = Array.from(output.split("\n").slice(0, 6).join("\n")).slice(0, 500).join("").trimEnd();
  return {
    failed: !result.ok && !result.canceled,
    text: output ? message + "\n" + shown + (output === shown ? "" : "…") : message,
  };
}

export function linkPreview(template: string, sample: string) {
  if (!template) return "";
  if (!template.includes("{text}")) return "Add {text} where your words should go.";
  try {
    const url = new URL(template);
    if (!["https:", "http:"].includes(url.protocol)
      && !(url.protocol === "codex:" && url.hostname === "new" && ["", "/"].includes(url.pathname))
      && !(url.protocol === "claude:" && url.hostname === "claude.ai" && url.pathname === "/new")) {
      return "Choose a web address or a supported chat link.";
    }
  } catch { return "Enter a valid link."; }
  const value = encodeURIComponent(sample).replace(/[!'()*]/g, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase());
  return "Opens " + template.replaceAll("{text}", value);
}

function Shortcut({ id, label, value, change, error, capture }: {
  capture?: boolean;
  id?: string; label: string; value: string; change: (s: string) => void; error: (s: string) => void;
}) {
  const check = async (text: string) => {
    try {
      const result = await detectHotkeyConflicts(text, id);
      const conflict = result.conflicts.find((item) => item.severity === "error");
      if (conflict) return error(conflict.message);
      error("");
      change(text);
    } catch (e) { error(String(e)); }
  };
  return <div className="ow-action-shortcut">
    <HotkeyCaptureInput bindingId={id} label={label} value={value} captureOnMount={capture} onChange={(s) => void check(s)} />
    <button className={normal} disabled={!value} onClick={() => { error(""); change(""); }}>Clear</button>
  </div>;
}

function AgentChoices({ selected, found, choose, host }: {
  host?: string;
  selected: string; found: InstalledAgentInfo[] | null; choose: (id: string) => void;
}) {
  return <div className="ow-action-agents">
    {agents.map(([id, name, mark]) => {
      const available = found && availableAgent(found, id);
      return <button key={id} aria-pressed={id === selected} disabled={!available} onClick={() => choose(id)}>
        <b>{mark}</b><span>{name}<small>{!found ? "Checking…" : available ? "Found" : "Not found"}</small></span>
      </button>;
    })}
    {(host || selected === "remote_host") && <button aria-pressed={selected === "remote_host"}
      disabled={!host} onClick={() => choose("remote_host")}>
      <b><Server size={15} /></b><span>Paired host<small>{host || "Pair a computer first"}</small></span>
    </button>}
  </div>;
}

function pairedHost(ctx: SettingsSharedContext) {
  const status = ctx.remoteStatus;
  return status?.pairedHostName?.trim() || status?.pairedHostAddress || undefined;
}

function AgentFields({ a, found, awareness, params, chooseFolder, inline, host, openStyles }: {
  host?: string;
  a: SavedAction; found: InstalledAgentInfo[] | null; awareness: boolean;
  params: (p: ActionParams) => void; chooseFolder: () => void; inline?: boolean;
  openStyles: () => void;
}) {
  const p = a.params;
  const textInput = (key: "model" | "folder") => inline
    ? { defaultValue: p[key] ?? "", onBlur: (e: React.FocusEvent<HTMLInputElement>) => {
        const value = e.target.value.trim();
        if (value !== (p[key] ?? "")) params({ [key]: value });
      } }
    : { value: p[key] ?? "", onChange: (e: React.ChangeEvent<HTMLInputElement>) => params({ [key]: e.target.value }) };
  return <>
      <AgentChoices selected={p.agent ?? ""} host={host} found={found} choose={(agent) => params({ agent })} />
      {p.agent && p.agent !== "remote_host" && found && !availableAgent(found, p.agent) &&
        <small className="ow-action-warning">{agentName(p.agent)} wasn’t found on this computer.</small>}
      {p.agent === "remote_host" && <small>{host
        ? "Quick answers send your request to " + host + " for processing after approval."
        : "Pair a computer in Remote engine to use this action."}</small>}
      <strong>When you finish speaking</strong>
      <SegmentedControl ariaLabel="Agent mode" value={p.mode ?? "handoff"} options={[
        { value: "handoff", label: "Open a session", disabled: p.agent === "remote_host" }, { value: "ask", label: "Quick answer" },
      ]} onChange={(mode) => params({ mode })} />
      {p.mode === "ask" ? <div className="ow-action-fields">
        <label>Answer goes to<select className="ow-select" value={p.output ?? "scratchpad"}
          onChange={(e) => params({ output: e.target.value as ActionOutput })}>
          {Object.entries(outputs).filter(([id]) => id !== "none").map(([id, title]) => <option key={id} value={id}>{title}</option>)}
        </select></label>
        <label>Model (optional)<input className="ow-input" maxLength={120} {...textInput("model")} /></label>
      </div> : <>
        <SegmentedControl ariaLabel="Opens in" value={p.surface ?? "auto"} options={[
          { value: "auto", label: "Auto" }, { value: "app", label: "App", disabled: p.agent === "opencode_cli" },
          { value: "terminal", label: "Terminal" },
        ]} onChange={(surface) => params({ surface })} />
        <small>{p.surface === "terminal" || p.agent === "opencode_cli"
          ? "The agent starts work right away in a terminal."
          : p.surface === "app" ? "Review your words in the app before sending them."
          : "Opens the app when available. In a terminal, the agent starts work right away."}</small>
        <div className="ow-row ow-row--between">Create a new folder for each request
          <Switch label="Create a new folder" checked={!!p.new_folder} onChange={(new_folder) => params({ new_folder })} />
        </div>
        {!p.new_folder && <div className="ow-action-path"><label>Working folder<input className="ow-input"
          placeholder="Optional" {...textInput("folder")} /></label>
          <button className={normal} onClick={chooseFolder}>Choose…</button></div>}
      </>}
      <div className="ow-row ow-row--between">Include what I’ve selected
        <Switch label="Include selected text" checked={!!p.include_selection} onChange={(include_selection) => params({ include_selection })} />
      </div>
      {p.include_selection && <small>Includes the app name and selected text in your request when available.</small>}
      {p.include_selection && !awareness && <small className="ow-action-warning">Turn on app awareness to include selections.{" "}
        <button className="ow-sd-link" onClick={openStyles}>Open Apps &amp; styles</button></small>}
  </>;
}

function ActionEditor({ action, found, ctx, leave, onCancel, onSave }: {
  action: ActionEdit; found: InstalledAgentInfo[] | null; ctx: SettingsSharedContext;
  leave: Leave; onCancel: () => void; onSave: (a: SavedAction, keepOpen?: boolean) => void;
}) {
  const [a, set] = useState(action.draft);
  const p = a.params;
  const patch = (part: Partial<SavedAction>) => set((current) => ({ ...current, ...part }));
  const params = (part: ActionParams) => set((current) => ({ ...current, params: { ...current.params, ...part } }));
  const [sample, setSample] = useState(a.id === "agent" ? agentSample : sampleWords);
  const words = sample.trim() || sampleWords;
  const [status, setStatus] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [trial, setTrial] = useState<AbortController | null>(null);
  const [profiles, setProfiles] = useState<Choice[]>([]);
  const [transforms, setTransforms] = useState<Choice[]>([]);
  const [discard, setDiscard] = useState<null | (() => void)>(null);
  const [rotate, setRotate] = useState(false);
  const [warnHttp, setWarnHttp] = useState(false);
  const mode = a.shaping.split(":")[0];
  const choices = mode === "profile" ? profiles : transforms;
  const draft = { ...a, name: a.name.trim(), spoken_names: a.spoken_names.map((v) => v.trim()).filter(Boolean),
    params: { ...p, args: p.args?.map(s => s.trim()).filter(Boolean) } };
  const edit = { baseline: action.baseline, draft };
  const name = useRef<HTMLInputElement>(null);

  useEffect(() => () => trial?.abort(), [trial]);

  useEffect(() => {
    setWarnHttp(false);
    if (!p.url || !/^http:\/\//i.test(p.url.trim())) return;
    let current = true;
    const address = p.url.trim();
    const timer = setTimeout(() => {
      void hookNeedsHttps(address).catch(() => true).then(warn => { if (current) setWarnHttp(warn); });
    }, 150);
    return () => { current = false; clearTimeout(timer); };
  }, [p.url]);

  const tryDraft = async () => {
    const pending = new AbortController();
    setTrial(pending);
    setStatus("Trying…");
    setError("");
    try {
      const result = trialFeedback(await tryActionEdit(edit, words, pending.signal));
      setStatus(result.failed ? "" : result.text);
      setError(result.failed ? result.text : "");
    } catch (e) {
      setStatus("");
      setError(String(e));
    } finally {
      setTrial(null);
    }
  };

  useEffect(() => {
    name.current?.focus({ preventScroll: true });
    void Promise.all([listCleanupProfiles(), listTransforms()]).then(([library, items]) => {
      setProfiles(library.profiles); setTransforms(items);
    }).catch((e) => setError(String(e)));
  }, []);

  useEffect(() => {
    leave.current = (next) => {
      if (busy) return;
      if (JSON.stringify(action.draft) !== JSON.stringify(a)) setDiscard(() => next);
      else next();
    };
    return () => { leave.current = null; };
  }, [a, action, busy, leave]);

  const run = async (work: () => Promise<void>) => {
    setError(""); setBusy(true);
    try { await work(); } catch (e) { setError(String(e)); } finally { setBusy(false); }
  };
  const save = (next?: () => void) => void run(async () => {
    trial?.abort();
    setDiscard(null);
    const saved = await saveActionEdit(edit);
    onSave(saved);
    next?.();
  });
  const secret = (renew: boolean) => void run(async () => {
    setRotate(false);
    let id = a.id;
    if (!action.baseline) {
      const saved = await saveActionEdit(edit);
      set(saved);
      onSave(saved, true);
      id = saved.id;
    }
    try { await copyActionSecret(id, renew); }
    catch (err) {
      setError((action.baseline ? "" : "Webhook saved. ") + "Couldn’t copy the signing secret. " + String(err));
      return;
    }
    ctx.onNotify("success", renew ? "New signing secret copied. Update your service." : "Signing secret copied.");
  });
  const choose = (program: boolean) => void run(async () => {
    const path = await (program ? pickActionProgram() : pickFolder());
    if (path) params(program ? { program: path } : { folder: path });
  });
  const output = (label: string) => <label>{label}<select className="ow-select" value={p.output}
    onChange={(e) => params({ output: e.target.value as ActionOutput })}>
    {Object.entries(outputs).map(([id, title]) => <option key={id} value={id}>{title}</option>)}
  </select></label>;
  return <div className="ow-action-card ow-action-editor" inert={busy} aria-busy={busy}>
    <div className="ow-action-head"><KindIcon kind={a.kind} /><div>
      <strong>{action.baseline ? "Edit " + action.baseline.name : "New action"}</strong>
      <small>{kinds[a.kind][1]}</small>
    </div></div>
    <label>Name<input ref={name} className="ow-input" maxLength={80} value={a.name} onChange={(e) => patch({ name: e.target.value })} /></label>
    {a.kind === "open_link" && <>
      <label>Link<input className="ow-input" maxLength={2000} value={p.template} placeholder="https://example.com/?q={text}"
        onChange={(e) => params({ template: e.target.value })} /></label>
      <small>{linkPreview(p.template ?? "", words) || "Use {text} to insert your words."}</small>
    </>}
    {a.kind === "webhook" && <>
      <label>Address<input className="ow-input" placeholder="https://example.com/hooks/openwhisper" value={p.url}
        onChange={(e) => params({ url: e.target.value })} /></label>
      {warnHttp && <small className="ow-action-warning">HTTP sends your words without encryption.</small>}
      <div className="ow-action-fields">{output("Reply goes to")}
        <div>Signing secret
          {action.baseline ? <div className="ow-row ow-row--wrap">
            <button className={normal} disabled={busy || !!trial} onClick={() => secret(false)}>Copy secret</button>
            <button className={normal} disabled={busy || !!trial} onClick={() => setRotate(true)}>New secret</button>
          </div> : <div><button className={normal} disabled={busy || !!trial || !p.url?.trim()} onClick={() => secret(false)}>Save &amp; copy secret</button></div>}
          <small>Your service uses this secret to verify each signed request.
            {!action.baseline && " Tests before saving use a temporary secret."}</small>
        </div>
      </div>
    </>}
    {a.kind === "program" && <>
      <div className="ow-action-path">
        <label>Program<input className="ow-input" value={p.program} placeholder="Choose a program or script"
          onChange={(e) => params({ program: e.target.value })} /></label>
        <button className={normal} onClick={() => choose(true)}>Choose…</button>
      </div>
      <small>Your words arrive on standard input. The program runs directly without a shell.</small>
      <label>Arguments (one per line)<textarea className="ow-textarea" rows={3} value={p.args?.join("\n") ?? ""}
        placeholder={"--flag\nvalue"} onChange={(e) => params({ args: e.target.value.split("\n") })} /></label>
      <div className="ow-action-fields">{output("Output goes to")}
        <label>Time limit (seconds)<input className="ow-input" type="number" min={1} max={300}
          value={p.timeout_s || ""} onChange={(e) => params({ timeout_s: Number(e.target.value) })} /></label>
      </div>
    </>}
    {a.kind === "channel" && <small>If no Claude Code session is listening, your words are copied instead.{" "}
      <button className="ow-sd-link" onClick={() => ctx.onNavigate("mcp")}>Set up the channel</button></small>}
    {a.kind === "agent" && <AgentFields a={a} found={found} host={pairedHost(ctx)} awareness={ctx.core.app_context_enabled}
      openStyles={() => ctx.onNavigate("styles")}
      params={(changes) => set((current) => changeAgentFields(current, changes))} chooseFolder={() => choose(false)} />}
    <strong>Your words</strong>
    <SegmentedControl ariaLabel="Your words" value={mode} options={[
      { value: "cleanup", label: "Cleaned up" }, { value: "raw", label: "Raw" },
      { value: "profile", label: "Profile", disabled: !profiles.length },
      { value: "transform", label: "Transform", disabled: !transforms.length },
    ]} onChange={(v) => patch({ shaping: v === "profile" ? v + ":" + profiles[0].id : v === "transform" ? v + ":" + transforms[0].id : v })} />
    {(mode === "profile" || mode === "transform") && <select className="ow-select" aria-label="Saved formatter"
      value={a.shaping} onChange={(e) => patch({ shaping: e.target.value })}>
      {!choices.some((item) => mode + ":" + item.id === a.shaping) && <option value={a.shaping}>Choose an available {mode}</option>}
      {choices.map((item) => <option key={item.id} value={mode + ":" + item.id}>{item.name}</option>)}
    </select>}
    <small>{mode === "raw" ? "Use only your dictionary and snippets." : mode === "cleanup" ? "Use your usual AI cleanup whenever it’s on." :
      mode === "profile" ? "Format your words with this cleanup profile." : "Apply this transform after cleanup."}</small>
    <strong>How you start it</strong>
    <Shortcut id={a.id ? "action:" + a.id : undefined} label="Shortcut (optional)" value={a.hotkey} change={(hotkey) => patch({ hotkey })} error={setError} />
    <label>Spoken names (comma separated)<input className="ow-input" placeholder="Claude, ask Claude" value={a.spoken_names.join(",")}
      onChange={(e) => patch({ spoken_names: e.target.value.split(",") })} /></label>
    <label>What it’s for<input className="ow-input" maxLength={300} value={a.description} placeholder="Helps Route by voice choose this action"
      onChange={(e) => patch({ description: e.target.value })} /></label>
    <div className="ow-action-path"><label>Sample words<input className="ow-input" value={sample} onChange={(e) => setSample(e.target.value)} /></label>
      {trial ? <button className={normal} onClick={() => trial.abort()}>Stop test</button> :
        <button className={normal} disabled={busy || a.kind === "scripts"} onClick={() => void tryDraft()}>Try it</button>}</div>
    {status && <small role="status">{status}</small>}
    {error && <small role="alert" className="ow-action-warning">{error}</small>}
    <div className="ow-row ow-row--wrap ow-action-footer">
      <button className={normal} disabled={busy} onClick={onCancel}>Cancel</button>
      <button className={primary} disabled={busy || !!trial} onClick={() => save()}>Save action</button>
    </div>
    <Modal open={!!discard} title="Save your changes?" onClose={() => setDiscard(null)}
      footer={<><button className="ow-btn ow-btn--neutral" onClick={() => setDiscard(null)}>Cancel</button>
        <button className="ow-btn ow-btn--neutral" onClick={() => discard?.()}>Discard</button>
        <button className="ow-btn ow-btn--primary" onClick={() => save(discard ?? undefined)}>Save action</button></>}>
      {a.name || "This action"} has unsaved changes.
    </Modal>
    <Modal open={rotate} title="Make a new signing secret?" onClose={() => setRotate(false)}
      footer={<><button className="ow-btn ow-btn--neutral" onClick={() => setRotate(false)}>Cancel</button>
        <button className="ow-btn ow-btn--primary" onClick={() => secret(true)}>Make new secret</button></>}>
      Your service will need the new secret before it accepts requests again.
    </Modal>
  </div>;
}

export function ActionsPage({ ctx, leave }: { ctx: SettingsSharedContext; leave: Leave }) {
  const [data, setData, dataKnown] = useKept<ActionLibrary>("actions", { actions: [], presets: [] });
  const [view, setView] = useState<"list" | "gallery" | ActionEdit>("list");
  const [found, setFound] = useKept<InstalledAgentInfo[] | null>("action_agents", null);
  const [agent, setAgent] = useState(() => found ? preferredAgent(found, "") : "");
  const [remove, setRemove] = useState<SavedAction | null>(null);
  const [error, setError] = useState("");
  const top = useRef<HTMLDivElement>(null);
  const refresh = () => actionLibrary().then(setData).catch((e) => setError(String(e)));
  const scan = (again = false) => {
    if (again) setFound(null);
    void listInstalledAgents(again).then((list) => {
      setFound(list);
      setAgent((previous) => preferredAgent(list, previous));
    }).catch((e) => { setFound([]); setError(String(e)); });
  };
  useEffect(() => { void refresh(); scan(); }, []);
  useEffect(() => { top.current?.scrollIntoView({ block: "start" }); }, [view]);
  const [routeMessage, setRouteMessage] = useState("");
  useEffect(() => {
    let current = true;
    setRouteMessage("");
    if (ctx.core.voice_routing_enabled) {
      void voiceRoutingStatus().then(
        (status) => { if (current) setRouteMessage(status.message); },
        (e) => { if (current) setRouteMessage(String(e)); },
      );
    }
    return () => { current = false; };
  }, [ctx.core.voice_routing_enabled, ctx.core.voice_routing_confirm_on_dictation, ctx.core.typesafe_enabled, ctx.settings.routeByVoiceHotkey, data]);
  const special = data.actions.find((a) => a.id === "agent" && a.kind === "agent");
  const actions = data.actions.filter((a) => a !== special);
  const full = data.actions.length >= 50;
  const add = (preset: ActionPreset) => setView({ baseline: null, draft: presetDraft(preset, data.actions, agent) });
  const [saving, setSaving] = useState(false);
  const [capture, setCapture] = useState(false);
  const [message, setMessage] = useState("");
  const [trial, setTrial] = useState<AbortController | null>(null);
  useEffect(() => () => trial?.abort(), [trial, view, special]);
  useEffect(() => { if (capture) setCapture(false); }, [capture]);

  const saveAgent = async (draft: SavedAction) => {
    if (saving || trial) return;
    setSaving(true);
    setMessage("");
    setError("");
    try {
      const saved = await saveActionEdit({ baseline: special ?? null, draft });
      setData((current) => ({ ...current, actions: [saved, ...current.actions.filter((a) => a.id !== saved.id)] }));
      if (!special) {
        setCapture(true);
        setMessage("Now press the shortcut you’d like to use.");
      } else if (saved.hotkey !== special.hotkey) {
        setMessage(saved.hotkey ? "Press " + saved.hotkey + ", say what you need, and press it again." :
          "Shortcut removed. Route by voice and the API can still use it.");
      }
    } catch (e) {
      setError(String(e));
      // Restore failed inline edits, including uncontrolled folder/model fields.
      await refresh();
    } finally {
      setSaving(false);
    }
  };

  const tryAgent = async (action: SavedAction) => {
    const controller = new AbortController();
    setTrial(controller);
    setError("");
    setMessage("Trying…");
    try {
      const result = trialFeedback(await tryActionEdit({ baseline: action, draft: action }, agentSample, controller.signal));
      setMessage(result.failed ? "" : result.text);
      setError(result.failed ? result.text : "");
    } catch (e) {
      setMessage("");
      setError(String(e));
    } finally {
      setTrial(null);
    }
  };

  const toggle = (a: SavedAction, enabled: boolean) => {
    void setActionEnabled(a.id, enabled).then(refresh).catch((e) => setError(String(e)));
  };
  const card = (a: SavedAction) => <div key={a.id} className="ow-action-card">
    <div className="ow-action-head">
      <KindIcon kind={a.kind} /><div><strong>{a.name}</strong><small>{actionSummary(a)}</small></div>
      <Switch checked={a.enabled} label={a.name + " on"} onChange={(v) => toggle(a, v)} />
    </div>
    <div className="ow-action-links">
      <span className={a.hotkey ? "ow-action-chip" : "ow-muted"}>{a.hotkey || "No shortcut"}</span>
      {a.spoken_names[0] && <span className="ow-action-chip">Say “{a.spoken_names[0]}”</span>}
      <button className="ow-sd-link" aria-label={"Edit " + a.name} onClick={() => setView({ baseline: a, draft: a })}>Edit</button>
      <button className="ow-sd-link" aria-label={"Delete " + a.name} onClick={() => setRemove(a)}>Delete</button>
    </div>
  </div>;
  const preset = data.presets.find((p) => p.id === "agent");
  const own: ActionPreset = { id: "custom", name: "Your own link", params: { template: "" }, icon: "",
    kind: "open_link", description: "Open a web address or chat link with your words in it.", note: "", shaping: "cleanup" };
  const gallery = data.presets.filter((item) => item !== preset).flatMap((item) => item.id === "chatgpt-web" ? [item, own] : [item]);
  const addButton = <button className={primary} disabled={full} title={full ? "Delete an action to add another." : ""}
    onClick={() => setView("gallery")}><Plus size={14} />{actions.length ? "Add action" : "Add an action"}</button>;

  return <div ref={top} className="ow-actions">
    {view === "list" && dataKnown && (special ? <div className="ow-action-card ow-action-agent ow-action-editor" aria-busy={saving}>
      <div className="ow-action-head" inert={saving || !!trial}>
        <KindIcon kind="agent" /><div><strong>{special.name}</strong><small>{actionSummary(special)}</small></div>
        <Switch checked={special.enabled} label={special.name + " on"} onChange={(v) => toggle(special, v)} />
      </div>
      <div className="ow-action-inline" inert={saving || !!trial}>
        <AgentFields inline a={special} found={found} host={pairedHost(ctx)} awareness={ctx.core.app_context_enabled}
          openStyles={() => ctx.onNavigate("styles")}
          key={JSON.stringify([special.params.folder, special.params.model, error])}
          params={(changes) => void saveAgent(changeAgentFields(special, changes))}
          chooseFolder={() => void pickFolder().then((folder) => {
            if (folder) return saveAgent(changeAgentFields(special, { folder }));
          }).catch((e) => setError(String(e)))} />
        <Shortcut id={"action:" + special.id} label="Agent shortcut" value={special.hotkey} capture={capture}
          change={(hotkey) => void saveAgent({ ...special, hotkey })} error={setError} />
      </div>
      <div className="ow-row ow-row--wrap">
        {trial ? <button className={normal} onClick={() => trial.abort()}>Stop test</button> :
          <button className={normal} disabled={saving} title={"Sends “" + agentSample + "” to the agent"}
            onClick={() => void tryAgent(special)}>Try it</button>}
        <button className={normal} disabled={saving || !!trial}
          onClick={() => { setMessage(""); setError(""); setView({ baseline: special, draft: special }); }}>Customize</button>
        <button className="ow-sd-link" disabled={saving || !!trial} onClick={() => setRemove(special)}>Remove</button>
        <button className="ow-sd-link" disabled={!found || saving || !!trial} onClick={() => scan(true)}>Look again</button>
        {special.spoken_names[0] && <span className="ow-action-chip">Say “{special.spoken_names[0]}”</span>}
      </div>
      {message && <small role="status">{message}</small>}
    </div> : <div className="ow-action-card ow-action-agent" inert={saving}>
      <div className="ow-action-head"><KindIcon kind="agent" /><div>
        <strong>Agent hotkey</strong>
        <small>Press a shortcut, say what you need, and your coding agent takes it from there.</small>
      </div></div>
      <AgentChoices selected={agent} found={found} host={pairedHost(ctx)} choose={setAgent} />
      {agent === "remote_host" && <small>Quick answers only. You’ll be asked before sending your words to the paired computer.</small>}
      <div className="ow-row ow-row--wrap">
        <button className={normal} disabled={!preset || !agent || full || !found || (agent === "remote_host" && !pairedHost(ctx))}
          onClick={() => preset && void saveAgent(presetDraft(preset, data.actions, agent))}>Set it up</button>
        <button className="ow-sd-link" disabled={!found} onClick={() => scan(true)}>Look again</button>
        {found && !agent && <small>{pairedHost(ctx)
          ? "Select the paired host for quick answers or install a local agent."
          : "Install Claude Code, Codex or OpenCode to get started."}</small>}
      </div>
    </div>)}
    <div className="ow-row ow-row--between ow-row--wrap">
      <h3 className="ow-sd-group__title">Your actions</h3>
      {view === "list" && !!actions.length && addButton}
    </div>
    {error && <small role="alert" className="ow-action-warning">{error}</small>}
    {view === "list" ? <>
      {actions.length ? <div className="ow-action-grid">{actions.map(card)}</div> : !dataKnown ? null :
        <div className="ow-action-card ow-action-empty"><strong>No actions yet</strong>
          <small>Send what you say to a chat, a webhook or your own program.</small>{addButton}</div>}
      <SettingTile icon={<Mic size={17} className="ow-ic-blue" />} title="Route by voice"
        description="Use this shortcut and say an action’s name first. Review what goes to the judge before it chooses an action."
        checked={ctx.core.voice_routing_enabled} onCheckedChange={(v) => void ctx.onPatchCore({ voice_routing_enabled: v })} />
      <Shortcut id="routeByVoiceHotkey" label="Route by voice shortcut" value={ctx.settings.routeByVoiceHotkey}
        change={(routeByVoiceHotkey) => void ctx.onUpdateSettings({ routeByVoiceHotkey })} error={setError} />
      {ctx.core.voice_routing_enabled && <SettingTile title="Also check normal dictations"
        description="Check for an action name at the start on this computer. Review the matched words and destination before sending. Cancel discards that recording."
        checked={ctx.core.voice_routing_confirm_on_dictation}
        onCheckedChange={(v) => void ctx.onPatchCore({ voice_routing_confirm_on_dictation: v })} />}
      <div className="ow-row ow-row--between ow-row--wrap"><small>
        {ctx.core.voice_routing_enabled ? routeMessage : "Route by voice is off."}
      </small><button className="ow-sd-link" onClick={() => ctx.onNavigate("meeting_fast")}>Fast judgments</button></div>
    </> : view === "gallery" ? <>
      <div className="ow-row ow-row--between"><strong>Choose a starting point</strong>
        <button className="ow-sd-link" onClick={() => setView("list")}>Cancel</button></div>
      <div className="ow-action-grid">{gallery.map((item) => <button key={item.id}
        className="ow-action-card ow-action-head" aria-label={item.name} onClick={() => add(item)}
        disabled={item.kind === "scripts"}>
        <KindIcon kind={item.kind} /><span><strong>{item.name}</strong>
          <small>{item.kind === "scripts" ? kinds.scripts[1] : item.description}</small>
          {item.note && <small className="ow-action-warning">{item.note}</small>}</span>
      </button>)}</div>
    </> : <ActionEditor action={view} found={found} ctx={ctx} leave={leave} onCancel={() => setView("list")}
      onSave={(a, keepOpen) => {
        void refresh();
        setView(keepOpen ? { baseline: a, draft: a } : "list");
        const hint = a.hotkey ? "Press " + a.hotkey + " to start or stop." :
          a.spoken_names[0] ? "With Route by voice, say “" + a.spoken_names[0] + ", …”." :
          "Give it a shortcut or a spoken name to use it.";
        if (!keepOpen) ctx.onNotify("success", "Saved " + a.name + ". " + hint);
      }} />}
    <Modal open={!!remove} title="Delete action?" onClose={() => setRemove(null)}
      footer={<><button className="ow-btn ow-btn--neutral" onClick={() => setRemove(null)}>Cancel</button>
        <button className="ow-btn ow-btn--danger" onClick={() => {
          if (remove) void deleteAutomationAction(remove.id).then((ok) => {
            if (!ok) setError("Couldn’t delete " + remove.name);
            else if (remove.id === "agent") setAgent(preferredAgent(found ?? [], remove.params.agent ?? ""));
            return refresh();
          }).catch((e) => setError(String(e)));
          setRemove(null);
        }}>Delete</button></>}>
      Delete {remove?.name} and its shortcut?
    </Modal>
  </div>;
}
