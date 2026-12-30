import { useEffect, useRef, useState } from "react";
import {
  Box, Cpu, Download, Ellipsis, FileText, KeyRound, Laptop, MessageSquareText, Server, WandSparkles, Zap,
} from "lucide-react";
import { Modal, Switch, useConfirm } from "../../components";
import {
  cancelRemotePairCode, generateRemotePairCode, getRemoteStatus, getServerStatuses,
  grantRemoteSession, respondRemotePairApproval, revokeRemoteClient, revokeRemoteSession,
  setRemoteHostMode, type RemoteConnectedClient, type RemoteStatusInfo, type RemoteTailnetStatus,
} from "../../lib/ipc";
import { RecoverHostRecords } from "./RecoverHostRecords";
import { ComputerName } from "./RemoteRoutes";
import { InviteTile } from "./RemoteSharing";
import type { SettingsSharedContext } from "./destinations";

const permissions = [
  ["remote_host_model_management", "Manage models", Download, "blue", "Allow paired computers to download models, install runtimes and change the shared speech model."],
  ["remote_host_text_cleanup", "AI cleanup and rewrites", WandSparkles, "purple", "Uses the model or agent chosen in AI cleanup."],
  ["remote_host_keep_records", "Keep records for paired computers", Box, "blue", "Accept selected dictations, meetings and Walkthroughs."],
  ["remote_host_meeting_ai", "Meeting AI and speaker ID", MessageSquareText, "purple", "Use this computer’s note taker and speaker identification."],
  ["mcp", "Read-only MCP session", KeyRound, "blue", "Grant one computer a 15-minute session."],
  ["remote_host_fast_judgments", "Fast judgments", Zap, "green", "Use the model chosen under Fast judgments."],
  ["remote_host_agent_ask", "Agent Ask", Cpu, "blue", "Run a coding agent here without tools."],
  ["remote_host_walkthrough_writeup", "Walkthrough write-ups", FileText, "blue", "Use the AI cleanup model to write up shared steps."],
] as const;

const trustLabel = "Pair my Tailscale computers without a code";

