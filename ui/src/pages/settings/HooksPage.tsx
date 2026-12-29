import { useEffect, useState } from "react";
import { Copy, Filter, Pencil, Play, Plus, Terminal, Trash2, Webhook } from "lucide-react";
import { Badge, Modal, SegmentedControl, SettingTile, Switch } from "../../components";
import {
  deleteHook,
  getHooks,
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

export function HooksPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { onNotify } = ctx;
  const [state, setState] = useKept<HooksState | null>("hooks", null);
  const [draft, setDraft] = useState<HookItem | null>(null);
  const [error, setError] = useState("");
  const [busyId, setBusyId] = useState("");

  const run = async (work: () => Promise<HooksState>, failed: string) => {
    try {
      const next = await work();
      setState(next);
      return next;
    } catch (err) {
      onNotify("error", `${failed}: ${String(err)}`);
      return null;
    }
  };

  useEffect(() => {
    void run(getHooks, "Could not load hooks");
    // Results arrive while the page is open.
    const timer = window.setInterval(() => {
      void getHooks().then(setState).catch(() => {});
    }, 5000);
    return () => window.clearInterval(timer);
  }, []);

  const test = async (hook: HookItem) => {
    setBusyId(hook.item.id);
    const next = await run(() => testHook(hook.kind, hook.item.id), "Test failed");
    setBusyId("");
    const result = next?.recent[hook.item.id]?.[0];
    if (result) onNotify(result.ok ? "success" : "error", result.message);
  };

  const save = async () => {
    if (!draft) return;
    try {
      setState(await saveHook(draft));
      setDraft(null);
    } catch (err) {
      setError(String(err));
    }
  };

  const open = (hook: HookItem) => {
    setError("");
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
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => open(NEW_ITEMS[section.kind])}
              >
                <Plus size={13} /> Add {section.noun}
              </button>
            }
            fullWidthBody={items.length > 0}
          >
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
          </SettingTile>
        );
      })}

      {draft && (
        <HookEditor
          draft={draft}
          eventTypes={state?.event_types ?? []}
          error={error}
          onChange={setDraft}
          onClose={() => setDraft(null)}
          onSave={() => void save()}
          onCopySecret={(makeNew) => void copySecret(draft.item.id, makeNew)}
          onDelete={async () => {
            const next = await run(
              () => deleteHook(draft.kind, draft.item.id),
              "Could not delete"
            );
            if (next) setDraft(null);
          }}
        />
      )}
    </>
  );
}

function HookEditor({
  draft,
  eventTypes,
  error,
  onChange,
  onClose,
  onSave,
  onDelete,
  onCopySecret,
}: {
  draft: HookItem;
  eventTypes: HooksState["event_types"];
  error: string;
  onChange: (hook: HookItem) => void;
  onClose: () => void;
  onSave: () => void;
  onDelete: () => void;
  onCopySecret: (makeNew: boolean) => void;
}) {
  const set = (patch: Record<string, unknown>) => onChange(edit(draft, patch));
  const noun = SECTIONS.find((s) => s.kind === draft.kind)?.noun ?? "hook";
  const isNew = !draft.item.id;
  const usesProgram =
    draft.kind === "program" || (draft.kind === "filter" && draft.item.kind === "program");
  const url = "url" in draft.item ? draft.item.url : "";

  return (
    <Modal open title={isNew ? `Add ${noun}` : `Edit ${noun}`} onClose={onClose}>
      <div className="ow-list" style={{ gap: "12px" }}>
        <label className="ow-field">
          <span>Name</span>
          <input
            className="ow-input"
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
            <label className="ow-field">
              <span>Program</span>
              <input
                className="ow-input ow-mono"
                placeholder="Full path to a program on this computer"
                value={draft.item.program}
                onChange={(e) => set({ program: e.target.value })}
              />
            </label>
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
              value={url}
              onChange={(e) => set({ url: e.target.value })}
            />
          </label>
        )}

        {draft.kind === "program" && (
          <label className="ow-field">
            <span>Time limit in seconds</span>
            <input
              className="ow-input"
              type="number"
              min={1}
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
            <legend>When</legend>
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
              onClick={() => {
                if (window.confirm("Make a new secret? Your receiver will need it too.")) {
                  onCopySecret(true);
                }
              }}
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

        <div className="ow-row ow-row--between">
          {isNew ? (
            <span />
          ) : (
            <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm" onClick={onDelete}>
              <Trash2 size={13} /> Delete
            </button>
          )}
          <button type="button" className="ow-btn ow-btn--primary ow-btn--sm" onClick={onSave}>
            Save
          </button>
        </div>
      </div>
    </Modal>
  );
}
