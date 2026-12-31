import { useEffect, useRef, useState, type MutableRefObject } from "react";
import { Copy, Filter, Pencil, Play, Plus, Terminal, Trash2, Webhook } from "lucide-react";
import { Badge, Modal, SegmentedControl, SettingTile, Switch } from "../../components";
import {
  deleteHook,
  getHooks,
  hookNeedsHttps,
  pickActionProgram,
  saveHook,
  testHook,
  webhookSecret,
  type HookItem,
  type HookKind,
  type HooksState,
} from "../../lib/ipc";
import { useKept } from "../../lib/useKept";
import type { SettingsSharedContext } from "./destinations";

const NEW_ITEMS: { [K in HookKind]: Extract<HookItem, { kind: K }> } = {
  webhook: {
    kind: "webhook",
    item: { id: "", name: "", url: "", events: ["transcription.completed"], enabled: true },
  },
  program: {
    kind: "program",
    item: {
      id: "",
      name: "",
      program: "",
      args: [],
      events: ["transcription.completed"],
      enabled: true,
      timeout_s: 30,
    },
  },
  filter: {
    kind: "filter",
    item: {
      id: "",
      name: "",
      kind: "http",
      stage: "after_cleanup",
      url: "",
      program: "",
      args: [],
      timeout_ms: 1500,
      enabled: true,
    },
  },
};

const SECTIONS: ReadonlyArray<{
  kind: HookKind;
  title: string;
  noun: string;
  icon: React.ReactNode;
  description: string;
}> = [
  {
    kind: "webhook",
    title: "Webhooks",
    noun: "webhook",
    icon: <Webhook size={17} className="ow-ic-blue" />,
    description: "Send app events to an address you choose. Each delivery is signed.",
  },
  {
    kind: "program",
    title: "Programs",
    noun: "program",
    icon: <Terminal size={17} className="ow-ic-green" />,
    description: "Run a program on this computer when something happens. Events arrive on its input.",
  },
  {
    kind: "filter",
    title: "Text filters",
    noun: "filter",
    icon: <Filter size={17} className="ow-ic-purple" />,
    description: "Change your words before they are pasted. If a filter fails, your words stay as they were.",
  },
];

/** The saved hooks of one kind, in the shape `saveHook` takes. */
function itemsOf(state: HooksState, kind: HookKind): HookItem[] {
  if (kind === "webhook") return state.webhooks.map((item) => ({ kind, item }));
  if (kind === "program") return state.programs.map((item) => ({ kind, item }));
  return state.filters.map((item) => ({ kind, item }));
}

function summary(hook: HookItem): string {
  if (hook.kind === "webhook") return hook.item.url;
  if (hook.kind === "program") return hook.item.program;
  const target = hook.item.kind === "http" ? hook.item.url : hook.item.program;
  return `${hook.item.stage === "before_cleanup" ? "Before" : "After"} cleanup · ${target}`;
}

/** Change fields of a hook without losing which kind it is. */
function edit(hook: HookItem, patch: Record<string, unknown>): HookItem {
  return { ...hook, item: { ...hook.item, ...patch } } as HookItem;
}

const limits: Record<HookKind, number> = { webhook: 20, program: 20, filter: 10 };
const normalButton = "ow-btn ow-btn--neutral ow-btn--sm";
type LeaveHook = MutableRefObject<null | ((leave: () => void) => void)>;

export function LeasedFilters({ leases, onOpen, now = Date.now() / 1000 }: {
  leases: HooksState["leases"];
  onOpen: () => void;
  now?: number;
}) {
  return <div className="ow-list">
    <strong>Added by your programs</strong>
    {leases.filter(item => item.expires_at > now).map(item => (
      <div className="ow-row ow-row--wrap ow-row--between" key={item.id}>
        <span className="ow-mono" style={{overflowWrap:"anywhere"}}>{item.url}</span>
        <span className="ow-muted">
          {item.stage === "before_cleanup" ? "Before" : "After"} AI cleanup · ends in {Math.ceil(item.expires_at - now)} s
        </span>
      </div>
    ))}
    <span className="ow-muted">
      With Change dictated text enabled, programs on this computer can add a filter for one minute at a time.
    </span>
    <button type="button" className="ow-sd-link" style={{alignSelf:"flex-start"}} onClick={onOpen}>Open API &amp; MCP</button>
  </div>;
}

