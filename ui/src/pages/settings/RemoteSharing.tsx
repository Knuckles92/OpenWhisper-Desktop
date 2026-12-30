import { RecoverHostRecords } from "./RecoverHostRecords";
import { useCallback, useEffect, useState } from "react";
import { Copy, FolderOpen, HardDrive, Link2, QrCode, Users } from "lucide-react";
import { Badge, Modal, SettingTile, useConfirm } from "../../components";
import { PairingRecovery } from "../../components/RemotePairing";
import { formatBytes } from "../../lib/format";
import {
  acceptRemoteInvite,
  cleanHostTemporaryFiles,
  closeRemoteInvite,
  deleteHostStorage,
  getHostFolders,
  pickFolder,
  setHostFolder,
  getRemoteInvite,
  getRemoteStatus,
  openRemoteInvite,
  openHostFolder,
  readRemoteInvite,
  type ComputerFolder,
  type HostFolderState,
  type HostLocation,
  type RemoteInvite,
  type RemoteInvitePreview,
  type RemotePairingSave,
  type RemoteStatusInfo,
} from "../../lib/ipc";
import { useKept } from "../../lib/useKept";
import type { SettingsSharedContext } from "./destinations";

/** A web page and QR code that set another computer up. */
export function InviteTile({ ctx }: {
  ctx: Pick<SettingsSharedContext, "onNotify" | "remoteStatus" | "setRemoteStatus">;
}) {
  const { onNotify, remoteStatus } = ctx;
  const [invite, setInvite] = useState<RemoteInvite | null>(null);
  const sharing = Boolean(remoteStatus?.hostModeEnabled);

  useEffect(() => {
    getRemoteInvite()
      .then(setInvite)
      .catch(() => setInvite(null));
  }, [sharing]);

  // Take the invite off the screen when it runs out.
  useEffect(() => {
    if (!invite) return;
    const left = new Date(invite.expiresAt).getTime() - Date.now();
    const timer = window.setTimeout(() => setInvite(null), Math.max(0, left));
    return () => window.clearTimeout(timer);
  }, [invite]);

  const copy = async (text: string, what: string) => {
    try {
      await navigator.clipboard.writeText(text);
      onNotify("success", `Copied the ${what}`);
    } catch {
      onNotify("warning", "Could not reach the clipboard");
    }
  };

  return (
    <SettingTile
      icon={<QrCode size={17} className="ow-ic-blue" />}
      title="Invite a computer"
      description="Opens a page on your network with a download link and pairing instructions. It works for 15 minutes, for one computer."
      trailing={
        invite ? (
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            onClick={async () => {
              try {
                await closeRemoteInvite();
                setInvite(null);
                ctx.setRemoteStatus(await getRemoteStatus());
              } catch (err) {
                onNotify("error", String(err));
              }
            }}
          >
            End invite
          </button>
        ) : (
          <button
            type="button"
            className="ow-btn ow-btn--primary ow-btn--sm"
            disabled={!sharing}
            title={sharing ? undefined : "Turn on sharing first"}
            onClick={() =>
              openRemoteInvite()
                .then(async next => {
                  setInvite(next);
                  ctx.setRemoteStatus(await getRemoteStatus());
                })
                .catch((err) => onNotify("error", String(err)))
            }
          >
            Create invite
          </button>
        )
      }
    >
      {invite && (
        <div className="ow-invite">
          {invite.qr && (
            <img
              className="ow-invite__qr"
              src={`data:image/svg+xml;utf8,${encodeURIComponent(invite.qr)}`}
              alt="QR code of the invite page"
            />
          )}
          <div className="ow-invite__copy">
            <span>Open this page on the other computer, or scan the code:</span>
            <span className="ow-mono ow-invite__page">{invite.page}</span>
            <span className="ow-muted">
              Pairing code {invite.code}. Ends at{" "}
              {new Date(invite.expiresAt).toLocaleTimeString([], {
                hour: "numeric",
                minute: "2-digit",
              })}
              .
            </span>
            <div className="ow-row ow-row--wrap" style={{ gap: "6px" }}>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => void copy(invite.page, "page address")}
              >
                <Copy size={12} /> Copy page address
              </button>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => void copy(invite.link, "invite")}
              >
                <Link2 size={12} /> Copy invite
              </button>
            </div>
          </div>
        </div>
      )}
    </SettingTile>
  );
}

