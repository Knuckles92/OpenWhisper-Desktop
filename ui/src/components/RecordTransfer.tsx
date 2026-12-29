import { useEffect, useState } from "react";
import { ArrowDownToLine, ArrowUpFromLine } from "lucide-react";
import { bringBackRemoteDictations, listMeetings, listWalkthroughs, queryHistory, transferRemoteRecords } from "../lib/ipc";

type Kind = "dictation" | "meeting" | "walkthrough";
type Row = { id: string; title: string; detail: string; date: string };
const pageSize = 25;

async function candidates(kind: Kind, offset: number): Promise<Row[]> {
  if (kind === "walkthrough") {
    const guides = await listWalkthroughs();
    return guides.filter(g => g.status === "ready")
      .slice(offset, offset + pageSize + 1)
      .map(({ id, title, shotCount, createdAt }) => ({
        id, title, detail: `${shotCount} screenshot${shotCount === 1 ? "" : "s"}`, date: createdAt,
      }));
  }
  if (kind === "meeting") {
    const meetings = await listMeetings({ localOnly: true, limit: 500 });
    return meetings.filter(m => !m.originDeviceName && m.status === "completed")
      .slice(offset, offset + pageSize + 1)
      .map(({ id, title, wordCount, startedAt }) => ({ id, title, detail: `${wordCount} words`, date: startedAt }));
  }
  const entries = await queryHistory({ localOnly: true, limit: pageSize + 1, offset });
  return entries.map(({ id, title, wordCount, createdAt }) => ({ id, title, detail: `${wordCount} words`, date: createdAt }));
}

// Mount for one destination. Opening discovery alone never needs local records.
export function RecordTransfer({ host, scope }: { host: string; scope?: string | null }) {
  const [kind, setKind] = useState<Kind | null>(null);
  const [offset, setOffset] = useState(0);
  const [items, setItems] = useState<Row[] | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [audio, setAudio] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");

  function choose(next: Kind | null, start = 0) {
    setKind(next);
    setOffset(start);
    setItems(null);
    setSelected([]);
    setAudio(false);
    setMessage("");
  }

  useEffect(() => {
    if (!kind) return;
    let active = true;
    void candidates(kind, offset).then(rows => {
      if (active) setItems(rows);
    }).catch(err => {
      if (active) {
        setItems([]);
        setMessage(`Could not load records. ${String(err)}`);
      }
    });
    return () => { active = false; };
  }, [kind, offset]);

  async function send() {
    if (!kind || !selected.length || busy || !scope) return;
    setBusy(true);
    setMessage("");
    try {
      const result = await transferRemoteRecords(selected, kind, audio, scope);
      if (result.transferred === selected.length) choose(null);
      setMessage(result.message);
    } catch (err) {
      setMessage(`Transfer failed. ${String(err)}`);
    } finally {
      setBusy(false);
    }
  }

  async function bringBack() {
    if (busy || !scope) return;
    setBusy(true);
    setMessage("");
    try {
      setMessage((await bringBackRemoteDictations(scope)).message);
    } catch (err) {
      setMessage(`Could not bring back dictations. ${String(err)}`);
    } finally {
      setBusy(false);
    }
  }

  if (!scope) return <span role="status">Refresh the paired computer before transferring records.</span>;
  return (
    <div style={{ display: "grid", gap: 8, minWidth: 0, overflowWrap: "anywhere" }}>
      {!kind ? (
        <div className="ow-row ow-row--wrap">
          <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy}
            onClick={() => choose("dictation")}><ArrowUpFromLine size={13} />Choose records…</button>
          <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy}
            onClick={() => void bringBack()}><ArrowDownToLine size={13} />Bring back dictations</button>
        </div>
      ) : (
        <>
          <div className="ow-row ow-row--wrap ow-row--between">
            <strong>Send a copy to {host}</strong>
            <select className="ow-select" aria-label="Record type" value={kind} disabled={busy}
              style={{ width: "auto" }} onChange={e => choose(e.target.value as Kind)}>
              <option value="dictation">Dictations</option>
              <option value="meeting">Finished meetings</option>
              <option value="walkthrough">Walkthroughs</option>
            </select>
          </div>
          <div className="ow-list" style={{ maxHeight: 180, overflowY: "auto", minWidth: 0 }}>
            {!items && <span role="status">Loading records…</span>}
            {items?.length === 0 && !message && <span className="ow-muted">No records here yet.</span>}
            {items?.slice(0, pageSize).map(row => (
              <label key={row.id} className="ow-row" style={{ padding: "5px 2px", cursor: "pointer" }}>
                <input type="checkbox" disabled={busy} checked={selected.includes(row.id)}
                  onChange={() => setSelected(ids => ids.includes(row.id)
                    ? ids.filter(id => id !== row.id) : [...ids, row.id])} />
                <span style={{ minWidth: 0 }}>
                  {row.title || "Untitled"}
                  <small className="ow-muted" style={{ display: "block" }}>
                    {new Date(row.date).toLocaleString()} · {row.detail}
                  </small>
                </span>
              </label>
            ))}
          </div>
          {(offset > 0 || (items?.length ?? 0) > pageSize) && (
            <div className="ow-row ow-row--wrap">
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={busy || !offset || !!selected.length} onClick={() => choose(kind, offset - pageSize)}>Newer</button>
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={busy || (items?.length ?? 0) <= pageSize || !!selected.length}
                onClick={() => choose(kind, offset + pageSize)}>Older</button>
              {!!selected.length && <small>Clear the selection to change pages.</small>}
            </div>
          )}
          <div className="ow-row ow-row--wrap">
            {kind === "walkthrough" ? (
              <small className="ow-muted">Includes screenshots and documents. Audio stays here.</small>
            ) : (
              <label className="ow-row">
                <input type="checkbox" disabled={busy} checked={audio} onChange={e => setAudio(e.target.checked)} />
                {kind === "meeting" ? "Include audio and meeting screenshots" : "Include audio"}
              </label>
            )}
            <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy}
              onClick={() => choose(null)}>Cancel</button>
            <button type="button" className="ow-btn ow-btn--primary ow-btn--sm" disabled={busy || !selected.length}
              onClick={() => void send()}>{busy ? "Sending…" : `Send selected (${selected.length})`}</button>
          </div>
        </>
      )}
      {message && <div role="status">{message}</div>}
    </div>
  );
}
