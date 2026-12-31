import { useEffect, useRef, useState } from "react";
import { Plus, Puzzle } from "lucide-react";
import { Badge, EmptyState, Modal, SettingTile, StatusBanner, Switch, useConfirm } from "../../components";
import { formatRelativeTime } from "../../lib/format";
import {
  addPlugin,
  addPluginFromGithub,
  changePlugin,
  disablePlugins,
  getPlugins,
  type InstalledPlugin,
  type PluginChange,
  type PluginOption,
  type PluginsState,
} from "../../lib/ipc";
import { useKept } from "../../lib/useKept";
import type { SettingsSharedContext } from "./destinations";

const MAX_BYTES = 32 * 1024;

const STAGES: Record<string, string> = {
  before_cleanup: "Before cleanup",
  after_cleanup: "After cleanup",
};

function plain(err: unknown): string {
  return String(err).replace(/^Error: /, "");
}

/** "line_breaks" as people read it. */
function optionLabel(key: string): string {
  const words = key.replace(/_/g, " ");
  return words.charAt(0).toUpperCase() + words.slice(1);
}

export function PluginsPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { onNotify } = ctx;
  const [state, setState] = useKept<PluginsState | null>("plugins", null);
  const [url, setUrl] = useState("");
  const [busy, setBusy] = useState(false);
  const [detailsId, setDetailsId] = useState<string | null>(null);
  const { ask, confirmation } = useConfirm();
  const [trusting, setTrusting] = useState<InstalledPlugin | null>(null);
  const filePicker = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const load = () => {
      getPlugins()
        .then(setState)
        .catch((err) => onNotify("error", `Could not load plugins: ${plain(err)}`));
    };
    load();
    // Runs are added while the page is open.
    const timer = window.setInterval(load, 5000);
    return () => window.clearInterval(timer);
  }, [onNotify]);

  const add = async (work: () => Promise<PluginsState>) => {
    setBusy(true);
    try {
      const next = await work();
      const added = next.plugins[next.plugins.length - 1];
      setState(next);
      setUrl("");
      onNotify("success", `Added ${added.name}. Review its details before turning it on.`);
      setDetailsId(added.id);
    } catch (err) {
      onNotify("error", plain(err));
    } finally {
      setBusy(false);
    }
  };

  const change = async (plugin: InstalledPlugin, what: PluginChange) => {
    try {
      setState(await changePlugin(plugin, what));
      return true;
    } catch (err) {
      onNotify("error", plain(err));
      return false;
    }
  };

  const readFile = (file: File | undefined) => {
    if (!file) return;
    void add(async () => {
      if (!file.name.toLowerCase().endsWith(".py")) throw new Error("Choose one .py plugin file.");
      if (file.size > MAX_BYTES) throw new Error("Choose a plugin no larger than 32 KB.");
      return addPlugin(await file.text());
    });
  };

  const plugins = state?.plugins ?? [];
  const details = plugins.find((p) => p.id === detailsId) ?? null;

  return (
    <>
      {state?.paused && (
        <StatusBanner
          tone="warning"
          title="Plugins are paused"
          message="RustyWhisper was started with OPENWHISPER_DISABLE_PLUGINS. Start it without that to use them."
        />
      )}

      <div
        onDragOver={(e) => e.preventDefault()}
        onDrop={(e) => {
          e.preventDefault();
          readFile(e.dataTransfer.files[0]);
        }}
      >
        <SettingTile
          icon={<Plus size={17} className="ow-ic-blue" />}
          title="Add a plugin"
          description="A plugin is one Python file that changes dictated words or responds to events. It stays off until you turn it on. Needs Python 3.9 or later on this computer."
        >
          <form
            className="ow-row ow-row--wrap"
            style={{ gap: "8px" }}
            onSubmit={(e) => {
              e.preventDefault();
              void add(() => addPluginFromGithub(url));
            }}
          >
            <input
              className="ow-input"
              style={{ flex: "1 1 260px" }}
              placeholder="https://github.com/owner/plugin"
              aria-label="GitHub address of a plugin"
              value={url}
              onChange={(e) => setUrl(e.target.value)}
            />
            <button
              type="submit"
              className="ow-btn ow-btn--primary ow-btn--sm"
              disabled={busy || !url.trim()}
            >
              {busy ? "Adding…" : "Add from GitHub"}
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              disabled={busy}
              onClick={() => filePicker.current?.click()}
            >
              Choose file…
            </button>
            <input
              ref={filePicker}
              type="file"
              accept=".py"
              hidden
              onChange={(e) => {
                readFile(e.target.files?.[0]);
                e.target.value = "";
              }}
            />
          </form>
        </SettingTile>
      </div>

      <SettingTile
        icon={<Puzzle size={17} className="ow-ic-purple" />}
        title="Installed plugins"
        description="They run in this order, after your own text filters."
        fullWidthBody
        trailing={
          plugins.some((p) => p.enabled) ? (
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() =>
                disablePlugins()
                  .then(setState)
                  .catch((err) => onNotify("error", plain(err)))
              }
            >
              Turn all off
            </button>
          ) : undefined
        }
      >
        {!state ? null : plugins.length === 0 ? (
          <EmptyState
            icon={<Puzzle size={20} />}
            title="No plugins yet"
            hint="Add one above to review its code and options."
          />
        ) : (
          plugins.map((plugin) => {
            const last = plugin.runs[0];
            return (
              <div key={plugin.id} className="ow-row ow-row--between ow-sd-subcard">
                <div style={{ minWidth: 0 }}>
                  <strong>{plugin.name}</strong>
                  <div className="ow-muted" style={{ fontSize: "12px" }}>
                    {plugin.description}
                  </div>
                  {last && (
                    <div style={{ marginTop: "4px" }}>
                      <Badge size="sm" tone={last.ok ? "neutral" : "danger"}>
                        {last.result}, {formatRelativeTime(last.at)}
                      </Badge>
                    </div>
                  )}
                </div>
                <div className="ow-row" style={{ gap: "10px" }}>
                  <button
                    type="button"
                    className="ow-btn ow-btn--neutral ow-btn--sm"
                    onClick={() => setDetailsId(plugin.id)}
                  >
                    Details
                  </button>
                  <Switch
                    checked={plugin.enabled}
                    label={plugin.name}
                    onChange={(on) =>
                      on ? setTrusting(plugin) : void change(plugin, { kind: "turn_off" })
                    }
                  />
                </div>
              </div>
            );
          })
        )}
      </SettingTile>

      {details && (
        <PluginDetails
          key={details.digest}
          plugin={details}
          onClose={() => setDetailsId(null)}
          onSave={async (options) => {
            if (await change(details, { kind: "options", options })) {
              onNotify("success", "Options saved");
            }
          }}
          onRemove={async () => {
            if (!await ask({ title: `Remove ${details.name}?`, message: "This removes the plugin and its saved options.",
              action: "Remove plugin", danger: true })) return;
            if (await change(details, { kind: "remove" })) setDetailsId(null);
          }}
        />
      )}

      {confirmation}
      <Modal
        open={trusting !== null}
        title={`Turn on ${trusting?.name ?? ""}?`}
        onClose={() => setTrusting(null)}
        footer={
          <>
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              onClick={() => setTrusting(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary"
              onClick={() => {
                if (trusting) void change(trusting, { kind: "turn_on" });
                setTrusting(null);
              }}
            >
              Trust and turn on
            </button>
          </>
        }
      >
        <p>
          This code runs with your account's permissions. It can read files, start programs and
          send data over the network, including what you dictate.
        </p>
        <p className="ow-muted">Only turn on plugins you trust. You can read the code in Details.</p>
      </Modal>
    </>
  );
}