/** Paste an invite from another computer. */
export function UseInviteTile({
  ctx,
  onPaired,
}: {
  ctx: Pick<SettingsSharedContext, "onNotify">;
  onPaired: (status: RemoteStatusInfo) => void;
}) {
  const [text, setText] = useState("");
  const [asking, setAsking] = useState<string | null>(null);
  return (
    <SettingTile
      icon={<Link2 size={17} className="ow-ic-blue" />}
      title="Use an invite"
      description="Paste the invite you copied from the other computer."
    >
      <form
        className="ow-row"
        style={{ gap: "8px" }}
        onSubmit={(e) => {
          e.preventDefault();
          setAsking(text);
        }}
      >
        <input
          className="ow-input"
          style={{ flex: 1 }}
          value={text}
          placeholder="openwhisper://pair…"
          aria-label="Invite"
          onChange={(e) => setText(e.target.value)}
        />
        <button
          type="submit"
          className="ow-btn ow-btn--primary ow-btn--sm"
          disabled={!text.trim()}
        >
          Continue
        </button>
      </form>
      <InviteConfirm
        invite={asking}
        onClose={() => setAsking(null)}
        onNotify={ctx.onNotify}
        onPaired={(status) => {
          setText("");
          onPaired(status);
        }}
      />
    </SettingTile>
  );
}

