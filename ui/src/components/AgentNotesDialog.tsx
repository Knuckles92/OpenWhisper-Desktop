import { useEffect, useRef, useState } from "react";
import { openRecordReference, recordAnnotation, type AnnotationBadge, type AnnotationKind, type RecordAnnotation } from "../lib/ipc";
import "./reader.css";

export function AgentNoteBadge({ badge, onOpen }: { badge: AnnotationBadge; onOpen: () => void }) {
  const title = [badge.summary, badge.tags.slice(0, 6).map(tag => "#" + tag).join(" "),
    badge.linkCount ? badge.linkCount + (badge.linkCount === 1 ? " link" : " links") : "",
    badge.author].filter(Boolean).join("\n");
  return <button type="button" className="ow-chip ow-chip--purple" aria-label="Agent Notes"
    title={title || "Agent Notes"} onClick={event => { event.stopPropagation(); onOpen(); }}>
    ✦ Note{badge.tags.length > 0 && " · " + badge.tags.length}
  </button>;
}

interface Props {
  kind: AnnotationKind;
  id: string;
  title: string;
  initial?: RecordAnnotation | null;
  onClose: () => void;
  onSaved?: (annotation: RecordAnnotation | null) => void;
}

export function AgentNotesDialog({ kind, id, title, initial, onClose, onSaved }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [saved, setSaved] = useState(initial);
  const [summary, setSummary] = useState(initial?.summary ?? "");
  const [notes, setNotes] = useState(initial?.notes ?? "");
  const [tags, setTags] = useState(initial?.tags.join(", ") ?? "");
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [clear, setClear] = useState(false);
  const [copied, setCopied] = useState("");
  const links = saved?.externalRefs ?? saved?.external_refs ?? [];
  const updated = saved?.updatedAt ?? saved?.updated_at;
  const fullText = [summary.trim(), tags.trim() && "Tags: " + tags.trim(), notes.trim()].filter(Boolean).join("\n\n");

  useEffect(() => {
    const node = dialog.current!;
    node.showModal();
    let active = true;
    // A reader can remain open while a local agent updates this record.
    void recordAnnotation(kind, id).then(value => {
      if (!active) return;
      setSummary(value?.summary ?? "");
      setNotes(value?.notes ?? "");
      setTags(value?.tags.join(", ") ?? "");
      setSaved(value);
      setLoading(false);
    }).catch(err => { if (active) setError(String(err)); });
    return () => { active = false; node.close(); };
  }, [id, kind]);

  async function copy(value: string, name: string) {
    try {
      await navigator.clipboard.writeText(value);
      setCopied(name);
      setError("");
    } catch {
      setError("Clipboard unavailable.");
    }
  }

  async function save() {
    if (loading || busy || saved === undefined) return;
    setBusy(true);
    setError("");
    try {
      const result = await recordAnnotation(kind, id, clear ? {action: "clear"} : {
        action: "save", summary, notes, tags: tags.split(",").map(tag => tag.trim()).filter(Boolean),
      });
      if (onSaved) onSaved(result);
      else onClose();
    } catch (err) {
      setError(String(err));
      setBusy(false);
    }
  }

  function cancel() {
    if (busy) return;
    if (clear) setClear(false);
    else onClose();
  }

  return <dialog ref={dialog} className="ow-reader-editor" aria-label="Agent Notes"
    onCancel={event => { event.preventDefault(); cancel(); }}
    onKeyDown={event => event.stopPropagation()}>
    <form onSubmit={event => {event.preventDefault(); void save();}}>
      <h2>Agent Notes</h2>
      <fieldset disabled={loading || busy} onChange={() => setCopied("")}>
        <strong>{title}</strong>
        <div className="ow-reader-editor__meta ow-row--wrap">
          <span className="ow-selectable">{id}{saved?.author && " · By " + saved.author}
            {updated && " · " + new Date(updated).toLocaleString()}</span>
          <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => void copy(id, "id")}>
            {copied === "id" ? "Copied" : "Copy ID"}
          </button>
        </div>
        {clear ? <p role="alert">Remove the notes, tags and links from this {kind}? The original record will stay unchanged.</p>
          : saved === undefined ? !error && <span role="status">Loading notes…</span> : <>
          <label>Summary<input className="ow-input" maxLength={500} value={summary} onChange={e => setSummary(e.target.value)}/></label>
          <label>Tags (comma-separated)<input className="ow-input" value={tags} onChange={e => setTags(e.target.value)}/></label>
          <label>Notes<textarea className="ow-textarea" rows={7} maxLength={16000}
            value={notes} onChange={e => setNotes(e.target.value)}/></label>
          {!!links.length && <strong>External references</strong>}
          {links.map(({url, system, id: linkId, label}, index) => {
            const value = url || system + ":" + linkId;
            return <div key={index} className="ow-row ow-row--wrap" style={{gap: 6}}>
              <span className="ow-selectable">{label && label + " · "}{value}</span>
              {url && /^https?:\/\//i.test(url) && (
                <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                  onClick={() => void openRecordReference(kind, id, url).catch(err => setError(String(err)))}>
                  Open link
                </button>
              )}
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => void copy(value, String(index))}>
                {copied === String(index) ? "Copied" : "Copy reference"}
              </button>
            </div>;
          })}
        </>}
      </fieldset>
      {error && <p role="alert">{error}</p>}
      <footer>
        {!clear && saved && <button type="button" className="ow-btn ow-btn--danger-outline" style={{ marginRight: "auto" }}
          disabled={loading || busy} onClick={() => setClear(true)}>Clear…</button>}
        {!clear && <button type="button" className="ow-btn ow-btn--neutral"
          onClick={() => void copy(fullText, "notes")} disabled={loading || !fullText}>
          {copied === "notes" ? "Copied" : "Copy Notes"}
        </button>}
        <button type="button" className="ow-btn ow-btn--neutral" disabled={busy} onClick={cancel}>Cancel</button>
        <button className={clear ? "ow-btn ow-btn--danger" : "ow-btn ow-btn--primary"}
          disabled={loading || busy || saved === undefined}>{clear ? "Clear Agent Notes" : "Save"}</button>
      </footer>
    </form>
  </dialog>;
}
