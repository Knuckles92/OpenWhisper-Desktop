import { useCallback, useEffect, useRef, useState } from "react";
import { StickyNote } from "lucide-react";
import { holdWalkthroughNote } from "../lib/ipc";

export function WalkthroughNote({ id, disabled }: { id: string; disabled: boolean }) {
  const down = useRef(false);
  const [held, setHeld] = useState(false);
  const [error, setError] = useState("");
  const change = useCallback((active: boolean) => {
    if (active === down.current) return;
    down.current = active;
    setHeld(active);
    setError("");
    void holdWalkthroughNote(id, active).catch((err) => {
      if (down.current !== active) return;
      down.current = false;
      setHeld(false);
      setError(String(err));
    });
  }, [id]);

  useEffect(() => {
    const release = () => change(false);
    window.addEventListener("blur", release);
    return () => {
      window.removeEventListener("blur", release);
      release();
    };
  }, [change]);
  useEffect(() => { if (disabled) change(false); }, [disabled, change]);

  return <>
    <button type="button" className="ow-btn ow-btn--neutral ow-wt-note-button"
      aria-label="Hold for note" aria-pressed={held} disabled={disabled}
      title="Hold while speaking instructions for the writer. These words stay out of the document."
      onPointerDown={(event) => {
        if (event.button !== 0 || !event.isPrimary) return;
        event.currentTarget.setPointerCapture(event.pointerId);
        change(true);
      }}
      onPointerUp={() => change(false)}
      onLostPointerCapture={() => change(false)}
      onPointerCancel={() => change(false)}
      onPointerMove={(event) => { if (!(event.buttons & 1)) change(false); }}
      onBlur={() => change(false)}
      onKeyDown={(event) => {
        if (event.key === " " || event.key === "Enter") {
          event.preventDefault();
          if (!event.repeat) change(true);
        }
      }}
      onKeyUp={(event) => {
        if (event.key === " " || event.key === "Enter") change(false);
      }}>
      <StickyNote size={14}/>{held ? "Recording note" : "Hold for note"}
    </button>
    {error && <span role="alert">{error}</span>}
  </>;
}

export function AgentNotes({ notes }: { notes?: string[] }) {
  if (!notes?.length) return null;
  return <div className="ow-wt-agent-notes">
    <strong>Note for the writer · Excluded from the document</strong>
    {notes.map((text, i) => <p key={i}>{text}</p>)}
  </div>;
}
