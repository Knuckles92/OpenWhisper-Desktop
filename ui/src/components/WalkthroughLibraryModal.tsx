import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { RefreshCw, Search } from "lucide-react";
import {
  deleteWalkthrough, getCoreSettings, getWalkthroughDetail, listWalkthroughs, subscribeEvent,
  setWalkthroughRetention, walkthroughRetention, walkthroughStyles,
  type AppSettings, type WalkthroughDetail, type WalkthroughPromptState,
  type WalkthroughRetention, type WalkthroughSummary,
} from "../lib/ipc";
import { formatDurationSec, formatRelativeTime } from "../lib/format";
import { Modal } from "./Modal";
import { RefChip } from "./RefChip";
import { WalkthroughDraft } from "./WalkthroughDraft";
import { useWalkthroughWriting } from "./useWalkthroughWriting";
import { WalkthroughReview, idleReview } from "./WalkthroughReview";
import { useWalkthroughPreviews } from "./useWalkthroughPreviews";

export interface WalkthroughLibraryModalProps {
  open: boolean;
  settings: AppSettings;
  initialWalkthroughId?: string | null;
  onClose: () => void;
  onResume: () => void;
  onDirtyChange?: (dirty: boolean) => void;
  onNotify: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

const RETENTION_OPTIONS = [
  { days: 0, label: "Forever" },
  { days: 7, label: "1 week" },
  { days: 30, label: "30 days" },
  { days: 90, label: "90 days" },
  { days: 365, label: "1 year" },
];

type Request = { kind: "retention"; days: number; label: string } | { kind: "select"; id: string } |
  { kind: "refresh" | "close" };

export function WalkthroughLibraryModal(props: WalkthroughLibraryModalProps) {
  return props.open ? <Library {...props}/> : null;
}

function Library({ settings, initialWalkthroughId, onClose, onResume, onDirtyChange, onNotify }: WalkthroughLibraryModalProps) {
  const [items, setItems] = useState<WalkthroughSummary[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [detail, setDetail] = useState<WalkthroughDetail | null>(null);
  const [query, setQuery] = useState("");
  const [prompt, setPrompt] = useState<WalkthroughPromptState>({ instructions: "", styles: [] });
  const [retention, setRetention] = useState<WalkthroughRetention>();
  const [pending, setPending] = useState<Request>();
  const [review, setReview] = useState(idleReview);
  useLayoutEffect(() => {
    onDirtyChange?.(review.dirty);
    return () => onDirtyChange?.(false);
  }, [review.dirty, onDirtyChange]);
  const writing = useWalkthroughWriting();
  const [running, setRunning] = useState(false);
  const busy = running || review.busy || review.modal;
  const version = useRef(0);
  const { previews } = useWalkthroughPreviews(detail?.status === "interrupted" ? detail : null);

  const refresh = useCallback(async (preferred?: string | null) => {
    const ticket = ++version.current;
    setRunning(true);
    try {
      const [list, policy, styles, core] = await Promise.all([
        listWalkthroughs(), walkthroughRetention(), walkthroughStyles(), getCoreSettings(),
      ]);
      if (version.current !== ticket) return;
      setItems(list);
      setRetention(policy);
      setPrompt({ styles, instructions: core.walkthrough_write_up_instructions });
      setSelectedId((prev) => {
        const id = preferred ?? prev;
        return id && list.some((w) => w.id === id) ? id : list[0]?.id ?? null;
      });
    } catch (err) {
      if (version.current === ticket) onNotify("error", `Could not load walkthroughs: ${String(err)}`);
    } finally {
      if (version.current === ticket) setRunning(false);
    }
  }, [onNotify]);

  useEffect(() => {
    void refresh(initialWalkthroughId);
    return () => { version.current++; };
  }, [initialWalkthroughId, refresh]);

  const [revision, setRevision] = useState(0);
  useEffect(() => {
    setDetail(null);
    if (!selectedId) return;
    let active = true;
    void getWalkthroughDetail(selectedId).then((d) => {
      if (active) setDetail(d);
    }).catch((err) => {
      if (active) onNotify("error", String(err));
    });
    return () => { active = false; };
  }, [onNotify, selectedId, revision]);

  useEffect(() => {
    let active = true;
    const stop = subscribeEvent("walkthrough:removed", ({ ids }) => {
      if (!active) return;
      setItems((prev) => prev.filter((w) => !ids.includes(w.id)));
      // Keep an open edit on screen so its words can still be copied.
      if (!review.dirty && !review.busy) setSelectedId((prev) => prev && ids.includes(prev) ? null : prev);
    });
    return () => { active = false; void stop.then((unlisten) => unlisten()); };
  }, [review.dirty, review.busy]);

  const apply = async (request: Request) => {
    setPending(undefined);
    switch (request.kind) {
      case "close": onClose(); return;
      case "select": setSelectedId(request.id); return;
      case "refresh": setRevision((n) => n + 1); await refresh(); return;
      case "retention": {
        if (!retention) return;
        setRunning(true);
        try {
          const report = await setWalkthroughRetention(retention, request.days);
          const removed = report.removed.length;
          const message = removed ? `Removed ${removed} expired walkthrough${removed === 1 ? "" : "s"}.` : "Retention updated.";
          onNotify(report.skipped ? "warning" : "success", report.skipped
            ? `${message} Kept ${report.skipped} folders that could not be safely removed.` : message);
          setRevision((n) => n + 1);
        } catch (err) {
          onNotify("error", `Could not update retention: ${String(err)}`);
        } finally {
          await refresh();
        }
      }
    }
  };

  const request = (action: Request) => {
    if (action.kind === "close" && review.cancelWriteup) {
      review.cancelWriteup();
      return;
    }
    if (busy || pending) return;
    if (action.kind === "select" && action.id === selectedId) return;
    if (action.kind === "retention" && action.days === retention?.days) return;
    if (review.dirty || (action.kind === "retention" && action.days > 0)) setPending(action);
    else void apply(action);
  };

  useLayoutEffect(() => {
    if ((busy && !review.cancelWriteup) || pending) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) {
        event.preventDefault();
        if (review.cancelWriteup) review.cancelWriteup();
        else if (review.dirty) setPending({ kind: "close" });
        else onClose();
      }
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [busy, pending, review.dirty, review.cancelWriteup, onClose]);

  const [matching, setMatching] = useState<Set<string>>();
  useEffect(() => {
    if (!query.trim()) { setMatching(undefined); return; }
    let active = true;
    const timer = window.setTimeout(() => {
      void listWalkthroughs(query).then(rows => {
        if (active) setMatching(new Set(rows.map(w => w.id)));
      }).catch(err => { if (active) onNotify("error", String(err)); });
    }, 150);
    return () => { active = false; window.clearTimeout(timer); };
  }, [items, query, onNotify]);
  const filtered = matching ? items.filter(w => matching.has(w.id)) : items;
  const choices = retention && !RETENTION_OPTIONS.some((r) => r.days === retention.days)
    ? [...RETENTION_OPTIONS, { days: retention.days, label: `${retention.days} days` }] : RETENTION_OPTIONS;

  const setCurrent = (updated: WalkthroughDetail | null) => {
    setDetail(updated);
    if (updated) setItems((prev) => prev.map((w) => w.id === updated.id ? updated : w));
    else void refresh();
  };
  const deleteDraft = async (id: string) => {
    setRunning(true);
    try {
      await deleteWalkthrough(id);
      await refresh();
    } catch (err) {
      onNotify("error", `Delete failed: ${String(err)}`);
    } finally { setRunning(false); }
  };
  const enabling = pending?.kind === "retention" && pending.days > 0;

  return <>
    <div className="ow-modal-backdrop" role="dialog" aria-modal="true" aria-label="Walkthrough Library"
      onClick={() => request({ kind: "close" })}>
      <div className="ow-wt-lib-dialog" onClick={(e) => e.stopPropagation()} inert={!!pending}>
        <div className="ow-wt-lib-dialog__body">
          <aside className="ow-wt-lib-rail">
            <div className="ow-wt-lib-rail__head">
              <h3>Walkthroughs</h3>
              <span className="ow-wt-lib-rail__count">{filtered.length}</span>
              <button type="button" className="ow-sidebar__icon-btn" disabled={busy}
                onClick={() => request({ kind: "refresh" })} aria-label="Refresh walkthroughs" title="Refresh walkthroughs">
                <RefreshCw size={14}/>
              </button>
            </div>
            <div className="ow-sidebar__search">
              <Search size={13} className="ow-sidebar__search-icon"/>
              <input type="search" className="ow-sidebar__search-input" placeholder="Search walkthroughs..."
                aria-label="Search walkthroughs" value={query} onChange={(e) => setQuery(e.target.value)}/>
            </div>
            <div className="ow-wt-lib-rail__list">
              {!filtered.length && <div className="ow-sidebar__empty">{running ? "Loading…" : "No walkthroughs found"}</div>}
              {filtered.map((wt) => (
                <button key={wt.id} type="button" disabled={busy} aria-pressed={selectedId === wt.id}
                  className={`ow-wt-lib-item ${selectedId === wt.id ? "is-selected" : ""}`}
                  onClick={() => request({ kind: "select", id: wt.id })}>
                  <div className="ow-wt-lib-item__title">{wt.title} <RefChip value={wt.ref}/></div>
                  <div className="ow-wt-lib-item__meta">
                    {wt.status === "interrupted" && <span className="ow-pill ow-pill--warning">Interrupted</span>}
                    <span>{wt.shotCount} shot{wt.shotCount === 1 ? "" : "s"}</span>
                    <span>·</span><span>{formatDurationSec(wt.durationSec)}</span>
                    <span>·</span><span>{formatRelativeTime(wt.createdAt)}</span>
                  </div>
                </button>
              ))}
            </div>
            <div className="ow-wt-lib-rail__foot">
              <label htmlFor="wtRetentionSelect" className="ow-wt-lib-rail__retention-label">Keep walkthroughs</label>
              <select id="wtRetentionSelect" className="ow-select" disabled={!retention || busy}
                value={retention?.days ?? 0} onChange={(event) => {
                  const select = event.target;
                  request({ kind: "retention", days: Number(select.value), label: select.selectedOptions[0].label });
                }}>
                {choices.map(({ days, label }) => <option key={days} value={days}>{label}</option>)}
              </select>
            </div>
          </aside>

          <main className="ow-wt-lib-stage">
            {!detail ? (
              <div className="ow-wt-lib-stage__empty">Select a walkthrough to review its storyboard.</div>
            ) : detail.status === "interrupted" ? (
              <WalkthroughDraft key={detail.id} detail={detail} previews={previews}
                writeupStyle={settings.walkthroughAiWriteup ? "Walkthrough" : undefined}
                onBusy={setRunning} onDelete={() => void deleteDraft(detail.id)}
                onChanged={(updated) => {
                  if (updated.status === "capturing") { onResume(); return; }
                  setCurrent(updated);
                  onNotify("success", updated.status === "ready" ? "Walkthrough recovered" : "Recording attached");
                }}/>
            ) : detail.status !== "ready" ? (
              <div className="ow-wt-lib-stage__empty">Finish this walkthrough to review it.</div>
            ) : (
              <WalkthroughReview key={detail.id} writing={writing} openDetail={detail} setOpenDetail={setCurrent}
                exportFormat={settings.walkthroughDefaultExport} aiWriteupOn={settings.walkthroughAiWriteup}
                instructions={prompt.instructions} styles={prompt.styles} onSaved={setPrompt}
                onNotify={onNotify} onStatus={setReview}/>
            )}
          </main>
        </div>
        <div className="ow-wt-lib-dialog__foot">
          <button type="button" className="ow-btn ow-btn--neutral" disabled={busy && !review.cancelWriteup}
            title={review.cancelWriteup ? "Stop the write-up and stay in the Library" : undefined}
            onClick={() => request({ kind: "close" })}>Close</button>
        </div>
      </div>
    </div>
    {pending && <Modal open title={enabling ? "Keep walkthroughs" : "Discard unsaved changes?"}
      onClose={() => setPending(undefined)}
      footer={<div className="ow-row" style={{ gap: 8 }}>
        <button type="button" autoFocus className="ow-btn ow-btn--neutral" onClick={() => setPending(undefined)}>Cancel</button>
        <button type="button" className="ow-btn ow-btn--danger" onClick={() => void apply(pending)}>
          {enabling ? "Delete expired walkthroughs" : "Discard changes"}
        </button>
      </div>}>
      {enabling && <p>Delete completed walkthroughs older than {pending.label.toLowerCase()} now and at each startup?
        Interrupted drafts and standalone screenshots are kept.</p>}
      {review.dirty && <p>Unsaved changes to “{detail?.title}” will be discarded.</p>}
    </Modal>}
  </>;
}