/** Says which computer an invite pairs with, and asks before doing it. */
export function InviteConfirm({
  invite,
  onClose,
  onPaired,
  onNotify,
}: {
  invite: string | null;
  onClose: () => void;
  onPaired: (status: RemoteStatusInfo) => void;
  onNotify: SettingsSharedContext["onNotify"];
}) {
  const [preview, setPreview] = useState<RemoteInvitePreview | null>(null);
  const [pending, setPending] = useState<RemotePairingSave | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    setPreview(null);
    setPending(null);
    if (!invite) return;
    let active = true;
    readRemoteInvite(invite)
      .then((info) => { if (active) setPreview(info); })
      .catch((err) => {
        if (!active) return;
        onNotify("error", String(err).replace(/^Error: /, ""));
        onClose();
      });
    return () => { active = false; };
    // Read once per invite, whatever the callbacks are.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [invite]);

  const accept = async () => {
    if (busy || !invite || !preview) return;
    setBusy(true);
    try {
      const status = await acceptRemoteInvite(invite, preview.replaces !== null);
      onNotify("success", `Paired with ${preview.hostName}`);
      onPaired(status);
      onClose();
    } catch (err) {
      // The one-use code may already have been consumed on the host.
      const save = (await getRemoteStatus().catch(() => null))?.pendingPairingSave;
      if (save && save.fingerprint === preview.fingerprint) setPending(save);
      onNotify("error", String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      open={preview !== null}
      title={pending ? "Save the connection key" : `Pair with ${preview?.hostName ?? ""}?`}
      onClose={() => { if (!busy) onClose(); }}
      footer={pending ? undefined :
        <>
          <button type="button" className="ow-btn ow-btn--neutral" disabled={busy} onClick={onClose}>
            Cancel
          </button>
          <button
            type="button"
            className="ow-btn ow-btn--primary"
            disabled={busy}
            onClick={() => void accept()}
          >
            {busy ? "Pairing…" : preview?.replaces ? "Replace and pair" : "Pair"}
          </button>
        </>
      }
    >
      {pending ? <PairingRecovery key={pending.id} pending={pending} currentHost={preview?.replaces}
        onResolved={(status, saved) => {
          if (saved) {
            onNotify("success", `Paired with ${status.pairedHostName}`);
            onPaired(status);
          }
          onClose();
        }} /> : preview && (
        <>
          <p>
            Pair only with a computer you know. It can receive the audio and text you send it.
          </p>
          {preview.replaces && <p>This replaces {preview.replaces}, your paired computer now.</p>}
          <p className="ow-muted ow-mono">
            {preview.address}
            <br />
            {preview.fingerprint}
          </p>
        </>
      )}
    </Modal>
  );
}

const locationNames: Record<HostLocation["kind"], string> = {
  dictation: "Client dictation audio",
  meeting: "Client meeting recordings",
  walkthrough: "Client walkthroughs",
  temporary: "Upload staging & exports",
  database: "History & meeting database",
};

function locationUsage(row: HostLocation): string {
  if (row.kind === "database") return formatBytes(row.bytes);
  const kind = row.kind === "temporary" ? "folder" : "record";
  return `${row.count} ${kind}${row.count === 1 ? "" : "s"} · ${formatBytes(row.bytes)}`;
}

/** Records paired computers keep here, and how much room they may use. */
export function HostStorageTile({ ctx }: { ctx: SettingsSharedContext }) {
  const { core, onPatchCore, onNotify } = ctx;
  const [state, setState] = useKept<HostFolderState | null>("host_folders", null);
  const [busy, setBusy] = useState(false);
  const { ask, confirmation } = useConfirm();
  const [confirmCleanup, setConfirmCleanup] = useState(false);
  const [cleanupStatus, setCleanupStatus] = useState("");
  const [editing, setEditing] = useState<{ computer?: ComputerFolder; path: string; reset: boolean } | null>(null);
  const [error, setError] = useState("");
  const pairings = ctx.remoteStatus?.connectedClients.map(c => c.id).sort().join(",");
  const load = useCallback(() => {
    let active = true;
    void getHostFolders().then(next => { if (active) setState(next); })
      .catch(err => { if (active) onNotify("error", `Could not read host folders. ${String(err)}`); });
    return () => { active = false; };
  }, [onNotify]);
  useEffect(load, [load, pairings]);

  const computers = state?.computers ?? [];
  const temporary = state?.locations.find(row => row.kind === "temporary");
  const total = computers.reduce((sum, s) => sum + s.bytes, 0);
  const affected = editing?.computer ? [editing.computer] : computers.filter(c => !c.custom);
  const count = affected.reduce((n, c) => n + c.records, 0);
  const size = affected.reduce((n, c) => n + c.bytes, 0);
  const destination = editing?.reset
    ? editing.computer && state?.main ? "Main host folder" : "Default folders"
    : editing?.path.trim();

  const edit = (computer?: ComputerFolder, reset = false) => {
    setError("");
    setEditing({ computer, reset, path: (computer ? computer.custom ? computer.folder : "" : state?.main) ?? "" });
  };
  const browse = async () => {
    setError("");
    try {
      const path = await pickFolder();
      if (path) setEditing(prev => prev && { ...prev, path });
    } catch (err) {
      setError(String(err));
    }
  };
  const apply = async (moveExisting: boolean) => {
    if (!editing || !destination || busy) return;
    setBusy(true);
    setError("");
    try {
      const next = await setHostFolder({
        deviceId: editing.computer?.deviceId ?? null,
        path: editing.reset ? "" : editing.path.trim(),
        moveExisting,
      });
      setState(next);
      setEditing(null);
      onNotify("success", next.moved
        ? `Host folder updated. Moved ${next.moved} record${next.moved === 1 ? "" : "s"}.`
        : "Host folder updated.");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };
  const remove = async (computer: ComputerFolder) => {
    if (busy || !await ask({ title: `Delete records from ${computer.name}?`, action: "Delete records", danger: true,
      message: `This deletes ${computer.records === 1 ? "the 1 record" : `all ${computer.records} records`} stored here for ${computer.name}. This cannot be undone.` })) return;
    setBusy(true);
    try {
      await deleteHostStorage(computer.deviceId);
      setState(await getHostFolders());
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setBusy(false);
    }
  };
  const clean = async () => {
    if (busy || !confirmCleanup) return;
    setBusy(true);
    try {
      const removed = await cleanHostTemporaryFiles(confirmCleanup);
      setCleanupStatus(removed.count
        ? `Cleaned ${removed.count} temporary folder${removed.count === 1 ? "" : "s"} (${formatBytes(removed.bytes)} freed).`
        : "No temporary staging or export folders needed cleanup.");
      setState(await getHostFolders());
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setBusy(false);
      setConfirmCleanup(false);
    }
  };

  const pathButtons = (path: string, label: string) => path && <>
    <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy}
      aria-label={"Open folder for " + label}
      onClick={() => void openHostFolder(path).catch(err => onNotify("error", String(err)))}>
      Open folder
    </button>
    <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm"
      aria-label={"Copy path for " + label}
      onClick={() => void navigator.clipboard.writeText(path).then(() => onNotify("success", "Path copied."))
        .catch(() => onNotify("error", "Clipboard unavailable."))}>
      Copy path
    </button>
  </>;
  const limit = (
    label: string,
    key: "remote_host_max_storage_gb" | "remote_host_max_client_storage_gb"
  ) => (
    <label className="ow-field">
      <span className="ow-field__label">{label}</span>
      <input
        className="ow-input"
        type="number"
        min={0}
        value={core[key]}
        onChange={(e) =>
          void onPatchCore({ [key]: Math.max(0, Math.floor(Number(e.target.value) || 0)) })
        }
      />
    </label>
  );

  const controls = (computer?: ComputerFolder) => {
    const name = computer?.name ?? "all computers";
    const path = computer ? computer.folder : state?.main || state?.locations.find(row => row.kind === "dictation")?.path;
    return (
      <div className="ow-row ow-row--wrap" style={{ gap: 6 }}>
        {path && pathButtons(path, name)}
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy || !state}
          aria-label={`Change folder for ${name}`} onClick={() => edit(computer)}>Change…</button>
        {(computer ? computer.custom : state?.main) && (
          <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm" disabled={busy}
            aria-label={`Reset folder for ${name}`} onClick={() => edit(computer, true)}>Use default</button>
        )}
        {computer && computer.records > 0 && (
          <button type="button" className="ow-btn ow-btn--danger-outline ow-btn--sm" disabled={busy}
            aria-label={`Delete stored records from ${name}`} onClick={() => void remove(computer)}>Delete</button>
        )}
      </div>
    );
  };

  return (
    <>
      <SettingTile
        icon={<HardDrive size={17} className="ow-ic-amber" />}
        title="Keep records from paired computers"
        description="Allow paired computers to send dictations, meetings and Walkthroughs. Set a limit in GB or use 0 for no limit."
        badge={total > 0 ? <Badge size="sm" tone="neutral">{formatBytes(total)}</Badge> : undefined}
        checked={core.remote_host_keep_records}
        onCheckedChange={(v) => void onPatchCore({ remote_host_keep_records: v })}
        fullWidthBody
      >
        {(core.remote_host_keep_records || total > 0) && (
          <div className="ow-sd-grid-2">
            {limit("All computers together", "remote_host_max_storage_gb")}
            {limit("Each computer", "remote_host_max_client_storage_gb")}
          </div>
        )}
      </SettingTile>
      <SettingTile icon={<FolderOpen size={17} className="ow-ic-blue" />} fullWidthBody
        title="Host save folders"
        description="Each computer gets a subfolder. Choose a custom location for any computer that needs its own folder.">
        <div className="ow-list ow-host-folders">
          <div className="ow-sd-subcard ow-row ow-row--between ow-row--wrap">
            <div className="ow-host-folder-details">
              <strong>Main host folder</strong>
              <small>{state ? state.main || "Default folders" : "Loading…"}</small>
            </div>
            {controls()}
          </div>
          {computers.map(computer => (
            <div key={computer.deviceId} className="ow-sd-subcard ow-row ow-row--between ow-row--wrap">
              <div className="ow-host-folder-details">
                <div className="ow-row ow-row--wrap">
                  <strong>{computer.name}</strong>
                  <Badge size="sm" tone={computer.custom ? "accent" : "neutral"}>
                    {computer.custom ? "Custom" : state?.main ? "Main" : "Default"}
                  </Badge>
                </div>
                <small>{computer.records} record{computer.records === 1 ? "" : "s"} · {formatBytes(computer.bytes)}</small>
                {!computer.paired && <small>
                  {computer.deviceId.slice(0, 8)} · {computer.assignedTo
                    ? "Access granted to " + (computers.find(c => c.deviceId === computer.assignedTo)?.name ?? computer.assignedTo)
                    : "Unpaired"}
                </small>}
                {computer.folder && <small className="ow-selectable">{computer.folder}</small>}
              </div>
              {controls(computer)}
            </div>
          ))}
          {state && !computers.length && <small className="ow-muted">Paired computers will appear here.</small>}
        </div>
        <RecoverHostRecords disabled={busy} onRefresh={setState} />
      </SettingTile>
      <SettingTile icon={<HardDrive size={17} className="ow-ic-blue" />} fullWidthBody
        title="Host storage" description="Usage includes paired computers with custom save folders. Open folder shows the nearest existing folder.">
        <div className="ow-list ow-host-locations">
          {state?.locations.map(row => (
            <div key={row.kind} className="ow-sd-subcard ow-row ow-row--between ow-row--wrap">
              <div className="ow-host-folder-details">
                <strong>{locationNames[row.kind]}</strong>
                <small>{locationUsage(row)}</small>
                <small className="ow-selectable" title={row.path}>{row.path}</small>
              </div>
              <div className="ow-row ow-row--wrap" style={{ gap: 6 }}>
                {pathButtons(row.path, locationNames[row.kind])}
                {row.kind === "temporary" && <button type="button"
                  className="ow-btn ow-btn--danger-outline ow-btn--sm" disabled={busy || !row.count}
                  onClick={() => setConfirmCleanup(true)}>Clean temporary</button>}
              </div>
            </div>
          ))}
          {cleanupStatus && <small role="status">{cleanupStatus}</small>}
          <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm" disabled={busy}
            onClick={() => void getHostFolders().then(setState).catch(err => onNotify("error", String(err)))}>
            Refresh storage
          </button>
        </div>
      </SettingTile>
      {confirmation}
      {confirmCleanup && temporary && <Modal open title="Clean temporary transfers?"
        onClose={() => { if (!busy) setConfirmCleanup(false); }}
        footer={<>
          <button type="button" autoFocus className="ow-btn ow-btn--neutral" disabled={busy}
            onClick={() => setConfirmCleanup(false)}>Cancel</button>
          <button type="button" className="ow-btn ow-btn--danger" disabled={busy}
            onClick={() => void clean()}>{busy ? "Cleaning…" : "Discard temporary transfers"}</button>
        </>}>
        <p>Remove all temporary uploads and export snapshots ({formatBytes(temporary.bytes)})?
          Paired computers will have to restart unfinished transfers. Saved records stay in place.</p>
      </Modal>}
      {editing && (
        <Modal open title={editing.computer ? `Save folder for ${editing.computer.name}` : "Main host folder"}
          onClose={() => { if (!busy) setEditing(null); }}
          footer={
            <>
              <button type="button" className="ow-btn ow-btn--neutral" disabled={busy}
                onClick={() => setEditing(null)}>Cancel</button>
              {count > 0 && <button type="button" className="ow-btn ow-btn--neutral"
                disabled={busy || !destination} onClick={() => void apply(false)}>New records only</button>}
              <button type="button" className="ow-btn ow-btn--primary" disabled={busy || !destination}
                onClick={() => void apply(count > 0)}>{busy ? "Updating…" : count > 0 ? "Move existing records" : "Save folder"}</button>
            </>
          }>
          <div className="ow-host-folder-editor">
            {editing.reset ? (
              <strong>Return to {destination?.toLowerCase()}?</strong>
            ) : (
              <div className="ow-row ow-row--wrap">
                <label className="ow-field" style={{ flex: "1 1 200px", minWidth: 0 }}>
                  <span className="ow-field__label">Save folder</span>
                  <input className="ow-input" value={editing.path} placeholder="Enter a full folder path"
                    disabled={busy} onChange={e => { setError(""); setEditing({...editing, path: e.target.value}); }} />
                </label>
                <button type="button" className="ow-btn ow-btn--neutral"
                  style={{ alignSelf: "flex-end" }} disabled={busy} onClick={() => void browse()}>Browse…</button>
              </div>
            )}
            {!editing.computer && <span>Computers with a custom folder keep their current location.</span>}
            {count > 0 && <span>{count} saved record{count === 1 ? "" : "s"} ({formatBytes(size)}).
              Choose New records only to leave existing files in place and keep them available.</span>}
            {error && <div role="alert" style={{ color: "var(--ow-danger-text)" }}>{error}</div>}
          </div>
        </Modal>
      )}
    </>
  );
}

/** Whether paired computers see each other's names in this host's statistics. */
export function HideNamesTile({ ctx }: { ctx: SettingsSharedContext }) {
  return (
    <SettingTile
      icon={<Users size={17} className="ow-ic-blue" />}
      title="Hide device names in shared stats"
      description="Paired computers can see this host's stats. With this on, they see each other as Computer 1, Computer 2."
      checked={ctx.core.remote_host_hide_stats_names}
      onCheckedChange={(v) => void ctx.onPatchCore({ remote_host_hide_stats_names: v })}
    />
  );
}