function PluginDetails({
  plugin,
  onClose,
  onSave,
  onRemove,
}: {
  plugin: InstalledPlugin;
  onClose: () => void;
  onSave: (options: Record<string, PluginOption>) => Promise<void>;
  onRemove: () => Promise<void>;
}) {
  const [options, setOptions] = useState(plugin.options);
  const keys = Object.keys(plugin.options);
  const changed = keys.some((key) => options[key] !== plugin.options[key]);
  const set = (key: string, value: PluginOption) => setOptions({ ...options, [key]: value });

  return (
    <Modal
      open
      wide
      title={plugin.name}
      subtitle={`Version ${plugin.version}`}
      onClose={onClose}
      footer={
        <>
          <button
            type="button"
            className="ow-btn ow-btn--danger-outline ow-modal__aside"
            onClick={() => void onRemove()}
          >
            Remove
          </button>
          <button type="button" className="ow-btn ow-btn--neutral" onClick={onClose}>
            Close
          </button>
          {keys.length > 0 && (
            <button
              type="button"
              className="ow-btn ow-btn--primary"
              disabled={!changed}
              onClick={() => void onSave(options)}
            >
              Save options
            </button>
          )}
        </>
      }
    >
      <div className="ow-plugin">
        <p>{plugin.description}</p>
        <dl className="ow-plugin__facts">
          <dt>From</dt>
          <dd>{plugin.origin}</dd>
          <dt>Runs</dt>
          <dd>{plugin.triggers.map((t) => STAGES[t] ?? t).join(", ")}</dd>
          <dt>SHA-256</dt>
          <dd className="ow-mono">{plugin.digest}</dd>
        </dl>

        {keys.length > 0 && (
          <>
            <h4>Options</h4>
            <p className="ow-muted">Saved as plain text. Keep passwords and keys out.</p>
            {keys.map((key) => {
              const value = options[key];
              const range = plugin.ranges[key];
              return typeof value === "boolean" ? (
                <div key={key} className="ow-row ow-row--between">
                  <span>{optionLabel(key)}</span>
                  <Switch
                    checked={value}
                    label={optionLabel(key)}
                    onChange={(next) => set(key, next)}
                  />
                </div>
              ) : (
                <label key={key} className="ow-field">
                  <span className="ow-field__label">
                    {optionLabel(key)}
                    {range ? ` (${range[0]} to ${range[1]})` : ""}
                  </span>
                  <input
                    className="ow-input"
                    type={typeof value === "number" ? "number" : "text"}
                    min={range?.[0]}
                    max={range?.[1]}
                    value={value}
                    onChange={(e) =>
                      set(
                        key,
                        typeof value === "number"
                          ? Math.trunc(Number(e.target.value) || 0)
                          : e.target.value
                      )
                    }
                  />
                </label>
              );
            })}
          </>
        )}

        <details>
          <summary>View code</summary>
          <pre className="ow-plugin__code">{plugin.source}</pre>
        </details>

        <h4>Runs since RustyWhisper started</h4>
        {plugin.runs.length === 0 ? (
          <p className="ow-muted">None yet.</p>
        ) : (
          <ul className="ow-plugin__runs">
            {plugin.runs.map((run, at) => (
              <li key={`${run.at}-${at}`}>
                <span>{new Date(run.at).toLocaleTimeString()}</span>
                <span>{STAGES[run.trigger] ?? run.trigger}</span>
                <span className={run.ok ? "" : "ow-plugin__failed"}>{run.result}</span>
                <span>{run.elapsed_ms} ms</span>
              </li>
            ))}
          </ul>
        )}
      </div>
    </Modal>
  );
}
