import { useEffect, useRef, useState } from "react";
import { Ellipsis } from "lucide-react";
import { formatDurationSec } from "../lib/format";
import {
  getWalkthroughPreview, openWalkthroughDocument, type WalkthroughSummary,
} from "../lib/ipc";
import { AgentNoteBadge, AgentNotesDialog } from "./AgentNotesDialog";
import { RefChip } from "./RefChip";

interface Props {
  item: WalkthroughSummary;
  date: string;
  onOpen: (id: string) => void;
  onNotesChanged: () => void;
  onNotify: (kind: "info" | "success" | "error", text: string) => void;
}

export function WalkthroughSidebarCard({ item, date, onOpen, onNotify, onNotesChanged }: Props) {
  const card = useRef<HTMLElement>(null);
  const [menu, setMenu] = useState(false);
  const [notes, setNotes] = useState(false);
  const [preview, setPreview] = useState<string>();
  useEffect(() => {
    if (!item.shotCount || !card.current) return;
    let active = true;
    // A long library should never decode every screenshot on sidebar open.
    const observer = new IntersectionObserver(entries => {
      if (!entries.some(e => e.isIntersecting)) return;
      observer.disconnect();
      void getWalkthroughPreview(item.id, undefined, true).then(shot => {
        if (active) setPreview(shot?.imageDataUrl || shot?.aspectColor);
      }).catch(() => {});
    });
    observer.observe(card.current);
    return () => { active = false; observer.disconnect(); };
  }, [item.id, item.shotCount]);

  useEffect(() => {
    if (!menu) return;
    const down = (e: PointerEvent) => { if (!card.current?.contains(e.target as Node)) setMenu(false); };
    const escape = (e: KeyboardEvent) => { if (e.key === "Escape") setMenu(false); };
    window.addEventListener("pointerdown", down);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("pointerdown", down);
      window.removeEventListener("keydown", escape);
    };
  }, [menu]);

  const open = () => { setMenu(false); onOpen(item.id); };
  const copy = (text: string) => {
    void navigator.clipboard.writeText(text).then(() => onNotify("success", "Copied."))
      .catch(err => onNotify("error", String(err)));
  };
  return <>
    <article className="ow-wt-card" tabIndex={0} ref={card}
      onClick={open} onContextMenu={e => { e.preventDefault(); setMenu(true); }}
      onKeyDown={e => {
        if (e.currentTarget === e.target && (e.key === "Enter" || e.key === " ")) {
          e.preventDefault();
          open();
        }
      }}>
      <div className="ow-wt-card__top">
        <span className="ow-hist-card__date"><RefChip value={item.ref} /> {date}</span>
        {item.agentBadge && <AgentNoteBadge badge={item.agentBadge} onOpen={() => { setMenu(false); setNotes(true); }} />}
        <button className="ow-btn ow-btn--ghost ow-btn--icon" aria-label="Walkthrough options"
          aria-expanded={menu} onClick={e => { e.stopPropagation(); setMenu(!menu); }}>
          <Ellipsis size={15}/>
        </button>
      </div>
      {menu && <div role="group" aria-label="Walkthrough actions" style={{display:"grid", gap:4}}
        onClick={e => {e.stopPropagation(); setMenu(false);}}>
        <button className="ow-menu-row" onClick={open}>Open walkthrough</button>
        {item.ref && <button className="ow-menu-row" onClick={() => copy(item.ref!)}>Copy reference ({item.ref})</button>}
        <button className="ow-menu-row" onClick={() => setNotes(true)}>Agent Notes…</button>
        {(item.status === "ready" || item.status === "interrupted") && <button className="ow-menu-row"
          onClick={() => void openWalkthroughDocument(item.id, 1, "reveal").catch(err => onNotify("error", String(err)))}>
          Show in folder
        </button>}
      </div>}
      <div className="ow-wt-card__title">{item.title}</div>
      {preview && <div aria-hidden="true" className="ow-wt-card__thumb" style={{
        background: preview.startsWith("data:image/") ? "url(" + preview + ") center/cover" : preview,
      }}/>}
      <div className="ow-wt-card__meta">
        {item.shotCount} {item.shotCount === 1 ? "screenshot" : "screenshots"} · {formatDurationSec(item.durationSec)}
        {item.status === "interrupted" ? " · Interrupted" : item.writtenUp ? " · AI write-up" : ""}
      </div>
    </article>
    {notes && <AgentNotesDialog kind="walkthrough" id={item.id}
      onSaved={() => { setNotes(false); onNotesChanged(); }}
      title={[item.ref, item.title].filter(Boolean).join(" · ")} onClose={() => setNotes(false)} />}
  </>;
}
