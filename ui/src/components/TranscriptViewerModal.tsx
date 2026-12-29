import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  ChevronDown,
  ChevronUp,
  Copy,
  Download,
  ExternalLink,
  FolderOpen,
  Maximize2,
  Minimize2,
  RefreshCw,
  Search,
  X,
} from "lucide-react";

import {
  interceptReaderClose, isTauriRuntime, openMeetingDashboard, openMeetingFolder, openReaderWindow,
  saveReaderDocument, type MeetingDetail, type ReaderFormat,
} from "../lib/ipc";
import { openMeeting, recordKey } from "../lib/pairedRecords";
import { PairedCheckout } from "./PairedCheckout";
import { activeReaderPage, findOtherPage, readerSearchText } from "../lib/readerCommands";
import { MeetingReaderEditor } from "./MeetingReaderEditor";
import { AgentNotesDialog } from "./AgentNotesDialog";
import { findText, meetingMetadata, meetingPages, printReader, readerHtml, readerLines, readerPlain, type ReaderLine, type ReaderPage } from "../lib/meetingReader";
import { MeetingScreenshots } from "./MeetingScreenshots";
import "./reader.css";

export type TranscriptViewerPage = ReaderPage;
const zoomSteps = [85, 100, 115, 130, 150, 175];

export interface TranscriptViewerModalProps {
  open: boolean;
  standalone?: boolean;
  initialPageId?: string;
  initialRaw?: boolean;
  title: string;
  refCode?: string;
  text: string;
  rawText?: string | null;
  pages?: TranscriptViewerPage[];
  meeting?: MeetingDetail;
  transcriptionId?: string;
  onMeetingUpdated?: (previous: MeetingDetail, updated: MeetingDetail) => void;
  onReviewMeeting?: (meeting: MeetingDetail) => void;
  onClose: () => void;
  onNotify?: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

export function TranscriptViewerModal({
  open,
  standalone,
  initialPageId,
  initialRaw,
  title,
  refCode: ref,
  text,
  rawText,
  pages: suppliedPages,
  meeting,
  transcriptionId,
  onMeetingUpdated,
  onReviewMeeting,
  onClose,
  onNotify,
}: TranscriptViewerModalProps) {
  const pages = useMemo(() => meeting ? meetingPages(meeting) : suppliedPages, [meeting, suppliedPages]);
  const refCode = meeting?.ref ?? ref;
  const local = meeting && !meeting.storedOn && !meeting.originDeviceId && !meeting.originDeviceName;
  const full = pages?.find(p => p.id === "full");
  const [activePageId, setActivePageId] = useState(initialPageId ?? pages?.[0]?.id);
  const [detaching, setDetaching] = useState(false);
  const page = activeReaderPage(pages, activePageId);
  const [editor, setEditor] = useState<"agent" | "edit" | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [galleryRevision, setGalleryRevision] = useState(0);
  const [version, setVersion] = useState<"fixed" | "raw">(initialRaw ? "raw" : "fixed");
  const [zoom, setZoom] = useState(1);
  const zoomPct = zoomSteps[zoom];
  const zoomPosition = useRef<number | undefined>(undefined);
  function changeZoom(delta: number) {
    const body = bodyRef.current;
    if (body) zoomPosition.current = body.scrollTop / Math.max(1, body.scrollHeight - body.clientHeight);
    setZoom(i => delta === 0 ? 1 : Math.max(0, Math.min(zoomSteps.length - 1, i + delta)));
  }
  const zoomIn = () => changeZoom(1);
  const zoomOut = () => changeZoom(-1);
  const [wideMeasure, setWideMeasure] = useState(false);
  const [findOpen, setFindOpen] = useState(!!meeting);
  const [findQuery, setFindQuery] = useState("");
  const [matchIndex, setMatchIndex] = useState(0);
  const [saveMenuOpen, setSaveMenuOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [exactCase, setExactCase] = useState(false);
  const [words, setWords] = useState(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const findInputRef = useRef<HTMLInputElement | null>(null);
  const meetingKey = meeting && recordKey(meeting);

  useLayoutEffect(() => {
    const body = bodyRef.current;
    if (body && zoomPosition.current !== undefined) {
      body.scrollTop = zoomPosition.current * (body.scrollHeight - body.clientHeight);
    }
    zoomPosition.current = undefined;
  }, [zoom]);

  useEffect(() => {
    if (!standalone || !editor) return;
    const handler = interceptReaderClose(() => {
      dialogRef.current?.querySelector("dialog.ow-reader-editor[open]")?.dispatchEvent(
        new Event("cancel", { cancelable: true }));
    }).catch(err => {
      onNotify?.("warning", "Use Cancel before closing this window. " + String(err));
      return () => {};
    });
    return () => { void handler.then(unlisten => unlisten()); };
  }, [standalone, editor]);

  async function detach() {
    if (detaching || editor || (meeting && !local)) return;
    setDetaching(true);
    try {
      await openReaderWindow({
        title, pageId: page?.id, raw: version === "raw",
        ...(meeting ? { text: "", meetingId: meeting.id } : { text, rawText, pages, refCode, transcriptionId }),
      });
      onClose();
    } catch (error) {
      onNotify?.("error", "Could not open a separate window. " + String(error));
    } finally {
      setDetaching(false);
    }
  }

  useEffect(() => {
    const body = bodyRef.current;
    if (!open || !body) return;
    const wheel = (e: WheelEvent) => {
      if (!(e.ctrlKey || e.metaKey) || !e.deltaY) return;
      e.preventDefault();
      if (e.deltaY < 0) zoomIn();
      else zoomOut();
    };
    body.addEventListener("wheel", wheel, { passive: false });
    return () => body.removeEventListener("wheel", wheel);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    setActivePageId(initialPageId ?? pages?.[0]?.id);
    setEditor(null);
    setRefreshing(false);
    setVersion(initialRaw ? "raw" : "fixed");
    setFindOpen(!!meeting);
    setFindQuery("");
    setMatchIndex(0);
    setSaveMenuOpen(false);
    const previous = document.activeElement;
    dialogRef.current?.focus();
    return () => { if (previous instanceof HTMLElement) previous.focus(); };
  }, [open, meetingKey, meeting ? null : title, meeting ? null : text]);

  const fixed = page?.text ?? text;
  const raw = page ? page.rawText : rawText;
  const hasRawVariant = Boolean(raw && raw !== fixed);
  const activeText = version === "raw" && raw ? raw : fixed;

  const lines = useMemo(() => readerLines(activeText), [activeText]);
  const plain = useMemo(() => readerPlain(lines), [lines]);
  const searchable = useMemo(() => readerSearchText(lines), [lines]);
  const headings = useMemo(() => lines.flatMap((line, i) => line.kind.startsWith("h") ? [{ ...line, i }] : []), [lines]);
  const matches = useMemo(() => findText(searchable, findOpen ? findQuery : "", exactCase, words),
    [searchable, findOpen, findQuery, exactCase, words]);
  const wordCount = useMemo(() => plain.trim() ? plain.trim().split(/\s+/).length : 0, [plain]);
  const elsewhere = useMemo(() => !findOpen || matches.length ? undefined :
    findOtherPage(pages, page, findQuery, exactCase, words, true),
    [findOpen, matches.length, pages, page, findQuery, exactCase, words]);

  const selectPage = (id: string) => {
    setVersion("fixed");
    setActivePageId(id);
  };

  const closeFind = () => {
    setFindOpen(false);
    setFindQuery("");
    bodyRef.current?.focus();
  };

  const changeMatch = (delta: number) => {
    if (matches.length) setMatchIndex(i => (i + delta + matches.length) % matches.length);
    else if (delta > 0 && elsewhere) selectPage(elsewhere.page.id);
  };

  const applyUpdate = (updated: MeetingDetail) => {
    if (!meeting) return;
    onMeetingUpdated?.(meeting, { ...updated, alsoOn: meeting.alsoOn });
    setGalleryRevision(i => i + 1);
    setEditor(null);
  };

  const refresh = async () => {
    if (!meeting || refreshing || editor) return;
    setSaveMenuOpen(false);
    setRefreshing(true);
    try {
      const updated = await openMeeting(meeting);
      if (!updated) throw new Error("Meeting no longer available.");
      applyUpdate(updated);
    } catch (err) {
      onNotify?.("error", "Could not refresh meeting. " + String(err));
    } finally {
      setRefreshing(false);
    }
  };

  useLayoutEffect(() => {
    setMatchIndex(0);
    if (bodyRef.current) bodyRef.current.scrollTop = 0;
  }, [meetingKey, page?.id, version, exactCase, words]);
  useEffect(() => {
    if (page?.id !== activePageId) setActivePageId(page?.id);
    if (!hasRawVariant) setVersion("fixed");
    if (matchIndex >= matches.length) setMatchIndex(0);
  }, [page?.id, activePageId, hasRawVariant, matchIndex, matches.length]);
  // A single match can cross inline formatting. Update its fragments
  // together without rebuilding thousands of speaker turns on every F3.
  useLayoutEffect(() => {
    if (!open || !matches.length) return;
    const nodes = bodyRef.current?.querySelectorAll('[data-reader-match="' + matchIndex + '"]');
    nodes?.forEach(mark => mark.classList.add("ow-viewer-mark--current"));
    nodes?.[0]?.scrollIntoView({ block: "center" });
    return () => nodes?.forEach(mark => mark.classList.remove("ow-viewer-mark--current"));
  }, [open, matchIndex, matches, lines]);

  const handleCopy = async (value = activeText, label = meeting ? "Meeting" : "Transcript") => {
    setSaveMenuOpen(false);
    if (!value.trim()) return;
    try {
      await navigator.clipboard.writeText(value.trim());
      onNotify?.("success", label + " copied to clipboard");
    } catch {
      onNotify?.("error", "Clipboard unavailable");
    }
  };

  const handleSave = async (format: ReaderFormat | "print", whole = false) => {
    if (saving) return;
    setSaveMenuOpen(false);
    setSaving(true);
    try {
      const source = whole && full ? full.text : activeText;
      const selected = whole && full ? readerLines(source) : lines;
      const name = title + (page && pages && pages.length > 1 ? " - " + (whole && full ? full.label : page.label) : "");
      if (format === "print") {
        printReader(title, selected);
        return;
      }
      const content = format === "pdf" ? await (await import("../lib/readerPdf")).readerPdf(selected)
        : format === "html" ? readerHtml(title, selected)
        : format === "txt" ? readerPlain(selected) + "\n"
        : source.trim() + "\n";
      const saved = await saveReaderDocument(name, format, content);
      if (saved) onNotify?.("success", "Saved " + saved);
    } catch (err) {
      onNotify?.("error", "Could not export document. " + String(err));
    } finally {
      setSaving(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (!dialogRef.current?.contains(e.target as Node) && e.target !== document.body) return;
      const key = e.key.toLowerCase();
      const mod = e.ctrlKey || e.metaKey;
      if (key === "f5" && meeting) {
        if (!e.repeat) void refresh();
      } else if (editor) return;
      else if (key === "tab") {
        const controls = dialogRef.current?.querySelectorAll<HTMLElement>("button:not(:disabled),input,select");
        if (!controls?.length) return;
        const first = controls[0], last = controls[controls.length - 1];
        if (e.shiftKey && (e.target === first || e.target === dialogRef.current)) last.focus();
        else if (!e.shiftKey && e.target === last) first.focus();
        else return;
      } else if (key === "escape") {
        if (saveMenuOpen) setSaveMenuOpen(false);
        else if (findOpen && (findQuery || e.target === findInputRef.current)) closeFind();
        else onClose();
      } else if (mod && key === "f") {
        setFindOpen(true);
        const selection = window.getSelection();
        const selected = selection?.toString().trim();
        if (selection && selected && selected.length <= 120 && !selected.includes("\n") &&
            bodyRef.current?.contains(selection.anchorNode)) {
          setFindQuery(selected);
          setMatchIndex(0);
        }
        window.requestAnimationFrame(() => {
          findInputRef.current?.focus();
          findInputRef.current?.select();
        });
      } else if ((mod && key === "g") || key === "f3") {
        if (!findOpen) {
          setFindOpen(true);
          window.requestAnimationFrame(() => findInputRef.current?.focus());
        } else changeMatch(e.shiftKey ? -1 : 1);
      } else if (mod && key === "s") void handleSave("md");
      else if (mod && key === "p") void handleSave("print");
      else if (mod && key === "0") changeZoom(0);
      else if (mod && (key === "+" || key === "=")) zoomIn();
      else if (mod && key === "-") zoomOut();
      else if (mod && key === "c" && e.shiftKey) void handleCopy(plain, "Plain text");
      else if (mod && key === "c" && !e.shiftKey) {
        if (e.target instanceof HTMLInputElement && e.target.selectionStart !== e.target.selectionEnd) return;
        const selection = window.getSelection();
        if (selection && !selection.isCollapsed && bodyRef.current?.contains(selection.anchorNode)) return;
        void handleCopy();
      }
      else return;
      e.preventDefault();
      e.stopImmediatePropagation();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  });

  if (!open) return null;
  return (
    <div className="ow-modal-backdrop" role="dialog" aria-modal="true" aria-label={title} onClick={onClose}>
      <div ref={dialogRef} tabIndex={-1} className="ow-viewer-dialog" onClick={e => {
        e.stopPropagation();
        if (!(e.target as Element).closest(".ow-viewer-save-wrap")) setSaveMenuOpen(false);
      }}>
        {/* Row 1 Header */}
        <div className="ow-viewer-dialog__header">
          <div className="ow-viewer-dialog__title-group">
            {refCode && <button type="button" className="ow-hist-card__ref" title="Copy reference" onClick={() => void handleCopy(refCode, "Reference")}>{refCode}</button>}
            <h2 className="ow-viewer-dialog__title" title={title}>
              {title}
            </h2>
          </div>

          <div className="ow-viewer-dialog__tools">
            <button
              type="button"
              className={`ow-viewer-tool-btn ${findOpen ? "is-active" : ""}`}
              onClick={() => {
                if (findOpen) closeFind();
                else {
                  setFindOpen(true);
                  window.requestAnimationFrame(() => findInputRef.current?.focus());
                }
              }}
              title="Find in transcript (Ctrl+F)"
              aria-label="Find"
            >
              <Search size={13} />
              <span>Find</span>
            </button>

            <div className="ow-viewer-zoom">
              <button
                type="button"
                className="ow-viewer-tool-btn"
                onClick={zoomOut}
                aria-label="Zoom out"
                disabled={zoom === 0}
              >
                &minus;
              </button>
              <button
                type="button"
                className="ow-viewer-zoom__pct"
                disabled={zoom === 1}
                onClick={() => changeZoom(0)}
                title="Reset zoom"
              >
                {zoomPct}%
              </button>
              <button
                type="button"
                className="ow-viewer-tool-btn"
                onClick={zoomIn}
                aria-label="Zoom in"
                disabled={zoom === zoomSteps.length - 1}
              >
                +
              </button>
            </div>

            <div className="ow-viewer-save-wrap">
              <button
                type="button"
                className="ow-viewer-tool-btn"
                disabled={saving || !activeText.trim()}
                aria-expanded={saveMenuOpen}
                onClick={() => setSaveMenuOpen((v) => !v)}
              >
                <Download size={13} />
                <span>{saving ? "Saving…" : "Save ▾"}</span>
              </button>
              {saveMenuOpen && (
                <div className="ow-menu-dropdown ow-viewer-save-menu" role="menu">
                  {(["md", "txt", "html", "pdf", "print"] as const).map((format, i) =>
                    <button key={format} type="button" role="menuitem" className="ow-menu-row" onClick={() => void handleSave(format)}>
                      {["Save as Markdown (.md)", "Save as Plain text (.txt)", "Save as HTML (.html)", "Export as PDF (.pdf)", "Print…"][i]}
                    </button>
                  )}
                  {full && page !== full && <>
                    <hr className="ow-studio-rule" />
                    <button type="button" role="menuitem" className="ow-menu-row" onClick={() => void handleSave("md", true)}>Save Full Meeting (.md)</button>
                    <button type="button" role="menuitem" className="ow-menu-row" onClick={() => void handleSave("pdf", true)}>Export full meeting (.pdf)</button>
                    <button type="button" role="menuitem" className="ow-menu-row" onClick={() => void handleSave("print", true)}>Print full meeting…</button>
                  </>}
                </div>
              )}
            </div>

            <button
              type="button"
              className="ow-viewer-tool-btn ow-viewer-tool-btn--accent"
              disabled={!activeText.trim()}
              aria-label="Copy"
              onClick={() => void handleCopy()}
            >
              <Copy size={13} />
              <span>Copy</span>
            </button>

            <button
              type="button"
              className="ow-viewer-tool-btn"
              onClick={() => setWideMeasure((w) => !w)}
              title={wideMeasure ? "Readable column width" : "Wide column width"}
              aria-label="Toggle reading width"
            >
              {wideMeasure ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
            </button>

            {!standalone && (!meeting || local) && isTauriRuntime() &&
              <button type="button" className="ow-viewer-tool-btn" title="Open in separate window"
                aria-label="Open in separate window" disabled={detaching || refreshing || saving}
                onClick={() => void detach()}><ExternalLink size={14} /></button>}

            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--icon"
              onClick={onClose}
              aria-label="Close viewer"
            >
              <X size={16} />
            </button>
          </div>
        </div>

        {meeting && (
          <div className="ow-viewer-meeting-actions">
            <span className="ow-muted">{meetingMetadata(meeting)}</span>
            {meeting.storedOn && <PairedCheckout compact meeting={meeting}
              disabled={refreshing} onOpen={applyUpdate} />}
            {!meeting.storedOn && <MeetingScreenshots key={galleryRevision} meetingId={meeting.id} />}
            {full && page !== full && <button type="button" className="ow-viewer-tool-btn" onClick={() => void handleCopy(full.text, "Full meeting")}>Copy full meeting</button>}
            {local && meeting.status === "completed" && <button type="button" className="ow-viewer-tool-btn"
              disabled={refreshing} onClick={() => setEditor("edit")}>Edit</button>}
            {local && <button type="button" className="ow-viewer-tool-btn" disabled={refreshing}
              aria-label="Agent Notes" onClick={() => setEditor("agent")}>{meeting.agentAnnotation && "✦ "}Agent Notes</button>}
            {meeting.status === "completed" && onReviewMeeting && (
              <button type="button" className="ow-viewer-tool-btn" onClick={() => onReviewMeeting(meeting)}>Open meeting</button>
            )}
            {local && meeting.status === "completed" && <button type="button" className="ow-viewer-tool-btn"
              onClick={() => void openMeetingDashboard(meeting.id).catch(err => onNotify?.("error", String(err)))}>Open Web</button>}
            {local && <button type="button" className="ow-viewer-tool-btn" aria-label="Show Recording Folder"
              title="Show Recording Folder" disabled={!(meeting.hasRecordingFolder ?? (meeting.hasAudio || meeting.audioPath))}
              onClick={() => void openMeetingFolder(meeting.id).catch(err => onNotify?.("error", String(err)))}>
              <FolderOpen size={14} />
            </button>}
            <button type="button" className="ow-viewer-tool-btn" aria-label="Refresh Meeting" title="Refresh Meeting (F5)"
              disabled={refreshing} onClick={() => void refresh()}><RefreshCw size={14} /></button>
            {local && editor && <MeetingReaderEditor meeting={meeting} mode={editor} onClose={() => setEditor(null)} onSaved={applyUpdate} />}
          </div>
        )}

        {/* Row 2 Nav bar (tabs + Fixed/Raw switch) */}
        {((pages && pages.length > 1) || hasRawVariant || headings.length > 1) && (
          <div className="ow-viewer-dialog__nav">
            <div className="ow-viewer-tabs">
              {pages && pages.length > 1 && (
                <>
                  {pages.map(p => (
                    <button
                      key={p.id}
                      title={p.tooltip}
                      type="button"
                      className={`ow-viewer-tabs__tab ${page === p ? "is-active" : ""}`}
                      aria-pressed={page === p}
                      onClick={() => selectPage(p.id)}
                    >
                      {p.label}
                    </button>
                  ))}
                </>
              )}
            </div>

            {headings.length > 1 && <select className="ow-viewer-tool-btn" aria-label="Sections" value="" onChange={e => {
              bodyRef.current?.querySelector('[data-line="' + e.target.value + '"]')?.scrollIntoView({ block: "start" });
            }}>
              <option value="" disabled>Sections</option>
              {headings.map(h => <option key={h.i} value={h.i}>{h.text.slice(0, 56)}</option>)}
            </select>}
            {hasRawVariant && (
              <div className="ow-mini-switch">
                <button
                  type="button"
                  className={version === "fixed" ? "is-active" : ""}
                  onClick={() => setVersion("fixed")}
                >
                  Fixed
                </button>
                <button
                  type="button"
                  className={version === "raw" ? "is-active" : ""}
                  onClick={() => setVersion("raw")}
                >
                  Raw
                </button>
              </div>
            )}
          </div>
        )}

        {/* Row 3 Collapsible Find bar */}
        {findOpen && (
          <div className="ow-viewer-findbar">
            <Search size={14} className="ow-muted" />
            <input
              ref={findInputRef}
              type="text"
              className="ow-viewer-findbar__input"
              placeholder="Find in document…"
              aria-label="Find in document"
              onKeyDown={e => {
                if (e.key === "Enter") changeMatch(e.shiftKey ? -1 : 1);
              }}
              value={findQuery}
              onChange={(e) => {
                setFindQuery(e.target.value);
                setMatchIndex(0);
              }}
            />
            <button type="button" className="ow-viewer-tool-btn" title="Match case" aria-pressed={exactCase} onClick={() => setExactCase(v => !v)}>Aa</button>
            <button type="button" className="ow-viewer-tool-btn" aria-pressed={words} onClick={() => setWords(v => !v)}>Whole words</button>
            {elsewhere && <button type="button" className="ow-viewer-tool-btn" onClick={() => selectPage(elsewhere.page.id)}>
              {elsewhere.count} in {elsewhere.page.label} →
            </button>}
            <span className="ow-viewer-findbar__count">
              {findQuery
                ? matches.length > 0
                  ? `${matchIndex + 1} / ${matches.length}`
                  : "0 matches"
                : ""}
            </span>
            <button
              type="button"
              className="ow-viewer-tool-btn"
              disabled={matches.length === 0}
              onClick={() =>
                setMatchIndex((i) => (i - 1 + matches.length) % matches.length)
              }
              aria-label="Previous match"
            >
              <ChevronUp size={13} />
            </button>
            <button
              type="button"
              className="ow-viewer-tool-btn"
              disabled={matches.length === 0 && !elsewhere}
              onClick={() => changeMatch(1)}
              aria-label="Next match"
            >
              <ChevronDown size={13} />
            </button>
            <button
              type="button"
              className="ow-viewer-tool-btn"
              onClick={closeFind}
              aria-label="Close find"
            >
              <X size={13} />
            </button>
          </div>
        )}

        {/* Center Reader View */}
        <div className="ow-viewer-dialog__body" ref={bodyRef} tabIndex={0}>
          <div
            className={`ow-viewer-reader ow-selectable ${wideMeasure ? "ow-viewer-reader--wide" : ""}`}
            style={{ fontSize: `${zoomPct}%` }}
          >
            <ReaderContent lines={lines} matches={matches} />
          </div>
        </div>

        {/* Bottom footer */}
        <div className="ow-viewer-dialog__foot">
          <span className="ow-muted" style={{ fontSize: "12px" }}>
            {wordCount ? wordCount.toLocaleString() + (wordCount === 1 ? " word" : " words") + " · ~" + Math.max(1, Math.round(wordCount / 220)) + " min read" : "Empty"}
          </span>
          <button type="button" className="ow-viewer-tool-btn" aria-label="Scroll to Top" title="Scroll to Top"
            onClick={() => bodyRef.current?.scrollTo(0, 0)}><ChevronUp size={14} /></button>
          <button type="button" className="ow-viewer-tool-btn" aria-label="Scroll to Bottom" title="Scroll to Bottom"
            onClick={() => bodyRef.current?.scrollTo(0, bodyRef.current.scrollHeight)}><ChevronDown size={14} /></button>
          {!meeting && transcriptionId && <>
            <button type="button" className="ow-viewer-tool-btn" onClick={() => setEditor("agent")}>Agent Notes</button>
            {editor === "agent" && <AgentNotesDialog kind="transcription" id={transcriptionId}
              title={title} onClose={() => setEditor(null)} />}
          </>}
          <button type="button" className="ow-viewer-tool-btn" style={{marginLeft: "auto", marginRight: 8}}
            disabled={!plain.trim()} title="Copy as Plain Text (Ctrl+Shift+C)"
            onClick={() => void handleCopy(plain, "Plain text")}>Copy plain text</button>
          <button type="button" className="ow-btn ow-btn--neutral" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </div>
  );
}

const ReaderContent = memo(function ReaderContent({ lines, matches }: {
  lines: ReturnType<typeof readerLines>;
  matches: ReturnType<typeof findText>;
}) {
  let offset = 0, match = 0;
  const renderText = (value: string) => {
    const start = offset;
    offset += value.length;
    if (match >= matches.length || matches[match][0] >= offset) return value;
    const result = [];
    let cursor = start;
    while (match < matches.length && matches[match][0] < offset) {
      const [a, b] = matches[match];
      if (a > cursor) result.push(value.slice(cursor - start, a - start));
      result.push(<mark key={match} className="ow-viewer-mark" data-reader-match={match}>
        {value.slice(Math.max(a - start, 0), b - start)}
      </mark>);
      cursor = b;
      if (b > offset) break;
      match++;
    }
    if (cursor < offset) result.push(value.slice(cursor - start));
    return result;
  };

  const renderParts = (parts: ReaderLine["parts"]) => parts.map((p, i) => {
    let content: ReactNode = renderText(p.text);
    if (p.code) content = <code>{content}</code>;
    if (p.emphasis) content = <em>{content}</em>;
    if (p.strike) content = <del>{content}</del>;
    return p.strong ? <strong key={i}>{content}</strong> : <span key={i}>{content}</span>;
  });

  const blocks: ReactNode[] = [];
  let rows: ReactNode[] = [];
  lines.forEach((line, idx) => {
    if (line.cells) {
      const Cell = line.header ? "th" : "td";
      rows.push(<tr key={idx} data-line={idx}>{line.cells.map((parts, col) => {
        if (col) offset++;
        return <Cell key={col} dir="auto">{renderParts(parts)}</Cell>;
      })}</tr>);
      if (!lines[idx + 1]?.cells || lines[idx + 1].header) {
        blocks.push(<table key={idx}><tbody>{rows}</tbody></table>);
        rows = [];
      }
    } else if (line.rule) {
      blocks.push(<hr key={idx} data-line={idx} />);
    } else {
      const Block = line.kind;
      blocks.push(<Block key={idx} dir="auto" data-line={idx}>{line.text ? renderParts(line.parts) : null}</Block>);
    }
    offset++;
  });
  return <>{blocks}</>;
});
