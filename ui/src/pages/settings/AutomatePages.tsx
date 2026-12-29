import { useEffect, useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  Copy,
  Network,
  RefreshCw,
  Server,
  Shield,
} from "lucide-react";
import {
  Badge,
  Modal,
  SegmentedControl,
  SettingTile,
  StatusBanner,
  Switch,
} from "../../components";
import {
  copyMcpSetup,
  mcpConnections,
  clearMcpSubscriptions,
  type McpConnections,
  previewMcpSetup,
  type McpSetupKind,
  getRemoteStatus,
  getServerStatuses,
  grantRemoteSession,
  revokeRemoteSession,
  setServerEnabled,
  type BackgroundServerId,
  type CoreSettings,
} from "../../lib/ipc";
import { LocalMcpConfirmation } from "../../components/LocalMcpConfirmation";
import type { SettingsSharedContext } from "./destinations";
import preferences from "../../../../crates/ow-core/src/mcp_preferences.json";

const groups = [...new Set(preferences.map(p => p.group))].map(group => ({
  group, items: preferences.filter(p => p.group === group),
}));

function PreferencePermissions({ ctx }: { ctx: SettingsSharedContext }) {
  const [saving, setSaving] = useState(false);
  const enabled = ctx.settings.mcpAllowWriteTools;
  const allowed = (p: { key: string }) => ctx.core.mcp_writable_settings[p.key] === true;
  async function grant(items: { key: string }[], allow: boolean) {
    setSaving(true);
    try {
      await ctx.onPatchCore({ mcp_writable_settings: Object.fromEntries(items.map(p => [p.key, allow])) });
    } finally {
      setSaving(false);
    }
  }
  return (
    <div className="ow-mcp-prefs">
      <div className="ow-sd-home-row">
        <div className="ow-sd-home-row__text">
          <span className="ow-sd-home-row__label">Read app preferences</span>
          <span className="ow-sd-home-row__desc">
            Let assistants read the preferences listed below. Choose which ones they can change.
          </span>
        </div>
        <Switch checked={enabled} label="Read app preferences"
          onChange={v => void ctx.onUpdateSettings({ mcpAllowWriteTools: v })} />
      </div>
      <details>
        <summary>Preference changes · {enabled ? preferences.filter(allowed).length + " allowed" : "Needs read access"}</summary>
        <fieldset disabled={!enabled || saving} aria-label="Preference changes">
          <div className="ow-row ow-row--wrap">
            <button className="ow-btn ow-btn--neutral ow-btn--sm" type="button" onClick={() => void grant(preferences, true)}>Allow all</button>
            <button className="ow-btn ow-btn--neutral ow-btn--sm" type="button" onClick={() => void grant(preferences, false)}>Clear all</button>
          </div>
          {groups.map(({group, items}) => (
            <details key={group}>
              <summary>{group} · {items.filter(allowed).length} of {items.length}</summary>
              <label>
                <input type="checkbox" checked={items.every(allowed)}
                  ref={node => { if (node) node.indeterminate = items.some(allowed) && !items.every(allowed); }}
                  onChange={e => void grant(items, e.target.checked)} />
                Allow all {group}
              </label>
              {items.map(item => (
                <label key={item.key} title={item.effect}>
                  <input type="checkbox" checked={allowed(item)}
                    aria-label={"Allow agent changes to " + item.label}
                    onChange={e => void grant([item], e.target.checked)} />
                  {item.label}
                </label>
              ))}
            </details>
          ))}
        </fieldset>
      </details>
    </div>
  );
}

// 15. API & MCP (`mcp`) — Preserves a20-local-mcp-saved-content & a21-paired-host-frame
// ---------------------------------------------------------------------------

type AssistantTarget = Exclude<McpSetupKind, "token" | "curl">;
const copyLabels: Record<AssistantTarget, string> = {
  prompt: "Copy setup prompt",
  claude: "Copy Claude Code command",
  cursor: "Copy Cursor JSON",
  chatgpt: "Copy ChatGPT config",
};

