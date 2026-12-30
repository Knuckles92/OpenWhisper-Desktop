import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, ArrowUp, ChevronLeft, ChevronRight, Copy, ExternalLink, FolderOpen, GripVertical, MoreHorizontal,
  PenTool, RefreshCw, Sparkles, Trash2, X } from "lucide-react";
import {
  copyWalkthrough, deleteWalkthrough, exportWalkthrough, generateWalkthroughWriteup, isTauriRuntime,
  openWalkthroughDocument, type WalkthroughDocumentAction, type WalkthroughDestination,
  saveWalkthroughShotMarkup, updateSettings, updateWalkthrough, type WalkthroughCopyFormat, type WalkthroughDetail,
  type WalkthroughExportFormat, type WalkthroughExportOutcome, type WalkthroughPromptState,
  type WalkthroughShot, type WalkthroughStyle,
} from "../lib/ipc";
import { formatBytes, formatDurationSec } from "../lib/format";
import type { WritingState } from "./useWalkthroughWriting";
import { WalkthroughWritingStatus } from "./WalkthroughWritingStatus";
import { Modal } from "./Modal";
import { useConfirm } from "./useConfirm";
import { SegmentedControl } from "./SegmentedControl";
import { SnapCanvas } from "./SnapCanvas";
import { Switch } from "./Switch";
import { AgentNotes } from "./WalkthroughNote";
import { WalkthroughSend, sendSelectedWalkthrough } from "./WalkthroughSend";
import { WalkthroughPrompt, styleFor } from "./WalkthroughPrompt";
import { useWalkthroughPreviews } from "./useWalkthroughPreviews";
import { ScreenshotCopy, ScreenshotViewer, type ScreenshotSelection } from "./WalkthroughShots";
import { WriteupStoryboard } from "./WriteupStoryboard";
import type { WriteupDraft } from "../lib/writeupRows";
import { spokenSnapshot } from "../lib/walkthroughReview";

export const COPY_LABELS: Record<WalkthroughCopyFormat, string> = {
  pdf: "PDF", agent_task: "Agent", both: "PDF + Markdown", markdown: "Markdown", docx: "Word",
};

export function copyConfirmation(format: WalkthroughCopyFormat) {
  return format === "agent_task"
    ? "Instructions copied. Paste them, then attach the PDF to your chat."
    : COPY_LABELS[format] + " copied to the clipboard";
}

export interface ReviewStatus {
  cancelWriteup?: () => void;
  dirty: boolean;
  busy: boolean;
  modal: boolean;
  mode: "writeup" | "spoken";
}

export const idleReview: ReviewStatus = { dirty: false, busy: false, modal: false, mode: "spoken" };

interface Props {
  writing: WritingState;
  openDetail: WalkthroughDetail;
  setOpenDetail: (detail: WalkthroughDetail | null) => void;
  exportFormat: WalkthroughCopyFormat;
  aiWriteupOn: boolean;
  instructions: string;
  styles: WalkthroughStyle[];
  onSaved: (state: WalkthroughPromptState) => void;
  onOpenLibrary?: (id: string) => void;
  onCloseStoryboard?: () => void;
  onNotify: (kind: "success" | "warning" | "error" | "info", message: string) => void;
  onWalkthroughsChanged?: () => void;
  onStatus: (state: ReviewStatus) => void;
}

