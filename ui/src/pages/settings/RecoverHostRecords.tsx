import { useState } from "react";
import { Modal } from "../../components";
import { getHostFolders, recoverHostRecords, type ComputerFolder, type HostFolderState } from "../../lib/ipc";

interface RecoverHostRecordsProps {
  disabled?: boolean;
  onRefresh?: (next: HostFolderState) => void;
}

function description(computer: ComputerFolder) {
  const { dictation = 0, meeting = 0, walkthrough = 0 } = computer.counts;
  return [
    dictation && `${dictation} dictation${dictation === 1 ? "" : "s"}`,
    meeting && `${meeting} meeting${meeting === 1 ? "" : "s"}`,
    walkthrough && `${walkthrough} Walkthrough${walkthrough === 1 ? "" : "s"}`,
  ].filter(Boolean).join(" · ");
}

function label(c: ComputerFolder) {
  return `${c.name} · ${c.deviceId.slice(0, 8)}`;
}

/** Only the host owner can grant access after a restore or a new pairing. */
export function RecoverHostRecords({ disabled, onRefresh }: RecoverHostRecordsProps) {
  const [choices, setChoices] = useState<ComputerFolder[] | null>(null);
  const [ownerId, setOwnerId] = useState("");
  const [deviceId, setDeviceId] = useState("");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");

  const former = choices?.filter(c => c.records > 0 && !c.paired && !c.assignedTo) ?? [];
  const paired = choices?.filter(c => c.paired) ?? [];
  const source = former.find(c => c.deviceId === ownerId);
  const target = paired.find(c => c.deviceId === deviceId);

  const open = async () => {
    setNotice("");
    setError("");
    setOwnerId("");
    setDeviceId("");
    setBusy(true);
    try {
      const next = await getHostFolders();
      onRefresh?.(next);
      setChoices(next.computers);
    } catch (err) {
      setError(`Could not load stored records. ${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const recover = async () => {
    if (!source || !target || busy) return;
    setBusy(true);
    setError("");
    try {
      const state = await recoverHostRecords(source.deviceId, target.deviceId);
      onRefresh?.(state);
      setChoices(null);
      setNotice(`${label(target)} can now access these records. Refresh its history to see them.`);
    } catch (err) {
      setError(`Could not recover records. ${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="ow-host-recovery">
      <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={disabled || busy}
        onClick={() => void open()}>
        {busy && !choices ? "Loading records…" : "Recover stored records…"}
      </button>
      {notice && <small role="status">{notice}</small>}
      {error && !choices && <small role="alert">{error}</small>}
      {choices && (
        <Modal open title="Recover stored records" onClose={() => { if (!busy) { setChoices(null); setError(""); } }}
          footer={
            <>
              <button type="button" className="ow-btn ow-btn--neutral" disabled={busy}
                onClick={() => { setChoices(null); setError(""); }}>
                {paired.length && former.length ? "Cancel" : "Close"}
              </button>
              {paired.length > 0 && former.length > 0 && (
                <button type="button" className="ow-btn ow-btn--primary" disabled={busy || !source || !target}
                  onClick={() => void recover()}>{busy ? "Recovering…" : "Recover records"}</button>
              )}
            </>
          }>
          <div className="ow-host-folder-editor">
            {!paired.length ? "Pair the original computer again, then assign its old records here."
              : !former.length ? "No records from unpaired computers need recovery."
              : (
                <>
                  <label className="ow-field">
                    <span className="ow-field__label">Stored records from</span>
                    <select className="ow-select" aria-label="Stored records from old computer" disabled={busy}
                      value={ownerId} onChange={e => { setOwnerId(e.target.value); setError(""); }}>
                      <option value="">Choose a former computer</option>
                      {former.map(c => <option key={c.deviceId} value={c.deviceId}>
                        {label(c)} · {c.records} record{c.records === 1 ? "" : "s"}
                      </option>)}
                    </select>
                    {source && <small className="ow-muted">{description(source)}</small>}
                  </label>
                  <label className="ow-field">
                    <span className="ow-field__label">Assign to paired computer</span>
                    <select className="ow-select" aria-label="Paired computer to receive access" disabled={busy}
                      value={deviceId} onChange={e => { setDeviceId(e.target.value); setError(""); }}>
                      <option value="">Choose a paired computer</option>
                      {paired.map(c => <option key={c.deviceId} value={c.deviceId}>{label(c)}</option>)}
                    </select>
                  </label>
                  <div role="note">
                    <strong>{target ? label(target) : "The selected computer"}</strong> will be able to read, edit
                    and delete {source ? `all records from ${label(source)}` : "these records"}. Files stay where they are.
                  </div>
                </>
              )}
            {error && <div role="alert">{error}</div>}
          </div>
        </Modal>
      )}
    </div>
  );
}