/** What assistants may do beyond reading saved text. Each is checked on every request. */
const MCP_PERMISSIONS = [
  {
    key: "api_manage_personalization",
    label: "Manage personalization",
    detail: "Change dictionary words, snippets, app styles, languages and the Start profile.",
  },
  {
    key: "api_manage_cleanup_rules",
    label: "Manage learned cleanup rules",
    detail: "Add, change and remove rules that shape your cleaned text.",
  },
  {
    key: "api_live_events",
    label: "Read live events",
    detail: "See recording state and new dictations as they happen.",
  },
  {
    key: "mcp_events_enabled",
    label: "Push events",
    detail: "Send live events to addresses an assistant subscribes with.",
  },
  {
    key: "api_control_recording",
    label: "Start and stop dictation",
    detail: "Record with your microphone.",
  },
  {
    key: "api_control_meetings",
    label: "Control Meeting Mode",
    detail: "Start, edit and end meetings. AI insights still ask you each time.",
  },
  {
    key: "api_meeting_intelligence",
    label: "Act as Meeting Intelligence",
    detail: "Write cards, notes and reports as the meeting's agent.",
  },
  {
    key: "api_read_walkthroughs",
    label: "Read walkthroughs",
    detail: "Read saved walkthroughs and their screenshots.",
  },
  {
    key: "api_control_walkthroughs",
    label: "Control walkthroughs",
    detail: "Record walkthroughs and take screenshots.",
  },
  {
    key: "api_run_actions",
    label: "Run actions and transforms",
    detail: "Run your saved actions. Each delivery still asks you to confirm.",
  },
  {
    key: "api_agent_prompts",
    label: "Send words to coding agents",
    detail: "Let actions pass an assistant's words to your coding agents.",
  },
  {
    key: "api_text_filters",
    label: "Change dictated text",
    detail: "Let programs filter your words before they are pasted.",
  },
  {
    key: "api_control_app",
    label: "Control the app",
    detail: "Choose models and microphones, transcribe files and move windows.",
  },
] as const satisfies ReadonlyArray<{ key: keyof CoreSettings; label: string; detail: string }>;

const LIVE_ENDPOINTS = [
  ["GET", "/v1/events", "Follow live events"],
  ["GET", "/v1/live/state", "Read current activity"],
  ["GET", "/v1/actions", "List saved actions"],
  ["POST", "/v1/actions/{id}/run", "Run an action with text"],
  ["POST", "/v1/recording/start", "Start dictation, or use /stop and /cancel"],
  ["POST", "/v1/meetings/start", "Start a meeting, or use /pause, /resume, /end and /live"],
  ["POST", "/v1/meetings/intelligence/patch", "Update meeting notes, or use /context, /finalize and /reports/submit"],
  ["GET", "/v1/walkthroughs", "Read guides, or use /start, /snap, /finish and /cancel"],
  ["POST", "/v1/filters", "Register or renew a one-minute text filter"],
  ["POST", "/v1/window", "Show or minimize a window, open Scratchpad or switch tabs"],
  ["POST", "/v1/notify", "Show a notification"],
] as const;