export function WalkthroughReview({
  writing, openDetail, setOpenDetail, exportFormat, aiWriteupOn, instructions, styles, onSaved,
  onOpenLibrary, onCloseStoryboard, onNotify, onWalkthroughsChanged, onStatus,
}: Props) {
  const [draftTail, setDraftTail] = useState<string>();
  const [draftWriteup, setDraftWriteup] = useState<WriteupDraft>();
  const [raw, setRaw] = useState(false);
  const [zoom, setZoom] = useState<ScreenshotSelection>();
  const [redo, setRedo] = useState(false);
  const writeupStyle = styleFor(instructions, styles)?.name ?? (instructions ? "Your own" : "Walkthrough");
  const dragged = useRef<number | null>(null);
  const board = useRef<HTMLDivElement>(null);
  const { previews, setPreviews, previewCache } = useWalkthroughPreviews(openDetail);
  // Review storyboard state
  const [reviewMode, setReviewMode] = useState<"writeup" | "spoken">((openDetail.writeupVersions?.length ?? 0) > 1 ? "writeup" : "spoken");
  const [draftShots, setDraftShots] = useState<WalkthroughShot[] | null>(openDetail.shots);
  const [dirty, setDirty] = useState(false);
  const [savingDraft, setSavingDraft] = useState(false);
  const [operation, setOperation] = useState<string>();
  const writingHere = writing.job?.id === openDetail.id;
  const generatingWriteup = !!operation || writingHere;
  const cancelWriteup = writingHere && operation === writing.job?.operation && !writing.stopping
    ? writing.cancel : undefined;
  const [annotatingShotId, setAnnotatingShotId] = useState<string | null>(null);
  const [overflowMenuOpen, setOverflowMenuOpen] = useState(false);
  const [lastExport, setLastExport] = useState<WalkthroughExportOutcome | null>(null);
  const [deleteConfirmId, setDeleteConfirmId] = useState<string | null>(null);

  const activeShots = draftShots ?? openDetail.shots;
  // Only the browser demo can use SnapCanvas's sample backdrop. A real guide
  // must wait for the full image, otherwise saving replaces it with a mock.
  const sampleBackdrop = !isTauriRuntime();
  const annotatingShot = activeShots.find((s) => s.id === annotatingShotId) ?? null;
  const [choosingAgent, setChoosingAgent] = useState(false);
  const { ask, confirmation } = useConfirm();
  const modal = !!zoom || !!annotatingShot || !!deleteConfirmId || redo || choosingAgent || !!confirmation;
  const [publishing, setPublishing] = useState(false);
  const busy = savingDraft || generatingWriteup || publishing;
  // Library must handle Escape as soon as the Cancel button becomes visible.
  useLayoutEffect(() => {
    onStatus({ dirty, busy, modal, mode: reviewMode, cancelWriteup });
  }, [dirty, busy, modal, reviewMode, onStatus, cancelWriteup]);
  useLayoutEffect(() => () => onStatus(idleReview), [onStatus]);
  useEffect(() => {
    if (!dirty) setDraftShots(openDetail.shots);
  }, [openDetail.shots, dirty]);

  // Opening the save bar changes the viewport. Keep the field the user was
  // typing into visible without moving the surrounding window.
  useEffect(() => {
    if (!dirty) return;
    const frame = requestAnimationFrame(() => {
      const active = document.activeElement;
      if (active instanceof HTMLTextAreaElement && board.current?.contains(active)) {
        active.scrollIntoView({ block: "nearest", inline: "nearest" });
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [dirty]);

  const updateDraftShots = (next: WalkthroughShot[]) => {
    let step = 1;
    const renumbered = next.map((s) => ({
      ...s,
      stepNumber: s.included === false ? s.stepNumber : step++,
    }));
    setDraftShots(renumbered);
    setDirty(true);
  };

  const handleMoveShot = (idx: number, delta: number) => {
    const target = idx + delta;
    if (target < 0 || target >= activeShots.length) return;
    const next = [...activeShots];
    const [moved] = next.splice(idx, 1);
    next.splice(target, 0, moved);
    updateDraftShots(next);
  };

  const handleToggleInclude = (shotId: string, included: boolean) => {
    const next = activeShots.map((s) => (s.id === shotId ? { ...s, included } : s));
    updateDraftShots(next);
  };

  const handleEditNarration = (shotId: string, narration: string) => {
    const next = activeShots.map((s) => (s.id === shotId ? { ...s, narration } : s));
    setDraftShots(next);
    setDirty(true);
  };

  const handleDiscardEdits = () => {
    setDraftShots(openDetail.shots);
    setDraftTail(undefined);
    setDraftWriteup(undefined);
    setDirty(false);
  };

  // Copy and redo use the version on disk. Never continue after a failed save.
  const saveChanges = async () => {
    if (!draftShots || busy || !dirty) return false;
    setOverflowMenuOpen(false);
    setSavingDraft(true);
    try {
      const shots = draftShots.map(({ imageDataUrl: _preview, ...shot }) => shot);
      const updated = await updateWalkthrough(openDetail.id, draftWriteup === undefined
        ? { shots, trailingNarration: draftTail, expectedSpoken: spokenSnapshot(openDetail) }
        : { activeWriteupVersion: activeVersionNum, writeupMarkdown: draftWriteup.markdown, expectedMarkdown: currentVersion.markdown });
      if (!updated) throw new Error("Walkthrough not found.");
      setOpenDetail(updated);
      setDraftShots(updated.shots);
      setDraftTail(undefined);
      setDraftWriteup(undefined);
      setDirty(false);
      setLastExport(null);
      onWalkthroughsChanged?.();
      return true;
    } catch (err) {
      onNotify("error", `Could not save storyboard: ${String(err)}`);
      return false;
    } finally {
      setSavingDraft(false);
    }
  };

  const handleSaveChanges = async () => {
    if (await saveChanges()) onNotify("success", "Saved storyboard changes");
  };

  const handleRegenerateWriteup = async (style = writeupStyle, customPrompt?: string) => {
    if (busy || (dirty && !await saveChanges())) return;
    const attempt = crypto.randomUUID();
    setOperation(attempt);
    setOverflowMenuOpen(false);
    try {
      const updated = await generateWalkthroughWriteup(openDetail.id, style, customPrompt, attempt);
      if (!updated) throw new Error("Walkthrough not found.");
      setOpenDetail(updated);
      setDraftShots(updated.shots);
      setReviewMode("writeup");
      setLastExport(null);
      onNotify("success", `Generated AI write-up (${style})`);
      onWalkthroughsChanged?.();
    } catch (err) {
      if (String(err) === "canceled") {
        onNotify("info", dirty ? "Changes saved. Write-up canceled." : "Write-up canceled. Your saved versions are unchanged.");
      } else {
        onNotify("error", `${dirty ? "Changes saved. " : ""}AI write-up failed: ${String(err)}`);
      }
    } finally {
      setOperation(undefined);
    }
  };

  const versions = useMemo(() => {
    if (openDetail.writeupVersions && openDetail.writeupVersions.length > 0) {
      return openDetail.writeupVersions;
    }
    return [
      {
        version: 1,
        style: "As-spoken",
        createdAt: openDetail.createdAt,
        markdown: openDetail.writeupMarkdown,
      },
    ];
  }, [openDetail]);

  const activeVersionNum = openDetail?.activeWriteupVersion ?? versions.length;
  const activeVersionIdx = Math.max(
    0,
    Math.min(
      versions.length - 1,
      versions.findIndex((v) => v.version === activeVersionNum)
    )
  );
  const currentVersion = versions[activeVersionIdx] ?? versions[0];

  const handleSelectVersion = async (nextIdx: number) => {
    if (nextIdx < 0 || nextIdx >= versions.length) return;
    const picked = versions[nextIdx];
    try {
      const updated = await updateWalkthrough(openDetail.id, {
        activeWriteupVersion: picked.version,
      });
      if (updated) { setOpenDetail(updated); setLastExport(null); }
    } catch (err) {
      onNotify("error", `Could not switch write-up version: ${String(err)}`);
    }
  };

  const selectedVersion = reviewMode === "spoken" ? 1 : activeVersionNum;
  const blocked = dirty || busy;
  const withSave = (action: string) => dirty ? `Save and ${action[0].toLowerCase()}${action.slice(1)}` : action;
  const chooseCopy = async (value: string) => {
    if (!value.startsWith("default:")) return handleCopy(value as WalkthroughCopyFormat);
    const next = value.slice("default:".length) as WalkthroughCopyFormat;
    try {
      await updateSettings({walkthroughDefaultExport: next});
      onNotify("success", "Default copy format changed to " + COPY_LABELS[next] + ".");
    } catch (err) {
      onNotify("error", "Could not save the default copy format. " + String(err));
    }
  };
  const handleCopy = async (format: WalkthroughCopyFormat) => {
    if (busy || (dirty && !await saveChanges())) return;
    setOverflowMenuOpen(false);
    setPublishing(true);
    try {
      await copyWalkthrough(openDetail.id, format, selectedVersion);
      onNotify("success", copyConfirmation(format));
    } catch (err) {
      onNotify("warning", `${dirty ? "Changes saved. " : ""}Copy failed. ${String(err)}`);
    } finally { setPublishing(false); }
  };

  const handleSend = async (destination: WalkthroughDestination, name: string) => {
    setOverflowMenuOpen(false);
    if (busy || (dirty && !await saveChanges())) return;
    setPublishing(true);
    onNotify("info", "Sending to " + name + "\u2026");
    try {
      const message = await sendSelectedWalkthrough(openDetail.id, selectedVersion, destination);
      onNotify("success", message);
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setPublishing(false);
    }
  };

  const sendProps = {
    disabled: busy, onChoose: handleSend, onOpenChange: setChoosingAgent,
    onError: (message: string) => onNotify("error", message),
  };

  const handleOpenDocument = async (action: WalkthroughDocumentAction) => {
    if (busy) return;
    setOverflowMenuOpen(false);
    setPublishing(true);
    try {
      await openWalkthroughDocument(openDetail.id, selectedVersion, action);
    } catch (err) {
      onNotify("error", String(err));
    } finally { setPublishing(false); }
  };

  const handleExport = async (fmt: WalkthroughExportFormat) => {
    if (blocked) return;
    setOverflowMenuOpen(false);
    setPublishing(true);
    try {
      const res = await exportWalkthrough(openDetail.id, fmt, undefined, selectedVersion);
      setLastExport(res);
      if (res.format === "md" && res.content && !isTauriRuntime()) {
        const blob = new Blob([res.content], { type: "text/markdown;charset=utf-8" });
        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = res.fileName;
        a.click();
        URL.revokeObjectURL(url);
      }
      onNotify(
        "success",
        `Exported ${res.format.toUpperCase()} (${formatBytes(res.bytesWritten)}) to ${res.outputPath}`
      );
    } catch (err) {
      onNotify("error", `Walkthrough export failed: ${String(err)}`);
    } finally { setPublishing(false); }
  };

  const handleDeleteWalkthrough = async (id: string) => {
    try {
      const ok = await deleteWalkthrough(id);
      setDeleteConfirmId(null);
      setOverflowMenuOpen(false);
      if (ok) {
        if (openDetail?.id === id) {
          setOpenDetail(null);
          setDraftShots(null);
          setDirty(false);
        }
        onNotify("success", "Walkthrough deleted");
        onWalkthroughsChanged?.();
      }
    } catch (err) {
      onNotify("error", `Could not delete walkthrough: ${String(err)}`);
    }
  };

  return <>
    <div className="ow-wt-review" ref={board} data-editing={dirty}
      onKeyDown={(event) => {
        if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "s" && !event.shiftKey && !event.altKey) {
          event.preventDefault();
          if (!modal && !event.repeat) void handleSaveChanges();
        }
      }}>
      <div className="ow-wt-review-header">
        <div className="ow-wt-review-top">
          <div style={{ minWidth: 0 }}>
            <h2 className="ow-wt-review-title">{openDetail.title}</h2>
            <div className="ow-wt-review-meta">
              <span>
                {activeShots.filter((s) => s.included !== false).length} screenshot
                {activeShots.filter((s) => s.included !== false).length === 1 ? "" : "s"}
              </span>
              <span>·</span>
              <span>{formatDurationSec(openDetail.durationSec)}</span>
              <span className="ow-pill ow-pill--neutral">
                {reviewMode === "writeup" ? "AI write-up" : "As spoken"}
              </span>
            </div>
          </div>

          <div className="ow-row" style={{ gap: "8px", flexWrap: "wrap" }}>
            {versions.length > 1 && <SegmentedControl<"writeup" | "spoken">
              compact
              ariaLabel="Walkthrough review mode"
              value={reviewMode}
              onChange={(value) => { if (!blocked) { setReviewMode(value); setDraftWriteup(undefined); setLastExport(null); } }}
              options={[
                { value: "writeup", label: "AI write-up" },
                { value: "spoken", label: "As spoken" },
              ]}
            />}
            <WalkthroughSend {...sendProps} />
            {onOpenLibrary && <button
              type="button"
              disabled={busy}
              className="ow-btn ow-btn--ghost ow-btn--icon"
              aria-label="Close walkthrough storyboard"
              title="Close storyboard"
              onClick={async () => {
                if (dirty && !await ask({ title: "Discard unsaved changes?",
                  message: "Closing this walkthrough loses the changes you haven’t saved.",
                  action: "Discard changes", danger: true })) return;
                if (onCloseStoryboard) onCloseStoryboard();
                else setOpenDetail(null);
                setDraftShots(null);
                setDraftTail(undefined);
                setDirty(false);
              }}
            >
              <X size={16} />
            </button>}
          </div>
        </div>

        {/* Primary action pill bar matching walkthrough_tab/storyboard PNG */}
        <div className="ow-wt-review-actions">
          <button type="button" className="ow-wt-action-pill ow-wt-action-pill--primary" disabled={busy}
            onClick={() => void handleCopy(exportFormat)}>
            <Copy size={13} />
            {withSave(exportFormat === "agent_task" ? "Copy for agent" : "Copy " + COPY_LABELS[exportFormat])}
          </button>
          <select aria-label={withSave("Copy another format")} value="" disabled={busy} className="ow-wt-action-pill ow-wt-copy-picker"
            onChange={(e) => void chooseCopy(e.target.value)}>
            <option disabled value="">{withSave("Copy as...")}</option>
            <optgroup label={withSave("Copy once")}>
              {Object.entries(COPY_LABELS).filter(([fmt]) => fmt !== exportFormat).map(([fmt, label]) =>
                <option key={fmt} value={fmt}>{label}</option>)}
            </optgroup>
            <optgroup label="Set default format">
              {Object.entries(COPY_LABELS).map(([fmt, label]) =>
                <option key={fmt} value={"default:" + fmt} disabled={fmt === exportFormat}>
                  {fmt === exportFormat ? "✓ " : ""}{label}
                </option>)}
            </optgroup>
          </select>
          <button type="button" className="ow-wt-action-pill ow-wt-open-pdf" disabled={busy}
            title={dirty ? "Open the last saved PDF" : "Open PDF"} aria-label="Open PDF"
            onClick={() => void handleOpenDocument("open_pdf")}>
            <ExternalLink size={13} />
            <span>Open PDF</span>
          </button>
          <select aria-label="Export walkthrough" value="" disabled={blocked} className="ow-wt-action-pill"
            onChange={(e) => void handleExport(e.target.value as WalkthroughExportFormat)}>
            <option disabled value="">Export...</option>
            <option value="pdf">PDF</option><option value="docx">Word</option><option value="markdown">Markdown</option>
          </select>
          <div className="ow-mtg-popover-menu ow-wt-review-tools">
            {onOpenLibrary && <button
              type="button"
              className="ow-wt-action-pill"
              disabled={blocked}
              onClick={() => onOpenLibrary(openDetail.id)}
            >
              <FolderOpen size={13} />
              Open library
            </button>}
            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--icon"
              aria-label="More walkthrough actions"
              disabled={busy}
              onClick={() => setOverflowMenuOpen((v) => !v)}
            >
              <MoreHorizontal size={16} />
            </button>

            {overflowMenuOpen && (
              <div className="ow-dropdown-panel">
                <WalkthroughSend {...sendProps} inMenu onDismiss={() => setOverflowMenuOpen(false)} />
                <button
                  type="button"
                  className="ow-dropdown-item"
                  disabled={busy}
                  onClick={() => void handleRegenerateWriteup()}
                >
                  <span>{withSave(versions.length > 1 ? "Redo AI write-up" : "Generate AI write-up")}</span>
                  <Sparkles size={13} />
                </button>
                <select aria-label={withSave("Write up as")} className="ow-dropdown-item" disabled={busy} value=""
                  onChange={(event) => {
                    const style = styles.find((s) => s.id === event.target.value);
                    if (style) void handleRegenerateWriteup(style.name, style.instructions);
                  }}>
                  <option value="" disabled>{withSave(versions.length > 1 ? "Redo as..." : "Write up as...")}</option>
                  {styles.map((style) => <option key={style.id} value={style.id} title={style.instructions}>{style.name}</option>)}
                </select>
                <button
                  type="button"
                  className="ow-dropdown-item"
                  onClick={() => {
                    setOverflowMenuOpen(false);
                    setRedo(true);
                  }}
                >
                  <span>{withSave(versions.length > 1 ? "Redo with a new prompt…" : "Write up with a new prompt…")}</span>
                </button>
                <button
                  type="button"
                  className="ow-dropdown-item"
                  disabled={busy}
                  title={dirty ? "Open the last saved Word document" : undefined}
                  onClick={() => void handleOpenDocument("open_word")}
                >
                  <span>Open Word document</span>
                  <ExternalLink size={13} />
                </button>
                <button
                  type="button"
                  className="ow-dropdown-item"
                  disabled={busy}
                  onClick={() => void handleOpenDocument("reveal")}
                >
                  <span>Show in folder</span>
                  <FolderOpen size={13} />
                </button>
                <button
                  type="button"
                  className="ow-dropdown-item ow-dropdown-item--danger"
                  disabled={blocked}
                  onClick={() => {
                    setOverflowMenuOpen(false);
                    setDeleteConfirmId(openDetail.id);
                  }}
                >
                  <span>Delete walkthrough…</span>
                  <Trash2 size={13} />
                </button>
              </div>
            )}
          </div>
        </div>

        {writingHere && <WalkthroughWritingStatus writing={writing} />}
        {lastExport && (
          <div
            className="ow-row ow-row--between ow-row--wrap"
            style={{
              padding: "8px 12px",
              borderRadius: "10px",
              background: "rgba(var(--ow-success-rgb), 0.12)",
              border: "1px solid rgba(var(--ow-success-rgb), 0.3)",
              fontSize: "0.82rem",
            }}
          >
            <span>
              Saved <strong>{lastExport.fileName}</strong> ({formatBytes(lastExport.bytesWritten)})
              to <span className="ow-mono">{lastExport.outputPath}</span>
            </span>
            <button
              type="button"
              className="ow-studio-link"
              onClick={async () => {
                try {
                  await navigator.clipboard.writeText(lastExport.outputPath);
                  onNotify("success", "Export path copied");
                } catch {
                  onNotify("warning", "Clipboard unavailable");
                }
              }}
            >
              Copy path
            </button>
          </div>
        )}

        <div className="ow-muted" style={{ fontSize: "0.82rem" }}>
          {reviewMode === "writeup"
            ? raw ? "Edit this version in Markdown." : "Edit the words or drag a section to move it with its screenshot. Alt+Up and Alt+Down also move sections."
            : "Fix any words, reorder a row to move a screenshot and its words, or switch a screenshot off to leave it out. Original screenshots are kept."}
        </div>
      </div>

      {reviewMode === "spoken" ? (
        <div className="ow-wt-board" inert={busy}>
          {activeShots.map((shot, idx) => {
            const imageUrl = shot.imageDataUrl ?? previews[shot.id];
            const included = shot.included !== false;
            return (
              <div
                key={shot.id}
                onDragOver={(event) => { if (dragged.current !== null) event.preventDefault(); }}
                onDrop={(event) => {
                  const start = dragged.current;
                  if (start === null) return;
                  event.preventDefault();
                  dragged.current = null;
                  if (start !== idx) handleMoveShot(start, idx - start);
                }}
                className={`ow-wt-shot-row ${!included ? "ow-wt-shot-row--excluded" : ""}`}
              >
                <div className="ow-wt-grip">
                  <button
                    type="button"
                    className="ow-wt-grip-btn"
                    disabled={idx === 0}
                    title="Move step up"
                    aria-label="Move step up"
                    onClick={() => handleMoveShot(idx, -1)}
                  >
                    <ArrowUp size={12} />
                  </button>
                  <span draggable={!busy} className="ow-wt-drag" title="Drag to reorder"
                    onDragStart={(event) => {
                      dragged.current = idx;
                      event.dataTransfer.effectAllowed = "move";
                      event.dataTransfer.setData("application/x-openwhisper-shot", shot.id);
                    }}
                    onDragEnd={() => { dragged.current = null; }}>
                    <GripVertical size={14}/>
                  </span>
                  <button
                    type="button"
                    className="ow-wt-grip-btn"
                    disabled={idx === activeShots.length - 1}
                    title="Move step down"
                    aria-label="Move step down"
                    onClick={() => handleMoveShot(idx, 1)}
                  >
                    <ArrowDown size={12} />
                  </button>
                </div>

                <div
                  className={`ow-wt-preview ${
                    !imageUrl && !shot.aspectColor ? "ow-wt-preview--empty" : ""
                  }`}
                  style={
                    imageUrl
                      ? {
                          background: `url(${imageUrl}) center/cover no-repeat`,
                        }
                      : shot.aspectColor
                        ? { background: shot.aspectColor }
                        : undefined
                  }
                >
                  <button type="button" className="ow-wt-preview-zoom"
                    title="View full-size screenshot"
                    aria-label={`View screenshot for step ${shot.stepNumber}`}
                    onClick={() => setZoom({id: shot.id, name: shot.title || "Screenshot", background: shot.aspectColor})}/>
                  <button
                    type="button"
                    className="ow-wt-preview-markup ow-wt-preview-corner"
                    title="Annotate with Snap markup"
                    disabled={busy || (!sampleBackdrop && !imageUrl)}
                    aria-label={`Annotate screenshot for step ${shot.stepNumber}`}
                    onClick={() => setAnnotatingShotId(shot.id)}
                  >
                    <PenTool size={13} />
                  </button>
                  <ScreenshotCopy id={openDetail.id} version={1} shotId={shot.id} disabled={busy} onNotify={onNotify} />
                  <span
                    style={{
                      fontSize: "0.75rem",
                      fontWeight: 600,
                      color: "#ffffff",
                      background: "rgba(0,0,0,0.48)",
                      padding: "2px 7px",
                      borderRadius: "6px",
                      alignSelf: "flex-start",
                      marginTop: "auto",
                    }}
                  >
                    {shot.windowTitle || "Desktop screenshot"}
                  </span>
                </div>

                <div className="ow-wt-shot-right">
                  <div className="ow-wt-shot-head">
                    <div className="ow-row" style={{ gap: "8px" }}>
                      <span className="ow-wt-step-badge">
                        {included ? shot.stepNumber : "–"}
                      </span>
                      <span className="ow-muted" style={{ fontSize: "0.84rem" }}>
                        Screenshot at {formatDurationSec(shot.timestampSec)}
                      </span>
                    </div>

                    <div className="ow-row" style={{ gap: "8px" }}>
                      <span className="ow-muted" style={{ fontSize: "0.82rem" }}>
                        Include screenshot
                      </span>
                      <Switch
                        checked={included}
                        onChange={(val) => handleToggleInclude(shot.id, val)}
                        label={`Include screenshot for step ${shot.stepNumber}`}
                      />
                    </div>
                  </div>

                  <AgentNotes notes={shot.agentNotes}/>
                  <textarea
                    className="ow-wt-shot-editor"
                    value={shot.narration}
                    placeholder="Add spoken narration or caption for this step…"
                    onChange={(e) => handleEditNarration(shot.id, e.target.value)}
                    onKeyDown={(e) => {
                      if (e.altKey && e.key === "ArrowUp") {
                        e.preventDefault();
                        handleMoveShot(idx, -1);
                      } else if (e.altKey && e.key === "ArrowDown") {
                        e.preventDefault();
                        handleMoveShot(idx, 1);
                      }
                    }}
                  />

                  <div className="ow-row ow-row--between" style={{ fontSize: "0.78rem" }}>
                    <span className="ow-muted">{shot.annotationSummary}</span>
                    <button
                      type="button"
                      className="ow-studio-link"
                      disabled={busy || (!sampleBackdrop && !imageUrl)}
                      onClick={() => setAnnotatingShotId(shot.id)}
                    >
                      <PenTool size={11} />
                      Markup
                    </button>
                  </div>
                </div>
              </div>
            );
          })}
          <AgentNotes notes={openDetail.trailingAgentNotes}/>
          <label className="ow-wt-tail">
            <span className="ow-muted">{activeShots.length ? "After the last screenshot" : "Narration"}</span>
            <textarea className="ow-wt-shot-editor"
              value={draftTail ?? openDetail.trailingNarration ?? ""}
              placeholder="Add narration..."
              onChange={(e) => { setDraftTail(e.target.value); setDirty(true); }} />
          </label>
        </div>
      ) : (
        /* AI WRITE-UP VIEW WITH VERSION SWITCHER */
        <div className="ow-writeup">
          <div
            className="ow-row ow-row--between ow-row--wrap"
            style={{
              background: "var(--ow-surface)",
              border: "1px solid var(--ow-border)",
              borderRadius: "12px",
              padding: "10px 14px",
            }}
          >
            <div className="ow-row" style={{ gap: "6px" }}>
              <button
                type="button"
                className="ow-btn ow-btn--ghost ow-btn--icon"
                disabled={blocked || activeVersionIdx <= 1}
                aria-label="Previous write-up version"
                onClick={() => void handleSelectVersion(activeVersionIdx - 1)}
              >
                <ChevronLeft size={14} />
              </button>
              <span style={{ fontWeight: 700, fontSize: "0.88rem" }}>
                Version {Math.max(1, activeVersionIdx)} of {versions.length - 1}
              </span>
              <span className="ow-pill ow-pill--accent">
                {currentVersion?.style ?? writeupStyle}
              </span>
              <button
                type="button"
                className="ow-btn ow-btn--ghost ow-btn--icon"
                disabled={blocked || activeVersionIdx >= versions.length - 1}
                aria-label="Next write-up version"
                onClick={() => void handleSelectVersion(activeVersionIdx + 1)}
              >
                <ChevronRight size={14} />
              </button>
            </div>

            <div className="ow-row ow-row--wrap" style={{ gap: "8px" }}>
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={busy} onClick={() => setRaw(!raw)}>
                {raw ? "Show storyboard" : "Edit Markdown"}
              </button>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={busy}
                onClick={() => void handleRegenerateWriteup()}
              >
                <RefreshCw size={13} />
                {generatingWriteup ? "Generating…" : withSave("Regenerate")}
              </button>
              <button
                type="button"
                className="ow-btn ow-btn--primary ow-btn--sm"
                disabled={busy} onClick={() => void handleCopy("markdown")}
              >
                <Copy size={13} />
                {withSave("Copy Markdown")}
              </button>
            </div>
          </div>

          {raw ? <textarea aria-label="Write-up Markdown" className="ow-writeup-raw ow-selectable"
            disabled={busy} value={draftWriteup?.markdown ?? currentVersion.markdown}
            onChange={event => {
              const markdown = event.target.value;
              const changed = markdown !== currentVersion.markdown;
              setDraftWriteup(changed ? { markdown } : undefined);
              setDirty(changed);
            }}
          /> : <WriteupStoryboard key={activeVersionNum} detail={openDetail} version={activeVersionNum}
            markdown={currentVersion.markdown} draft={draftWriteup} previews={previews} disabled={busy}
            onEdit={draft => { setDraftWriteup(draft); setDirty(!!draft); }}
            onZoom={setZoom} onNotify={onNotify} />}
        </div>
      )}

      {/* Floating dirty save bar */}
      {dirty && (
        <div className="ow-wt-save-bar" aria-label="Unsaved changes">
          <span style={{ fontSize: "0.86rem", fontWeight: 600 }}>
            Unsaved changes
          </span>
          <div className="ow-row" style={{ gap: "8px" }}>
            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--sm"
              disabled={savingDraft}
              onClick={handleDiscardEdits}
            >
              Discard
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              disabled={savingDraft}
              onClick={() => void handleSaveChanges()}
            >
              Save changes
            </button>
            {reviewMode === "spoken" && (aiWriteupOn || versions.length > 1) && <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              disabled={savingDraft}
              onClick={() => void handleRegenerateWriteup()}
            >
              Save and redo write-up
            </button>}
          </div>
        </div>
      )}
    </div>
      {zoom && <ScreenshotViewer guide={openDetail.id} version={selectedVersion} shot={zoom}
        onClose={() => setZoom(undefined)} />}
      {/* Inline SnapCanvas Markup Modal */}
      <Modal
        open={Boolean(annotatingShot)}
        wide
        title={annotatingShot ? `Annotate Step ${annotatingShot.stepNumber}` : "Annotate screenshot"}
        subtitle={annotatingShot?.windowTitle}
        onClose={() => setAnnotatingShotId(null)}
      >
        {annotatingShot && openDetail && (sampleBackdrop || annotatingShot.imageDataUrl || previews[annotatingShot.id]) && (
          <SnapCanvas
            title={annotatingShot.title}
            initialImageUrl={annotatingShot.imageDataUrl ?? previews[annotatingShot.id]}
            onNotify={(msg) => onNotify("info", msg)}
            onSave={async ({ dataUrl, summary }) => {
              try {
                const updated = await saveWalkthroughShotMarkup(
                  openDetail.id,
                  annotatingShot.id,
                  dataUrl,
                  summary
                );
                previewCache.current.set(annotatingShot.id, dataUrl);
                setPreviews((prev) => ({ ...prev, [annotatingShot.id]: dataUrl }));
                setOpenDetail(updated);
                setDraftShots((prev) => dirty && prev ? prev.map((shot) =>
                  shot.id === annotatingShot.id ? { ...shot, imageDataUrl: dataUrl, annotationSummary: summary } : shot
                ) : updated.shots);
                setAnnotatingShotId(null);
                onNotify("success", "Saved screenshot markup");
                onWalkthroughsChanged?.();
              } catch (err) {
                onNotify("error", `Could not save markup: ${String(err)}`);
              }
            }}
          />
        )}
      </Modal>

      {/* Delete Confirmation Modal */}
      <Modal
        open={Boolean(deleteConfirmId)}
        title="Delete walkthrough?"
        onClose={() => setDeleteConfirmId(null)}
        footer={
          <div className="ow-row" style={{ gap: "8px" }}>
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              onClick={() => setDeleteConfirmId(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--danger"
              onClick={() => deleteConfirmId && void handleDeleteWalkthrough(deleteConfirmId)}
            >
              Delete
            </button>
          </div>
        }
      >
        <p>This permanently deletes the walkthrough and its screenshots from this computer.</p>
      </Modal>
      {confirmation}
      {redo && <WalkthroughPrompt mode="redo" styles={styles} instructions={instructions}
        onClose={() => setRedo(false)} onSaved={onSaved}
        onRun={(style, prompt) => void handleRegenerateWriteup(style, prompt)}/>}
  </>;
}