export function RemoteHostPanel({ctx,target,tailnet,guided = false}: {
  ctx: Pick<SettingsSharedContext, "core" | "remoteStatus" | "setRemoteStatus" | "onNotify"
    | "serverStatuses" | "setServerStatuses" | "onPatchCore" | "onNavigate">;
  target: string;
  tailnet?: RemoteTailnetStatus;
  guided?: boolean;
}) {
  const onTailnet = tailnet?.state === "running" && !!tailnet.address;
  const owner = onTailnet ? tailnet.owner : null;
  const connection = useRef<HTMLDetailsElement>(null);
  const storage = useRef<HTMLDetailsElement>(null);
  useEffect(() => {
    const panel = /connection|port|tailscale/i.test(target) ? connection.current : /stored records/i.test(target) ? storage.current : null;
    if (panel) {
      panel.open = true;
      panel.scrollIntoView({block: "nearest"});
    }
  }, [target,owner]);
  const {core, remoteStatus: status, onNotify, setRemoteStatus} = ctx;
  const [busy, setBusy] = useState(false);
  const [rename, setRename] = useState<RemoteConnectedClient>();
  const [grant, setGrant] = useState("");
  const { ask, confirmation } = useConfirm();
  const [now, setNow] = useState(Date.now);
  const [port, setPort] = useState(String(core.remote_host_port));
  const clients = status?.connectedClients ?? [];
  const running = !!status?.hostModeEnabled;
  const code = status?.activePairingCode;
  const approval = status?.pendingApproval;
  const seconds = Math.max(0, Math.ceil((Date.parse(status?.activePairingCodeExpiresAt || "") - now) / 1000));
  const address = ctx.serverStatuses?.remoteHost.url?.replace(/^tls:\/\//, "") || `port ${status?.hostBindPort ?? core.remote_host_port}`;
  const engine = status?.sharedEngine;
  const mcp = status?.mcpGrant;
  const invalidPort = !/^\d+$/.test(port) || +port < 1024 || +port > 65535;

  useEffect(() => setPort(String(core.remote_host_port)), [core.remote_host_port]);
  useEffect(() => {
    if (!code) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [code]);
  useEffect(() => {
    if (!running) return;
    let active = true;
    const timer = setInterval(() => {
      if (!document.hidden) void getRemoteStatus().then(next => { if (active) setRemoteStatus(next); }).catch(() => {});
    }, code ? 2000 : 5000);
    return () => { active = false; clearInterval(timer); };
  }, [running, code, busy, setRemoteStatus]);

  const run = async (act: () => Promise<RemoteStatusInfo>) => {
    if (busy) return;
    setBusy(true);
    try { setRemoteStatus(await act()); }
    catch (err) { onNotify("error", String(err)); }
    finally { setBusy(false); }
  };
  const share = (enabled: boolean) => run(async () => {
    const next = await setRemoteHostMode(enabled);
    ctx.setServerStatuses(await getServerStatuses());
    return next;
  });
  const add = () => run(async () => {
    if (code) return cancelRemotePairCode();
    await generateRemotePairCode();
    return getRemoteStatus();
  });

  return <>
    <section className="ow-route-card ow-host-share">
      <Server className="ow-ic-blue" size={17}/>
      <strong>Share this computer’s engine</strong>
      <Switch label="Share this computer’s engine" checked={running} disabled={busy} onChange={v => void share(v)}/>
      <small>{running ? engine ? `Sharing ${engine} at ${address}.`
        : `Listening at ${address}. No local speech engine is ready.`
        : "Let computers you pair use this computer’s speech engine over the local network or Tailscale."}
        {running && onTailnet && ` Also on Tailscale as ${tailnet.name || "this computer"} (${tailnet.address}).`}
      </small>
    </section>

    <section className="ow-route-card" aria-label="Paired computers">
      <header>
        <strong>Paired computers{!!clients.length && ` · ${clients.filter(c => c.online).length} of ${clients.length} connected`}</strong>
        <button className="ow-btn ow-btn--primary ow-btn--sm" disabled={busy || !running} onClick={() => void add()}>
          {code ? "Close pairing code" : "Add a computer"}
        </button>
      </header>
      {code && <div className="ow-remote-stack ow-host-code">
        <div className="ow-row ow-row--between ow-row--wrap">
          <span>On the other computer, enter <strong>{address}</strong> and this code.</span>
          <strong className="ow-mono">{code.replace(/\s/g,"").replace(/^(\d{3})/, "$1 ")}</strong>
          <small>{seconds > 0 ? `${Math.floor(seconds/60)}:${String(seconds%60).padStart(2,"0")} left` : "Code expired"}</small>
        </div>
        {!guided && <InviteTile ctx={ctx}/>}
      </div>}
      {approval && <div className="ow-host-code">
        <strong>{approval.clientName} wants to pair</strong>
        <small>Check that the number on {approval.clientAddress} matches {approval.sasCode}.</small>
        <div className="ow-row">
          {[false,true].map(allow => <button key={String(allow)} className="ow-btn ow-btn--neutral ow-btn--sm"
            disabled={busy} onClick={() => void run(() => respondRemotePairApproval(approval.requestId,allow))}>
            {allow ? "Allow" : "Deny"}
          </button>)}
        </div>
      </div>}
      {!clients.length && !code && <small className="ow-route-footer">{running ? "Add a computer with a pairing code or an invite." : "Turn on sharing to add a computer."}</small>}
      {clients.map(client => <div key={client.id} className="ow-computer-row">
        <Laptop size={20}/>
        <div><strong>{client.name}</strong>
          <small>{client.connectedSince && Number.isFinite(Date.parse(client.connectedSince))
            ? `Last seen ${new Date(client.connectedSince).toLocaleDateString(undefined, {month:"short",day:"numeric",year:"numeric"})}` : "Paired"}
            {client.address === "tailscale" ? " over Tailscale" : ""}</small>
        </div>
        <small className={client.online ? "ow-link-good" : ""}>{client.online ? "●  Connected" : "Not connected"}</small>
        <details className="ow-connection-menu">
          <summary aria-label={`Options for ${client.name}`}><Ellipsis size={18}/></summary>
          <div onClick={e => e.currentTarget.closest("details")?.removeAttribute("open")}>
            <button onClick={() => setRename(client)}>Rename computer…</button>
            <button onClick={async () => {
              if (await ask({ title: `Remove ${client.name}?`, action: "Remove computer", danger: true,
                message: "It will need to pair again to use this computer. Its saved records stay here." }))
                void run(() => revokeRemoteClient(client.id));
            }}>Remove pairing…</button>
          </div>
        </details>
      </div>)}
      {confirmation}
      {rename && <ComputerName ctx={ctx} name={rename.name} clientId={rename.id} close={() => setRename(undefined)} />}
    </section>

    {guided && <InviteTile ctx={ctx}/>}
    <section className="ow-route-card ow-share-services">
      <header><strong>What they can use, besides speech</strong></header>
      <div className="ow-service-grid">
        {permissions.map(([key, title, Icon, color, detail]) => <div key={key} title={detail}>
          <Icon size={16} className={`ow-ic-${color}`}/><strong>{title}</strong>
          <Switch label={title} checked={key === "mcp" ? !!mcp?.active : core[key]}
            disabled={busy || (key === "mcp" && !mcp?.active && (!running || !clients.length))}
            onChange={next => {
              if (key !== "mcp") void ctx.onPatchCore({[key]:next});
              else if (!next) void run(() => revokeRemoteSession("mcp"));
              else if (clients.length) setGrant(clients[0].id);
            }}/>
        </div>)}
      </div>
      <small className="ow-route-footer">Paired computers get answers. Your API keys stay here. Paid services bill your account.</small>
      {grant && <Modal open title="Allow a read-only MCP session?" onClose={() => setGrant("")}
        footer={<>
          <button className="ow-btn ow-btn--neutral" onClick={() => setGrant("")}>Cancel</button>
          <button className="ow-btn ow-btn--primary" disabled={busy || !clients.some(c=>c.id===grant)}
            onClick={() => void run(async () => {
              const next = await grantRemoteSession("mcp",15,grant);
              setGrant("");
              return next;
            })}>Allow for 15 minutes</button>
        </>}>
        <p>This computer will let the selected computer start and stop a read-only session. The access token stays here.</p>
        <select className="ow-select" aria-label="Grant to computer" value={grant} onChange={e=>setGrant(e.target.value)}>
          {clients.map(c => <option key={c.id} value={c.id}>{c.name}</option>)}
        </select>
      </Modal>}
    </section>

    <details ref={connection} className="ow-route-card ow-connection-fold">
      <summary>Connection <small>Port {status?.hostBindPort || core.remote_host_port}
        {owner && core.remote_host_tailscale_trust && " · Tailscale pairing on"}</small></summary>
      <div className="ow-remote-stack">
        {owner && <div className="ow-tailnet-trust">
          <div>
            <strong>{trustLabel}</strong>
            <small>Computers signed in as {owner} can pair directly over Tailscale. Other computers still need your approval or a code.</small>
          </div>
          <Switch label={trustLabel} checked={core.remote_host_tailscale_trust}
            onChange={enabled => void ctx.onPatchCore({remote_host_tailscale_trust: enabled})}/>
        </div>}
        {!owner && /tailscale/i.test(target) && tailnet && <small>
          Sign in to Tailscale with a personal account to pair without a code. Tagged devices need approval or a code.
        </small>}
        {running && <small>Stop sharing to change the port. The new port applies when sharing starts.</small>}
        <form className="ow-row ow-row--wrap" onSubmit={e => {
          e.preventDefault();
          if (!invalidPort && !running) void ctx.onPatchCore({ remote_host_port: +port });
        }}>
          <label>Port <input className="ow-input" style={{width:100}} inputMode="numeric" value={port}
            disabled={running} onChange={e=>setPort(e.target.value)} /></label>
          <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={running || invalidPort || +port === core.remote_host_port}>Save port</button>
          {invalidPort && <small role="alert">Enter a port between 1024 and 65535.</small>}
        </form>
        {running && <div className="ow-row ow-row--wrap">
          <span className="ow-selectable">{address}</span>
          <button className="ow-route-action" onClick={() => void navigator.clipboard.writeText(address)
            .then(() => onNotify("success","Copied the address")).catch(err=>onNotify("error",String(err)))}>Copy address</button>
        </div>}
        {status?.hostFingerprint && <small className="ow-selectable">Identity {status.hostFingerprint}</small>}
      </div>
    </details>
    <details ref={storage} className="ow-route-card ow-connection-fold">
      <summary>Stored records</summary>
      <div className="ow-remote-stack">
        <button className="ow-route-action" onClick={() => ctx.onNavigate("host_mode")}>Host save folders and limits</button>
        <RecoverHostRecords />
      </div>
    </details>
  </>;
}