function LiveConnections({ ctx, running, base, copy, copyExample, canCopy }: {
  ctx: SettingsSharedContext;
  running: boolean;
  base: string;
  copy: (text: string, label: string) => Promise<void>;
  copyExample: () => void;
  canCopy: boolean;
}) {
  const [status, setStatus] = useState<McpConnections>();
  const [clearing, setClearing] = useState(false);
  useEffect(() => {
    let closed = false;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      try {
        const result = await mcpConnections();
        if (!closed) setStatus(result);
      } catch {
        if (!closed) setStatus(undefined);
      } finally {
        if (!closed && running) timer = setTimeout(refresh, 3000);
      }
    }
    if (!clearing) void refresh();
    return () => { closed = true; clearTimeout(timer); };
  }, [running, clearing]);
  async function clear() {
    setClearing(true);
    try {
      const count = await clearMcpSubscriptions();
      setStatus(old => old && { ...old, subscriptions: 0 });
      ctx.onNotify("success", count ? `Cleared ${count} subscription${count === 1 ? "" : "s"}.` : "Nothing to clear.");
    } catch (err) {
      ctx.onNotify("error", `Could not clear subscriptions. ${String(err)}`);
    } finally {
      setClearing(false);
    }
  }
  const button = "ow-btn ow-btn--sm ow-btn--neutral";
  return (
    <div className="ow-mcp-connections">
      <section aria-label="Live API">
        <strong>Live API</strong>
        <span className="ow-muted">{!running ? "Off while MCP is off" : !status ? "Checking listeners…"
          : status.programs ? `${status.programs} program${status.programs === 1 ? "" : "s"} listening` : "No programs listening yet"}</span>
        {running && (
          <>
            <div className="ow-row ow-row--wrap">
              <code>{base}</code>
              <button type="button" className={button} onClick={() => void copy(base, "Live API address")}>Copy API address</button>
            </div>
            <details>
              <summary>Endpoints</summary>
              <p>Use the MCP access token as a Bearer header. Select an endpoint to copy its address.</p>
              {LIVE_ENDPOINTS.map(([method, path, hint]) => (
                <button key={path} type="button" className="ow-mcp-endpoint" onClick={() => void copy(base + path, "endpoint address")}>
                  <code>{method} {path}</code>{hint}
                </button>
              ))}
            </details>
            <div>
              <button type="button" className={button} disabled={!canCopy} onClick={copyExample}>Copy a curl example</button>
            </div>
            <span className="ow-muted">The example includes your access token. Keep it private.</span>
          </>
        )}
      </section>
      <section aria-label="MCP Events">
        <div className="ow-row ow-row--between ow-row--wrap">
          <strong>MCP Events</strong>
          {!!status?.subscriptions && (
            <button type="button" className={button} onClick={() => void clear()} disabled={clearing}
              title="Forget all subscriptions and their signing secrets">Clear subscriptions</button>
          )}
        </div>
        <span className="ow-muted">{status?.subscriptions
          ? `${status.subscriptions} subscription${status.subscriptions === 1 ? "" : "s"}`
          : status ? "No subscriptions yet" : "Checking subscriptions…"}</span>
        {(!running || !ctx.core.mcp_events_enabled || !ctx.core.api_live_events) &&
          <span className="ow-muted">Delivery needs MCP, Read live events and Push events turned on.</span>}
      </section>
      <section aria-label="Claude Code channel">
        <strong>Claude Code channel</strong>
        <span className="ow-muted">{!running ? "Needs MCP on" : !status ? "Checking sessions…"
          : status.channels ? `${status.channels} session${status.channels === 1 ? "" : "s"} connected` : "No sessions connected"}</span>
        {status && (
          <details>
            <summary>Set up the channel</summary>
            <p>Merge this entry into a trusted project’s .mcp.json. Keep your other servers. The entry contains a local path and no access token.</p>
            <pre className="ow-sd-code-box">{status.channelConfig}</pre>
            <button type="button" className={button} onClick={() => void copy(status.channelConfig, "channel entry")}>Copy .mcp.json entry</button>
            <p>Run this command in that project’s folder. Only enable development channels you trust.</p>
            <pre className="ow-sd-code-box">{status.channelCommand}</pre>
            <button type="button" className={button} onClick={() => void copy(status.channelCommand, "launch command")}>Copy command</button>
            <p className="ow-muted">Programs can send words to your coding agents only when you grant that permission.</p>
          </details>
        )}
      </section>
    </div>
  );
}

