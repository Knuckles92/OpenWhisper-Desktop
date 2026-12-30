import { useEffect, useRef, useState } from "react";
import { Ellipsis, StickyNote, Trash2 } from "lucide-react";
import type { MeetingSummary } from "../lib/ipc";
import { formatDurationSec, meetingProcessingFailed, meetingStatusLabel } from "../lib/format";
import { locationLabel } from "../lib/pairedRecords";
import { AgentNoteBadge } from "./AgentNotesDialog";
import { RefChip } from "./RefChip";

export type MeetingCardAction = "read" | "edit" | "web" | "copy" | "reference" | "folder" | "notes" | "delete";

export function meetingCardActions(item: MeetingSummary) {
  const local = !item.storedOn && !item.originDeviceId && !item.originDeviceName;
  const ready = item.status === "completed";
  const host = item.storedOn?.host;
  const actions: { action: MeetingCardAction; label: string; disabled?: boolean }[] = [
    { action: "read", label: host ? `Open from ${host}` : "Read meeting…" },
  ];
  if (local) {
    actions.push({ action: "web", label: "Open in Web UI", disabled: !ready });
    actions.push({ action: "edit", label: "Edit meeting…", disabled: !ready });
  }
  if (!host) {
    actions.push({ action: "copy", label: "Copy transcript", disabled: item.wordCount === 0 });
    if (item.ref) actions.push({ action: "reference", label: `Copy reference (${item.ref})` });
  }
  if (local) {
    actions.push({ action: "folder", label: "Show in Folder", disabled: !(item.hasRecordingFolder ?? item.audioPath) });
    actions.push({ action: "notes", label: item.agentBadge ? "Agent Notes…" : "Add Agent Note…" });
  }
  actions.push({ action: "delete", label: host ? `Delete from ${host}` : "Delete" });
  return actions;
}

export function meetingCardWarning(item: MeetingSummary) {
  if (item.storedOn || item.status !== "completed") return "";
  if (item.failedStart && !item.hasAudio) return "Meeting failed to start";
  if (!item.wordCount) return item.hasAudio === false ? "No audio or transcript captured" : "No transcript captured";
  return item.hasAudio === false ? "No audio captured" : "";
}

export function MeetingSidebarCard({ item, date, onAction }: {
  item: MeetingSummary;
  date: string;
  onAction: (item: MeetingSummary, action: MeetingCardAction) => void;
}) {
  const card = useRef<HTMLElement>(null);
  const [menu, setMenu] = useState(false);
  const actions = meetingCardActions(item);
  const notes = actions.some(a => a.action === "notes");
  const warning = meetingCardWarning(item);
  const location = locationLabel(item);
  const incomplete = meetingProcessingFailed(item);
  const run = (action: MeetingCardAction) => {
    setMenu(false);
    onAction(item, action);
  };
  useEffect(() => {
    if (!menu) return;
    const close = (e: PointerEvent) => { if (!card.current?.contains(e.target as Node)) setMenu(false); };
    const escape = (e: KeyboardEvent) => { if (e.key === "Escape") setMenu(false); };
    window.addEventListener("pointerdown", close);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("pointerdown", close);
      window.removeEventListener("keydown", escape);
    };
  }, [menu]);
  return <article className="ow-mtg-card" ref={card} tabIndex={0}
    onClick={() => run("read")} onContextMenu={e => { e.preventDefault(); setMenu(true); }}
    onKeyDown={e => {
      if (e.currentTarget === e.target && (e.key === "Enter" || e.key === " ")) {
        e.preventDefault();
        run("read");
      }
    }}>
    <div className="ow-mtg-card__top">
      <RefChip value={item.ref} />
      <strong className="ow-mtg-card__title" style={{flex:1,overflowWrap:"anywhere"}}>{item.title}</strong>
      {notes && (item.agentBadge
        ? <AgentNoteBadge badge={item.agentBadge} onOpen={() => run("notes")} />
        : <button type="button" className="ow-hist-card__action-ghost" title="Add Agent Note" aria-label="Add Agent Note"
          onClick={e => { e.stopPropagation(); run("notes"); }}><StickyNote size={13}/></button>)}
      <button type="button" className="ow-hist-card__action-ghost" title="Delete meeting" aria-label="Delete meeting"
        onClick={e => { e.stopPropagation(); run("delete"); }}><Trash2 size={12}/></button>
      <button type="button" className="ow-btn ow-btn--ghost ow-btn--icon" aria-label="Meeting options"
        aria-expanded={menu} onClick={e => { e.stopPropagation(); setMenu(!menu); }}><Ellipsis size={15}/></button>
    </div>
    {menu && <div role="group" aria-label="Meeting actions" style={{display:"grid",gap:4}}
      onClick={e => e.stopPropagation()}>
      {actions.map(({action,label,disabled}) => <button key={action} type="button" disabled={disabled}
        className={action === "delete" ? "ow-menu-row ow-menu-row--danger" : "ow-menu-row"}
        onClick={() => run(action)}>{label}</button>)}
    </div>}
    <div className="ow-hist-card__date">{date}</div>
    {location && <span className="ow-record-origin" title={location}>{location}</span>}
    {item.previewText && <p className="ow-mtg-card__sub" style={{overflowWrap:"anywhere"}}>{item.previewText}</p>}
    {warning && <span className="ow-chip ow-chip--warning" style={{alignSelf:"flex-start"}}>{warning}</span>}
    <p className="ow-mtg-card__sub">
      {!item.storedOn && <>{item.speakerCount} {item.speakerCount === 1 ? "speaker" : "speakers"} · {item.wordCount.toLocaleString()} words · </>}
      {item.engineLabel}
    </p>
    <div className="ow-mtg-card__footer" style={{flexWrap:"wrap"}}>
      <span className="ow-hist-card__meta">{formatDurationSec(item.durationSec)}</span>
      <span className={`ow-chip ow-chip--${item.status === "completed" && !incomplete && !item.failedStart ? "success" : "warning"}`}>
        {item.failedStart ? "Failed" : incomplete ? "Incomplete" : meetingStatusLabel[item.status]}
      </span>
      {item.hasInsights && <span className="ow-chip ow-chip--purple">Insights</span>}
    </div>
  </article>;
}

