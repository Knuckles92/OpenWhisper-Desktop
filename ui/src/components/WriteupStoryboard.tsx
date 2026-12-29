import { useEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, ArrowUp, GripVertical } from "lucide-react";
import { getWalkthroughWriteupScreenshots, type WalkthroughDetail, type WriteupScreenshot } from "../lib/ipc";
import { joinWriteup, moveWriteupRow, splitWriteup, type WriteupDraft, type WriteupRow } from "../lib/writeupRows";
import { ScreenshotCopy, type ScreenshotSelection } from "./WalkthroughShots";
import "./WriteupStoryboard.css";

interface Props {
  detail: WalkthroughDetail;
  version: number;
  markdown: string;
  draft?: WriteupDraft;
  previews: Record<string, string>;
  disabled: boolean;
  onEdit: (draft?: WriteupDraft) => void;
  onZoom: (shot: ScreenshotSelection) => void;
  onNotify: (kind: "success" | "error", message: string) => void;
}

export function WriteupStoryboard({ detail, version, markdown, draft, previews, disabled,
  onEdit, onZoom, onNotify }: Props) {
  const original = useMemo(() => splitWriteup(markdown), [markdown]);
  const rows = useMemo(() => draft ? draft.rows ?? splitWriteup(draft.markdown) : original, [draft, original]);
  const board = useRef<HTMLDivElement>(null);
  const [pictures, setPictures] = useState<Map<string, WriteupScreenshot>>();
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    setError("");
    setPictures(undefined);
    // Resolve the saved references only. Edits must never turn arbitrary
    // Markdown destinations into file reads or network requests.
    void getWalkthroughWriteupScreenshots(detail.id, version).then(shots => {
      if (active) setPictures(new Map(shots.map(shot => [shot.id + ".png", shot])));
    }).catch(err => { if (active) setError(String(err)); });
    return () => { active = false; };
  }, [detail.id, version, markdown]);

  const change = (next: WriteupRow[]) => {
    const unchanged = next.length === original.length && next.every((row, i) =>
      row.line === original[i].line && row.words === original[i].words);
    onEdit(unchanged ? undefined : { rows: next, markdown: joinWriteup(next) });
  };
  const move = (from: number, to: number) => {
    const next = moveWriteupRow(rows, from, to);
    if (disabled || next === rows) return;
    change(next);
    requestAnimationFrame(() => {
      const field = board.current?.querySelectorAll("textarea")[to];
      field?.focus({ preventScroll: true });
      field?.scrollIntoView({ block: "nearest" });
    });
  };

  // Pointer capture works in WebView2 even when native file drops intercept
  // HTML drag events. Measure row centres as the board scrolls.
  const [slot, setSlot] = useState<number>();
  const drag = useRef<{ start: number; y: number; frame?: number } | undefined>(undefined);
  const stopDrag = () => {
    if (drag.current?.frame !== undefined) cancelAnimationFrame(drag.current.frame);
    drag.current = undefined;
    setSlot(undefined);
  };
  useEffect(() => () => {
    if (drag.current?.frame !== undefined) cancelAnimationFrame(drag.current.frame);
  }, []);
  const slotAt = (node: HTMLDivElement, y: number) => {
    const before = Array.from(node.children).findIndex(el => {
      const rect = el.getBoundingClientRect();
      return y < rect.top + rect.height / 2;
    });
    return before < 0 ? node.children.length : before;
  };
  const trackDrag = () => {
    const held = drag.current;
    const node = board.current;
    if (!node || !held) return;
    const bounds = node.getBoundingClientRect();
    const scroll = held.y < bounds.top + 28 ? -8 : held.y > bounds.bottom - 28 ? 8 : 0;
    node.scrollTop += scroll;
    setSlot(slotAt(node, held.y));
    held.frame = requestAnimationFrame(trackDrag);
  };

  return <>
    {error && <span role="alert" className="ow-muted">Couldn't load screenshots. {error}</span>}
    <div className="ow-wt-board ow-writeup-board" ref={board} inert={disabled}
      role="group" aria-label="Write-up storyboard">
      {rows.map((row, index) => {
        const picture = row.target ? pictures?.get(row.target) : undefined;
        const shot = picture && detail.shots.find(item => item.id === picture.shotId);
        const src = picture && (picture.imageDataUrl ?? shot?.imageDataUrl ?? (shot && previews[shot.id]));
        const marker = slot === index ? "before" : slot === rows.length && index === slot - 1 ? "after" : undefined;
        return <div key={row.key} className="ow-wt-shot-row" data-insert={marker}>
          <div className="ow-wt-grip">
            <button type="button" className="ow-wt-grip-btn" disabled={index === 0}
              aria-label="Move step up" title="Move step up" onClick={() => move(index, index - 1)}>
              <ArrowUp size={12}/>
            </button>
            <span className="ow-wt-drag" title="Drag to move this section, or use Alt+Up or Alt+Down in its text"
              onPointerDown={event => {
                if (event.button !== 0 || !event.isPrimary || rows.length < 2) return;
                event.preventDefault();
                event.currentTarget.setPointerCapture(event.pointerId);
                drag.current = { start: event.clientY, y: event.clientY };
              }}
              onPointerMove={event => {
                const held = drag.current;
                if (!held || !event.currentTarget.hasPointerCapture(event.pointerId)) return;
                held.y = event.clientY;
                if (held.frame === undefined && Math.abs(held.y - held.start) >= 5) trackDrag();
              }}
              onPointerUp={event => {
                const target = drag.current?.frame !== undefined && board.current
                  ? slotAt(board.current, event.clientY) : undefined;
                stopDrag();
                if (target !== undefined) move(index, target > index ? target - 1 : target);
              }}
              onLostPointerCapture={stopDrag} onPointerCancel={stopDrag}>
              <GripVertical size={14}/>
            </span>
            <button type="button" className="ow-wt-grip-btn" disabled={index === rows.length - 1}
              aria-label="Move step down" title="Move step down" onClick={() => move(index, index + 1)}>
              <ArrowDown size={12}/>
            </button>
          </div>
          {picture ? <div className="ow-wt-preview" style={{ background: shot?.aspectColor }}>
            <button type="button" className="ow-writeup-preview" title="Open the full screenshot"
              aria-label={`Open full screenshot for section ${index + 1}`}
              onClick={() => onZoom({ id: picture.id, name: picture.id + ".png", background: shot?.aspectColor })}>
              {src && <img src={src} alt={picture.id + ".png"} draggable={false}/>}
            </button>
            <ScreenshotCopy id={detail.id} version={version} shotId={picture.id}
              disabled={disabled} onNotify={onNotify}/>
          </div> : <div className="ow-wt-preview ow-wt-preview--empty">
            {!row.line ? "No screenshot" : !pictures && !error ? "Loading screenshot…" : "Screenshot unavailable"}
          </div>}
          <div className="ow-wt-shot-right">
            <div className="ow-wt-shot-head">
              <span className="ow-wt-step-badge">{index + 1}</span>
            </div>
            <textarea className="ow-wt-shot-editor" value={row.words}
              aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"
              aria-label={`Section ${index + 1} transcript`} placeholder="Add text…"
              onChange={event => change(rows.map(item => item === row ? { ...item, words: event.target.value } : item))}
              onKeyDown={event => {
                if (!event.altKey || !["ArrowUp", "ArrowDown"].includes(event.key)) return;
                event.preventDefault();
                move(index, index + (event.key === "ArrowUp" ? -1 : 1));
              }}/>
          </div>
        </div>;
      })}
    </div>
  </>;
}