export function McpPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { core, onPatchCore, settings, onUpdateSettings, onNotify, remoteStatus, serverStatuses } = ctx;
  const [scope, setScope] = useState<"local" | "host">("local");
  const [assistantWhere, setAssistantWhere] = useState<"local" | "remote">("local");
  const [assistantTarget, setAssistantTarget] = useState<AssistantTarget>("claude");
  const [previewOpen, setPreviewOpen] = useState(true);
  const [advancedOpen, setAdvancedOpen] = useState(false);

  const [mcpConfirmOpen, setMcpConfirmOpen] = useState(false);
  const [hostMcpConfirmOpen, setHostMcpConfirmOpen] = useState(false);
  const [busy, setBusy] = useState<Record<string, boolean>>({});

  const mcpRunning = Boolean(serverStatuses?.mcpServer.running);
  const historyApiRunning = Boolean(serverStatuses?.historyApi.running);
  const mcpPort = settings.mcpPort || 8767;
  const mcpUrl = serverStatuses?.mcpServer.running
    ? `${serverStatuses.mcpServer.url}/mcp`
    : `http://127.0.0.1:${mcpPort}/mcp`;
  const localSetup = scope === "local" && assistantWhere === "local" && mcpRunning;
  const canCopy = localSetup && !busy.mcp_server && !busy.copy;
  const [assistantSnippet, setAssistantSnippet] = useState("");
  useEffect(() => {
    setAssistantSnippet("");
    if (!localSetup || !previewOpen) return;
    let cancelled = false;
    void previewMcpSetup(assistantTarget).then(
      (text) => { if (!cancelled) setAssistantSnippet(text); },
      () => { if (!cancelled) setAssistantSnippet("Preview unavailable."); },
    );
    return () => { cancelled = true; };
  }, [assistantTarget, localSetup, previewOpen, mcpUrl]);

  const pairedHost = remoteStatus?.pairedHostName || settings.remotePairedHost;

  const copyText = async (value: string, label: string) => {
    try {
      await navigator.clipboard.writeText(value);
      onNotify("success", `Copied ${label}`);
    } catch {
      onNotify("warning", "Clipboard unavailable");
    }
  };

  const toggleServer = async (server: BackgroundServerId, enabled: boolean, label: string) => {
    setBusy((prev) => ({ ...prev, [server]: true }));
    try {
      const res = await setServerEnabled(server, enabled);
      ctx.setServerStatuses(await getServerStatuses());
      if (server === "mcp_server") {
        await onUpdateSettings({ mcpSessionActive: res.running });
      }
      onNotify("success", res.message || `${label} ${res.running ? "started" : "stopped"}`);
    } catch (err) {
      onNotify("error", `Failed to toggle ${label}: ${String(err)}`);
    } finally {
      setBusy((prev) => ({ ...prev, [server]: false }));
    }
  };

  const copySetup = async (kind: McpSetupKind) => {
    if (!canCopy) return;
    setBusy((prev) => ({ ...prev, copy: true }));
    try {
      await copyMcpSetup(kind, mcpUrl);
      onNotify("success", kind === "token" ? "Access token copied." : "Setup copied with your access token.");
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setBusy((prev) => ({ ...prev, copy: false }));
    }
  };

  return (
    <>
      {/* Paired-Host Scope Switch (a21-paired-host-frame) */}
      {pairedHost && (
        <SegmentedControl
          fullWidth
          value={scope}
          onChange={setScope}
          options={[
            { value: "local", label: "This computer", detail: mcpRunning ? "Running" : "Stopped" },
            {
              value: "host",
              label: pairedHost,
              detail: remoteStatus?.mcpGrant.active ? "Authorized (15m)" : "Not authorized",
            },
          ]}
        />
      )}

      {/* Paired-Host MCP Frame */}
      {pairedHost && scope === "host" && (
        <SettingTile
          icon={<Network size={17} className="ow-ic-blue" />}
          title={`Paired computer: ${pairedHost}`}
          description="Read-only, time-limited (15 min) MCP access to saved history on your paired Remote Engine host. Always starts off by default."
          badge={
            <Badge
              size="sm"
              tone={remoteStatus?.mcpGrant.active ? "success" : "neutral"}
              dot={remoteStatus?.mcpGrant.active}
            >
              {remoteStatus?.mcpGrant.active ? "Authorized session active" : "Not authorized"}
            </Badge>
          }
        >
          {remoteStatus?.mcpGrant.active && remoteStatus.mcpGrant.expiresAt && (
            <div className="ow-muted" style={{ fontSize: "12px" }}>
              Read-only host MCP session active until{" "}
              <strong>{new Date(remoteStatus.mcpGrant.expiresAt).toLocaleTimeString()}</strong>
              {remoteStatus.mcpGrant.port ? ` (port :${remoteStatus.mcpGrant.port})` : ""}.
            </div>
          )}
          <div className="ow-row ow-row--wrap" style={{ gap: "8px" }}>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              disabled={Boolean(busy["host_mcp"])}
              onClick={async () => {
                setBusy((p) => ({ ...p, host_mcp: true }));
                try {
                  const fresh = await getRemoteStatus();
                  ctx.setRemoteStatus(fresh);
                  onNotify(
                    "info",
                    fresh.mcpGrant.active
                      ? `${pairedHost} MCP session is active`
                      : `${pairedHost} MCP session is not active`
                  );
                } finally {
                  setBusy((p) => ({ ...p, host_mcp: false }));
                }
              }}
            >
              <RefreshCw size={13} />
              Check host MCP status
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              disabled={Boolean(busy["host_mcp"])}
              onClick={() => setHostMcpConfirmOpen(true)}
            >
              Start authorized host session…
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--danger-outline ow-btn--sm"
              disabled={Boolean(busy["host_mcp"]) || !remoteStatus?.mcpGrant.active}
              onClick={async () => {
                setBusy((p) => ({ ...p, host_mcp: true }));
                try {
                  const fresh = await revokeRemoteSession("mcp");
                  ctx.setRemoteStatus(fresh);
                  onNotify("info", `Ended MCP session for ${pairedHost}`);
                } finally {
                  setBusy((p) => ({ ...p, host_mcp: false }));
                }
              }}
            >
              End host session
            </button>
          </div>
        </SettingTile>
      )}

      {/* Local MCP Server Session (a20-local-mcp-saved-content) */}
      {scope === "local" && (
        <>
          <div className={`ow-sd-mcp-bar ${mcpRunning ? "ow-sd-mcp-bar--running" : ""}`}>
            <div className="ow-row" style={{ gap: "10px" }}>
              <span
                className={`ow-sd-dot ${mcpRunning ? "ow-sd-dot--local" : "ow-sd-dot--muted"}`}
                style={{ width: 10, height: 10 }}
              />
              <div>
                <strong style={{ fontSize: "13.5px" }}>
                  {mcpRunning ? "Running" : "Stopped"}
                </strong>
                <span className="ow-muted" style={{ fontSize: "12.5px", marginLeft: "8px" }}>
                  {mcpRunning
                    ? `${mcpUrl} · Keep OpenWhisper open.`
                    : "Start a local MCP session to connect your assistant."}
                </span>
              </div>
            </div>
            <Switch
              checked={mcpRunning}
              disabled={Boolean(busy.mcp_server || busy.copy || busy.port || !serverStatuses)}
              label="Toggle Local MCP Server Session"
              onChange={(next) => {
                if (next) {
                  setMcpConfirmOpen(true);
                } else {
                  void toggleServer("mcp_server", false, "Local MCP Server");
                }
              }}
            />
          </div>

          <div className="ow-sd-mcp-grid">
            {/* Left Connection Card */}
            <div className="ow-sd-home-card" style={{ gap: "12px", padding: "16px" }}>
              <div className="ow-row" style={{ gap: "8px" }}>
                <Server size={16} className="ow-ic-blue" />
                <div>
                  <strong style={{ fontSize: "13.5px" }}>Connection</strong>
                  <div className="ow-muted" style={{ fontSize: "12px" }}>
                    Connect your assistant in two simple steps.
                  </div>
                </div>
              </div>

              <div className="ow-field">
                <span className="ow-field__label">1. Where is your assistant?</span>
                <SegmentedControl
                  compact
                  fullWidth
                  value={assistantWhere}
                  onChange={setAssistantWhere}
                  options={[
                    { value: "local", label: "This computer" },
                    { value: "remote", label: "Another computer" },
                  ]}
                />
              </div>

              {assistantWhere === "remote" ? (
                <div className="ow-muted">
                  This address only works on this computer. Pair your computers in Remote engine
                  to request a 15-minute, read-only MCP session on the host.
                </div>
              ) : (
                <>
                  <div className="ow-field">
                    <span className="ow-field__label">Local MCP address</span>
                    <div className="ow-row" style={{ gap: "6px" }}>
                      <output className="ow-mcp-url ow-mono" aria-label="Local MCP address">{mcpUrl}</output>
                      <button
                        type="button"
                        className="ow-btn ow-btn--neutral ow-btn--sm"
                        disabled={!canCopy}
                        onClick={() => void copyText(mcpUrl, "MCP address")}
                      >
                        Copy address
                      </button>
                    </div>
                  </div>

                  <div className="ow-field ow-mcp-formats">
                    <span className="ow-field__label">2. Set up your assistant</span>
                    <SegmentedControl<AssistantTarget>
                      compact
                      fullWidth
                      value={assistantTarget}
                      onChange={setAssistantTarget}
                      options={[
                        { value: "prompt", label: "Setup prompt" },
                        { value: "claude", label: "Claude Code" },
                        { value: "cursor", label: "Cursor" },
                        { value: "chatgpt", label: "ChatGPT" },
                      ]}
                    />
                  </div>

                  <div className="ow-muted" style={{ fontSize: "12px" }}>
                    {mcpRunning
                      ? "Copied setup includes your access token. Paste it only into a trusted local client."
                      : "Start the local session above to preview and copy setup details."}
                  </div>
                  <div className="ow-row ow-row--between ow-row--wrap" style={{ gap: "8px" }}>
                    <button
                      type="button"
                      className="ow-btn ow-btn--primary ow-btn--sm"
                      disabled={!canCopy}
                      onClick={() => void copySetup(assistantTarget)}
                    >
                      <Copy size={13} />
                      {copyLabels[assistantTarget]}
                    </button>
                    {localSetup && (
                      <button
                        type="button"
                        aria-expanded={previewOpen}
                        className="ow-btn ow-btn--ghost ow-btn--sm"
                        onClick={() => setPreviewOpen((v) => !v)}
                      >
                        {previewOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                        Preview
                      </button>
                    )}
                  </div>

                  {localSetup && previewOpen && (
                    <div className="ow-sd-code-box">{assistantSnippet}</div>
                  )}

                  <div>
                    <button
                      type="button"
                      className="ow-btn ow-btn--ghost ow-btn--sm"
                      style={{ paddingLeft: 0 }}
                      aria-expanded={advancedOpen}
                      onClick={() => setAdvancedOpen((v) => !v)}
                    >
                      {advancedOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                      Advanced connection
                    </button>
                    {advancedOpen && (
                      <div className="ow-field" style={{ marginTop: "8px" }}>
                        <label className="ow-field" style={{ maxWidth: "180px" }}>
                          <span className="ow-field__label">Loopback port</span>
                          <input
                            type="number"
                            min={1}
                            max={65535}
                            className="ow-input ow-mono"
                            key={mcpPort}
                            defaultValue={mcpPort}
                            disabled={mcpRunning || busy.mcp_server || busy.port}
                            onBlur={async (event) => {
                              const field = event.currentTarget;
                              const port = field.valueAsNumber;
                              if (!Number.isInteger(port) || port < 1 || port > 65535) {
                                field.value = String(mcpPort);
                                onNotify("warning", "Choose a port from 1 to 65535.");
                                return;
                              }
                              if (port === mcpPort) return;
                              setBusy((prev) => ({ ...prev, port: true }));
                              try {
                                await onUpdateSettings({ mcpPort: port });
                              } catch {
                                field.value = String(mcpPort);
                                onNotify("error", "Could not save the MCP port.");
                              } finally {
                                setBusy((prev) => ({ ...prev, port: false }));
                              }
                            }}
                          />
                        </label>
                        {mcpRunning && (
                          <>
                            <span className="ow-muted">Stop the session to change the port.</span>
                            <div className="ow-row ow-row--between ow-row--wrap">
                              <span className="ow-field__label">Access token ••••••••••••</span>
                              <button
                                type="button"
                                className="ow-btn ow-btn--neutral ow-btn--sm"
                                disabled={!canCopy}
                                onClick={() => void copySetup("token")}
                              >
                                Copy token
                              </button>
                            </div>
                          </>
                        )}
                      </div>
                    )}
                  </div>
                  <LiveConnections
                    ctx={ctx}
                    running={mcpRunning}
                    base={mcpUrl.replace(/\/mcp$/, "")}
                    copy={copyText}
                    copyExample={() => void copySetup("curl")}
                    canCopy={canCopy}
                  />
                </>
              )}
            </div>

            {/* Right Permissions Card */}
            <div className="ow-sd-home-card" style={{ gap: "6px", padding: "16px" }}>
              <div className="ow-row" style={{ gap: "8px", marginBottom: "6px" }}>
                <Shield size={16} className="ow-ic-blue" />
                <div>
                  <strong style={{ fontSize: "13.5px" }}>Permissions</strong>
                  <div className="ow-muted" style={{ fontSize: "12px" }}>
                    Read-only by default. Optional changes stay off until you allow them.
                  </div>
                </div>
              </div>

              <div className="ow-sd-home-row">
                <div className="ow-sd-home-row__text">
                  <span className="ow-sd-home-row__label">Read saved text</span>
                  <span className="ow-sd-home-row__desc">
                    Search saved dictations, transcripts, and walkthroughs while MCP is on.
                  </span>
                </div>
                <Badge size="sm" tone="success">
                  Included
                </Badge>
              </div>

              <div className="ow-sd-home-row">
                <div className="ow-sd-home-row__text">
                  <span className="ow-sd-home-row__label">Rename dictations</span>
                  <span className="ow-sd-home-row__desc">
                    Keep the original transcript text and audio intact.
                  </span>
                </div>
                <Switch
                  checked={core.mcp_retitle_transcriptions}
                  onChange={(v) => void onPatchCore({ mcp_retitle_transcriptions: v })}
                  label="Rename dictations"
                />
              </div>

              <div className="ow-sd-home-row">
                <div className="ow-sd-home-row__text">
                  <span className="ow-sd-home-row__label">Rename finished meetings</span>
                  <span className="ow-sd-home-row__desc">Change titles of local saved meetings.</span>
                </div>
                <Switch
                  checked={core.mcp_retitle_meetings}
                  onChange={(v) => void onPatchCore({ mcp_retitle_meetings: v })}
                  label="Rename finished meetings"
                />
              </div>

              <div className="ow-sd-home-row">
                <div className="ow-sd-home-row__text">
                  <span className="ow-sd-home-row__label">Attach agent notes &amp; tags</span>
                  <span className="ow-sd-home-row__desc">
                    Let assistants attach metadata annotations and tags to saved records.
                  </span>
                </div>
                <Switch
                  checked={core.mcp_manage_annotations}
                  onChange={(v) => void onPatchCore({ mcp_manage_annotations: v })}
                  label="Attach agent notes and tags"
                />
              </div>

              {MCP_PERMISSIONS.map((p) => (
                <div key={p.key} className="ow-sd-home-row">
                  <div className="ow-sd-home-row__text">
                    <span className="ow-sd-home-row__label">{p.label}</span>
                    <span className="ow-sd-home-row__desc">{p.detail}</span>
                  </div>
                  <Switch
                    checked={core[p.key]}
                    onChange={(v) => void onPatchCore({ [p.key]: v })}
                    label={p.label}
                  />
                </div>
              ))}

              <PreferencePermissions ctx={ctx} />

              <div className="ow-sd-subcard" style={{ marginTop: "6px", fontSize: "11.5px", color: "var(--ow-text-secondary)" }}>
                Never allowed: deleting recordings, or reading audio files.
              </div>
            </div>
          </div>

          {/* Local History API (:8766) */}
          <SettingTile
            icon={<Server size={17} className="ow-ic-green" />}
            title="History API Background Server (:8766)"
            description="Loopback HTTP/SSE History API on 127.0.0.1:8766 for local automation tools."
            badge={
              <Badge size="sm" tone={historyApiRunning ? "success" : "neutral"} dot={historyApiRunning}>
                {historyApiRunning ? "Running" : "Stopped"}
              </Badge>
            }
            checked={historyApiRunning}
            disabled={Boolean(busy["history_api"])}
            onCheckedChange={(next) => void toggleServer("history_api", next, "History API")}
          >
            <div className="ow-row ow-row--between ow-row--wrap" style={{ fontSize: "12px" }}>
              <span className="ow-mono ow-muted">
                {serverStatuses?.historyApi.url || "http://127.0.0.1:8766"}
              </span>
              <button
                type="button"
                className="ow-btn ow-btn--ghost ow-btn--sm"
                onClick={() =>
                  void copyText(
                    serverStatuses?.historyApi.url || "http://127.0.0.1:8766",
                    "History API URL"
                  )
                }
              >
                <Copy size={12} />
                Copy URL
              </button>
            </div>
          </SettingTile>
        </>
      )}

      <LocalMcpConfirmation
        open={mcpConfirmOpen}
        port={mcpPort}
        onClose={() => setMcpConfirmOpen(false)}
        onStart={() => void toggleServer("mcp_server", true, "Local MCP Server")}
      />

      {/* Paired-Host MCP Confirmation Modal */}
      <Modal
        open={hostMcpConfirmOpen}
        title={`Authorize MCP Session on ${pairedHost || "Paired Host"}?`}
        subtitle="Starts a read-only, 15-minute host MCP session for saved content."
        onClose={() => setHostMcpConfirmOpen(false)}
        footer={
          <>
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              onClick={() => setHostMcpConfirmOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary"
              onClick={async () => {
                setHostMcpConfirmOpen(false);
                setBusy((p) => ({ ...p, host_mcp: true }));
                try {
                  const fresh = await grantRemoteSession("mcp", 15, pairedHost ?? undefined);
                  ctx.setRemoteStatus(fresh);
                  onNotify("success", `Started 15-minute read-only MCP session on ${pairedHost}`);
                } catch (err) {
                  onNotify("error", `Failed to start host MCP session: ${String(err)}`);
                } finally {
                  setBusy((p) => ({ ...p, host_mcp: false }));
                }
              }}
            >
              Authorize 15m session
            </button>
          </>
        }
      >
        <StatusBanner
          tone="info"
          message="The paired host session is read-only and expires automatically after 15 minutes. Live microphone capture and settings writes remain blocked."
        />
      </Modal>
    </>
  );
}