export function HookHistory({ rows, kind }: { rows: HooksState["recent"][string]; kind: HookKind }) {
  const label = kind === "webhook" ? "deliveries" : "runs";
  return <div className="ow-list" aria-label={"Recent " + label}>
    <strong>Recent {label}</strong>
    {!rows.length && <span className="ow-muted">No {label} yet.</span>}
    {rows.slice(0, 5).map((row, i) => {
      const time = new Date(row.at);
      const what = row.event_type === "webhook.test" ? "Test" : row.event_type || (row.ok ? "Ran" : "Failed");
      return <div key={i} className="ow-row ow-row--wrap" style={{gap:"8px", overflowWrap:"anywhere"}}>
        <time dateTime={row.at} className="ow-muted">{Number.isNaN(time.getTime()) ? row.at : time.toLocaleTimeString()}</time>
        <Badge size="sm" tone={row.ok ? "success" : "danger"}>{what}</Badge>
        <span>{row.message}</span>
      </div>;
    })}
  </div>;
}

export function HooksPage({ ctx, leave }: { ctx: SettingsSharedContext; leave?: LeaveHook }) {
  const { onNotify } = ctx;
  const [state, setState] = useKept<HooksState | null>("hooks", null);
  const [draft, setDraft] = useState<HookItem | null>(null);
  const [baseline, setBaseline] = useState<HookItem | null>(null);
  const [confirm, setConfirm] = useState<"discard" | "delete" | "rotate" | null>(null);
  const [saving, setSaving] = useState(false);
  const pendingExit = useRef<null | (() => void)>(null);
  const revision = useRef(0);
  const [error, setError] = useState("");
  const [busyId, setBusyId] = useState("");

  const run = async (work: () => Promise<HooksState>, failed: string) => {
    try {
      const next = await work();
      revision.current++;
      setState(next);
      return next;
    } catch (err) {
      onNotify("error", `${failed}: ${String(err)}`);
      return null;
    }
  };

  useEffect(() => {
    let closed = false;
    let timer: number;
    async function refresh(first = false) {
      const before = revision.current;
      try {
        const next = await getHooks();
        if (!closed && before === revision.current) setState(next);
      } catch (err) {
        if (!closed && first) onNotify("error", "Could not load hooks. " + String(err));
      } finally {
        if (!closed) timer = window.setTimeout(refresh, 1000);
      }
    }
    void refresh(true);
    return () => { closed = true; window.clearTimeout(timer); };
  }, []);

  const test = async (hook: HookItem) => {
    setBusyId(hook.item.id);
    const next = await run(() => testHook(hook.kind, hook.item.id), "Test failed");
    setBusyId("");
    const result = next?.recent[hook.item.id]?.[0];
    if (result) onNotify(result.ok ? "success" : "error", result.message);
  };

  const finish = () => {
    setConfirm(null);
    setDraft(null);
    const next = pendingExit.current;
    pendingExit.current = null;
    next?.();
  };
  const dirty = JSON.stringify(draft) !== JSON.stringify(baseline);
  const close = (next?: () => void) => {
    if (saving) return;
    pendingExit.current = next ?? null;
    if (draft && dirty) setConfirm("discard");
    else finish();
  };
  useEffect(() => {
    if (!leave) return;
    leave.current = close;
    return () => { leave.current = null; };
  });

  const save = async (thenTest = false) => {
    if (!draft || saving) return;
    setConfirm(null);
    setSaving(true);
    setError("");
    try {
      if (dirty || !thenTest) {
        const next = await saveHook(draft);
        revision.current++;
        setState(next);
        setBaseline(draft);
      }
      if (thenTest) await test(draft);
      else finish();
    } catch (err) {
      pendingExit.current = null;
      setError(String(err));
    } finally {
      setSaving(false);
    }
  };

  const open = (hook: HookItem) => {
    setError("");
    setBaseline(hook);
    setDraft(hook);
  };

  const copySecret = async (id: string, makeNew: boolean) => {
    try {
      await navigator.clipboard.writeText(await webhookSecret(id, makeNew));
      onNotify("success", makeNew ? "New secret copied" : "Secret copied");
    } catch (err) {
      onNotify("error", `Could not copy the secret: ${String(err)}`);
    }
  };

  return (
    <>
      {SECTIONS.map((section) => {
        const items = state ? itemsOf(state, section.kind) : [];
        return (
          <SettingTile
            key={section.kind}
            icon={section.icon}
            title={section.title}
            description={section.description}
            trailing={
              <div className="ow-row" style={{gap:8}}>
              <span className="ow-muted">{items.length} / {limits[section.kind]}</span>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={!state || items.length >= limits[section.kind]}
                onClick={() => open(NEW_ITEMS[section.kind])}
              >
                <Plus size={13} /> Add {section.noun}
              </button>
              </div>
            }
            fullWidthBody
          >
            {state && !items.length && <span className="ow-muted">No {section.title.toLowerCase()} yet.</span>}
            {items.length > 0 && (
              <div className="ow-list">
                {items.map((hook) => {
                  const last = state?.recent[hook.item.id]?.[0];
                  return (
                    <div
                      key={hook.item.id}
                      className="ow-row ow-row--between ow-row--wrap ow-sd-subcard"
                    >
                      <div style={{ minWidth: 0, flex: "1 1 220px" }}>
                        <strong style={{ fontSize: "13px" }}>{hook.item.name}</strong>
                        <div className="ow-muted" style={{ fontSize: "11.5px", marginTop: "2px" }}>
                          {summary(hook)}
                        </div>
                        {last && (
                          <Badge size="sm" tone={last.ok ? "success" : "danger"}>
                            {last.message}
                          </Badge>
                        )}
                      </div>
                      <div className="ow-row" style={{ gap: "6px" }}>
                        {hook.kind !== "filter" && (
                          <button
                            type="button"
                            className="ow-btn ow-btn--neutral ow-btn--sm"
                            disabled={busyId === hook.item.id}
                            onClick={() => void test(hook)}
                          >
                            <Play size={12} /> {busyId === hook.item.id ? "Testing…" : "Test"}
                          </button>
                        )}
                        <button
                          type="button"
                          className="ow-btn ow-btn--ghost ow-btn--icon"
                          aria-label={`Edit ${hook.item.name}`}
                          onClick={() => open(hook)}
                        >
                          <Pencil size={13} />
                        </button>
                        <Switch
                          checked={hook.item.enabled}
                          label={`Use ${hook.item.name}`}
                          onChange={(enabled) =>
                            void run(() => saveHook(edit(hook, { enabled })), "Could not save")
                          }
                        />
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
            {section.kind === "filter" && state &&
              <LeasedFilters leases={state.leases} onOpen={() => ctx.onNavigate("mcp", "Change dictated text")} />}
          </SettingTile>
        );
      })}

      {draft && confirm && (
        <HookConfirmation
          action={confirm}
          draft={draft}
          cancel={() => { pendingExit.current = null; setConfirm(null); }}
          save={() => void save()}
          proceed={async () => {
            if (confirm === "discard") return finish();
            setConfirm(null);
            setSaving(true);
            try {
              if (confirm === "rotate") return await copySecret(draft.item.id, true);
              const next = await run(() => deleteHook(draft.kind, draft.item.id), "Could not delete");
              if (next) finish();
            } finally {
              setSaving(false);
            }
          }}
        />
      )}
      {draft && !confirm && (
        <HookEditor
          draft={draft}
          busy={saving || busyId === draft.item.id && !!busyId}
          recent={state?.recent[draft.item.id] ?? []}
          eventTypes={state?.event_types ?? []}
          error={error}
          onChange={setDraft}
          onClose={() => close()}
          onSave={() => void save()}
          onTest={() => void save(true)}
          dirty={dirty}
          onCopySecret={(makeNew) => makeNew ? setConfirm("rotate") : void copySecret(draft.item.id, false)}
          onDelete={() => setConfirm("delete")}
        />
      )}
    </>
  );
}

function HookConfirmation({ action, draft, cancel, save, proceed }: {
  action: "delete" | "discard" | "rotate";
  draft: HookItem;
  cancel: () => void;
  save: () => void;
  proceed: () => void;
}) {
  const title = action === "rotate" ? "Make a new signing secret?" :
    action === "delete" ? "Delete " + draft.kind + "?" : "Unsaved " + draft.kind;
  const consequences = {
    webhook: "RustyWhisper will stop sending to it and forget its signing secret.",
    program: "RustyWhisper will stop running it.",
    filter: "Your words will no longer pass through it.",
  };
  return <Modal open title={title} onClose={cancel} footer={<>
    <button type="button" autoFocus className="ow-btn ow-btn--neutral" onClick={cancel}>Cancel</button>
    <button type="button" className={"ow-btn " + (action === "delete" ? "ow-btn--danger" : action === "rotate" ? "ow-btn--primary" : "ow-btn--neutral")} onClick={proceed}>
      {action === "rotate" ? "Make new secret" : action === "delete" ? "Delete" : "Discard"}
    </button>
    {action === "discard" && <button type="button" className="ow-btn ow-btn--primary" onClick={save}>Save</button>}
  </>}>
    {action === "rotate" ? "Your receiver will need the new secret to check signatures." :
      action === "delete" ? "Delete “" + draft.item.name + "”? " + consequences[draft.kind] :
        "Save your changes to this " + draft.kind + " before leaving?"}
  </Modal>;
}

function HookEditor({
  draft,
  recent,
  busy,
  dirty,
  eventTypes,
  error,
  onChange,
  onClose,
  onSave,
  onTest,
  onDelete,
  onCopySecret,
}: {
  draft: HookItem;
  recent: HooksState["recent"][string];
  busy: boolean;
  dirty: boolean;
  eventTypes: HooksState["event_types"];
  error: string;
  onChange: (hook: HookItem) => void;
  onClose: () => void;
  onSave: () => void;
  onTest: () => void;
  onDelete: () => void;
  onCopySecret: (makeNew: boolean) => void;
}) {
  const set = (patch: Record<string, unknown>) => onChange(edit(draft, patch));
  const noun = SECTIONS.find((s) => s.kind === draft.kind)?.noun ?? "hook";
  const isNew = !draft.item.id;
  const usesProgram =
    draft.kind === "program" || (draft.kind === "filter" && draft.item.kind === "program");
  const url = "url" in draft.item ? draft.item.url : "";
  const [warning, setWarning] = useState(false);
  const [pickerError, setPickerError] = useState("");
  useEffect(() => {
    setWarning(false);
    if (usesProgram || !/^http:\/\//i.test(url.trim())) return;
    let current = true;
    const timer = setTimeout(() => {
      void hookNeedsHttps(url).then(show => {
        if (current) setWarning(show);
      }).catch(() => { if (current) setWarning(true); });
    }, 150);
    return () => { current = false; clearTimeout(timer); };
  }, [url, usesProgram]);
  const chooseProgram = async () => {
    setPickerError("");
    try {
      const path = await pickActionProgram();
      if (path) set({ program: path });
    } catch (err) {
      setPickerError(String(err));
    }
  };

  return (
    <Modal open title={isNew ? `Add ${noun}` : `Edit ${noun}`} onClose={onClose} footer={<>
      {!isNew && (
        <button type="button" className="ow-btn ow-btn--danger-outline ow-modal__aside" disabled={busy} onClick={onDelete}>
          <Trash2 size={13} /> Delete
        </button>
      )}
      <button type="button" className="ow-btn ow-btn--neutral" disabled={busy} onClick={onClose}>Cancel</button>
      <button type="button" className="ow-btn ow-btn--primary" disabled={busy} onClick={onSave}>Save</button>
    </>}>
      <div className="ow-list" inert={busy} style={{ gap: "12px" }}>
        <label className="ow-field">
          <span>Name</span>
          <input
            className="ow-input"
            maxLength={80}
            value={draft.item.name}
            onChange={(e) => set({ name: e.target.value })}
          />
        </label>

        {draft.kind === "filter" && (
          <>
            <SegmentedControl
              compact
              value={draft.item.kind}
              onChange={(kind) => set({ kind })}
              options={[
                { value: "http", label: "Web address" },
                { value: "program", label: "Program" },
              ]}
            />
            <SegmentedControl
              compact
              value={draft.item.stage}
              onChange={(stage) => set({ stage })}
              options={[
                { value: "before_cleanup", label: "Before cleanup" },
                { value: "after_cleanup", label: "After cleanup" },
              ]}
            />
          </>
        )}

        {usesProgram && "program" in draft.item ? (
          <>
            <div className="ow-action-path">
              <label className="ow-field">
                <span>Program</span>
                <input
                  className="ow-input ow-mono"
                  placeholder="Full path to a program on this computer"
                  value={draft.item.program}
                  onChange={(e) => set({ program: e.target.value })}
                />
              </label>
              <button type="button" className={normalButton} onClick={() => void chooseProgram()}>Choose…</button>
            </div>
            {pickerError && <span role="alert">{pickerError}</span>}
            <label className="ow-field">
              <span>Arguments, one per line (optional)</span>
              <textarea
                className="ow-input ow-mono"
                rows={2}
                value={draft.item.args.join("\n")}
                onChange={(e) => set({ args: e.target.value.split("\n") })}
              />
            </label>
          </>
        ) : (
          <label className="ow-field">
            <span>Address</span>
            <input
              className="ow-input ow-mono"
              placeholder="https://"
              maxLength={2000}
              value={url}
              onChange={(e) => set({ url: e.target.value })}
            />
          </label>
        )}
        {warning && !usesProgram && <span role="status" className="ow-muted">
          Sent unencrypted. Use https:// for addresses outside your network.
        </span>}

        {draft.kind === "program" && (
          <label className="ow-field">
            <span>Time limit in seconds</span>
            <input
              className="ow-input"
              type="number"
              min={1}
              max={300}
              value={draft.item.timeout_s}
              onChange={(e) => set({ timeout_s: Math.max(1, Number(e.target.value)) })}
            />
          </label>
        )}
        {draft.kind === "filter" && (
          <>
            <label className="ow-field">
              <span>Time limit in milliseconds</span>
              <input
                className="ow-input"
                type="number"
                min={100}
                max={5000}
                step={100}
                value={draft.item.timeout_ms}
                onChange={(e) => set({ timeout_ms: Math.max(100, Number(e.target.value)) })}
              />
            </label>
            <p className="ow-muted" style={{ fontSize: "12px", margin: 0 }}>
              Your words arrive as JSON. Answer {'{"text": "…"}'} to change them, or{" "}
              {'{"cancel": true}'} to stop them being pasted.
            </p>
          </>
        )}

        {draft.kind !== "filter" && (
          <fieldset className="ow-field" style={{ border: 0, padding: 0, margin: 0 }}>
            <legend style={{ padding: 0, marginBottom: "6px" }}>When</legend>
            {eventTypes.map(([type, about]) => (
              <label key={type} className="ow-row" style={{ gap: "8px", fontSize: "12.5px" }}>
                <input
                  type="checkbox"
                  checked={draft.item.events.includes(type)}
                  onChange={(e) =>
                    set({
                      events: e.target.checked
                        ? [...draft.item.events, type]
                        : draft.item.events.filter((x) => x !== type),
                    })
                  }
                />
                {about}
              </label>
            ))}
          </fieldset>
        )}

        {draft.kind === "webhook" && !isNew && (
          <div className="ow-row ow-row--wrap" style={{ gap: "8px" }}>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => onCopySecret(false)}
            >
              <Copy size={12} /> Copy signing secret
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--sm"
              onClick={() => onCopySecret(true)}
            >
              Make a new secret
            </button>
          </div>
        )}

        {error && (
          <p role="alert" style={{ color: "var(--ow-danger, #d33)", fontSize: "12.5px", margin: 0 }}>
            {error}
          </p>
        )}

        {!isNew && draft.kind !== "filter" && <>
          <button type="button" className={normalButton} onClick={onTest}>
            <Play size={12} /> {dirty ? "Save and test" : draft.kind === "webhook" ? "Send test" : "Run test"}
          </button>
          <HookHistory rows={recent} kind={draft.kind} />
        </>}
      </div>
    </Modal>
  );
}
