import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Calendar,
  Copy,
  Download,
  Menu,
  Play,
  Redo2,
  RefreshCw,
  Search,
  Sparkles,
  Square,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
import {
  audioPlaybackPlay,
  audioPlaybackStop,
  deleteHistoryEntry,
  deleteMeeting,
  exportHistory,
  playPairedRecord,
  type MeetingDetail,
  getHistoryEntry,
  historyVersion,
  updateHistoryEntry,
  type TranscriptVersion,
  listMeetings,
  listWalkthroughs,
  queryHistory,
  retryRecording,
  subscribeEvent,
  type HistoryEntry,
  type MeetingSummary,
  type WalkthroughSummary,
} from "../lib/ipc";
import { locationLabel, mergeCopies, openMeeting, recordKey, removePairedCopy, usePairedRecords } from "../lib/pairedRecords";
import { RefChip } from "./RefChip";
import { formatDurationMs, formatDurationSec, meetingProcessingFailed, meetingStatusLabel } from "../lib/format";
import { MeetingArchive } from "./MeetingArchive";
import { Modal } from "./Modal";

export type SidebarTab = "history" | "walkthroughs" | "meetings";

export interface HistorySidebarProps {
  open: boolean;
  mode: SidebarTab;
  refreshToken?: number;
  onClose: () => void;
  onOpenMeetingReader: (detail: MeetingDetail) => void;
  onOpenCalendar: () => void;
  onOpenWalkthroughLibrary: (walkthroughId?: string) => void;
  onOpenTranscriptViewer: (title: string, text: string, rawText?: string | null) => void;
  onNotify: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

function formatEntryTimestamp(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    year: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatMeetingDate(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    year: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function HistorySidebar({
  open,
  mode,
  refreshToken = 0,
  onOpenMeetingReader,
  onOpenCalendar,
  onOpenWalkthroughLibrary,
  onOpenTranscriptViewer,
  onNotify,
}: HistorySidebarProps) {
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [localHistory, setHistory] = useState<HistoryEntry[]>([]);
  const [walkthroughs, setWalkthroughs] = useState<WalkthroughSummary[]>([]);
  const [localMeetings, setMeetings] = useState<MeetingSummary[]>([]);
  const [retrying, setRetrying] = useState<string | null>(null);
  const [playingId, setPlayingId] = useState<string | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [archive, setArchive] = useState<MeetingSummary[] | null>(null);
  const [deleteRecord, setDeleteRecord] = useState<HistoryEntry | MeetingSummary | null>(null);
  const [selectedEntry, setSelectedEntry] = useState<HistoryEntry | null>(null);
  const [previewVersion, setPreviewVersion] = useState<TranscriptVersion>();
  const [savingVersion, setSavingVersion] = useState(false);
  const activeVersion = selectedEntry && historyVersion(selectedEntry);
  const shownVersion = previewVersion ?? activeVersion;
  const shownText = selectedEntry
    ? shownVersion === "original" ? selectedEntry.rawText : selectedEntry.aiText ?? selectedEntry.text
    : "";
  const [fetching, setFetching] = useState("");
  const paired = usePairedRecords(!open || mode === "walkthroughs" ? null : mode === "history" ? "dictation" : "meeting", debouncedQuery ? 500 : 100, refreshToken);
  const history = useMemo(() => {
    const q = debouncedQuery.toLowerCase();
    const rows = mergeCopies(localHistory, paired.list?.dictations ?? [], paired.list);
    return rows.filter(item => !item.storedOn || !q ||
      [item.title, item.text, item.rawText, item.aiText ?? "", item.storedOn.host].some(s => s.toLowerCase().includes(q)));
  }, [localHistory, paired.list, debouncedQuery]);
  const meetings = useMemo(() => mergeCopies(localMeetings, paired.list?.meetings ?? [], paired.list), [localMeetings, paired.list]);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const id = window.setTimeout(() => setDebouncedQuery(query.trim()), 200);
    return () => window.clearTimeout(id);
  }, [query]);

  useEffect(() => {
    setArchive(null);
    setQuery("");
    setDebouncedQuery("");
    setMenuOpen(false);
  }, [mode]);

  useEffect(() => {
    if (!menuOpen) return;
    const onDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    window.addEventListener("mousedown", onDown);
    return () => window.removeEventListener("mousedown", onDown);
  }, [menuOpen]);

  const loadVersion = useRef(0);
  const loadData = useCallback(async () => {
    const version = ++loadVersion.current;
    try {
      if (mode === "history") {
        const rows = await queryHistory({
          search: debouncedQuery || undefined,
          limit: 100,
        });
        if (version === loadVersion.current) setHistory(rows);
      } else if (mode === "walkthroughs") {
        const rows = await listWalkthroughs();
        setWalkthroughs(rows);
      } else {
        const rows = await listMeetings();
        if (version === loadVersion.current) setMeetings(rows);
      }
    } catch (err) {
      onNotify("error", `Could not load ${mode}: ${String(err)}`);
    }
  }, [mode, debouncedQuery, onNotify]);

  useEffect(() => {
    if (!open) { setArchive(null); setSelectedEntry(null); setDeleteRecord(null); return; }
    void loadData();
  }, [open, loadData, refreshToken]);

  useEffect(() => {
    if (!open) return;
    let active = true;
    const unlisteners: Array<() => void> = [];
    void Promise.all([
      subscribeEvent("history:changed", (event) => {
        if (!active || mode !== "history") return;
        void loadData();
        if (!event.entryId || event.entryId !== selectedEntry?.id || selectedEntry.storedOn) return;
        if (event.action === "deleted") {
          setSelectedEntry(null);
          setDeleteRecord(null);
        } else {
          void getHistoryEntry(event.entryId).then((updated) => {
            if (active) setSelectedEntry(prev => prev && prev.id === event.entryId && !prev.storedOn
              ? updated && { ...updated, alsoOn: prev.alsoOn } : prev);
          }).catch(() => {});
        }
      }),
      subscribeEvent("walkthrough:removed", () => {
        if (active && mode === "walkthroughs") void loadData();
      }),
      subscribeEvent("walkthrough:updated", () => {
        if (active && mode === "walkthroughs") void loadData();
      }),
      subscribeEvent("meeting:updated", () => {
        if (active && mode === "meetings") void loadData();
      }),
      subscribeEvent("remote:status_changed", (status) => {
        if (!active || status.pairedHostName) return;
        setSelectedEntry(prev => prev?.storedOn ? null : prev);
        setDeleteRecord(null);
      }),
      subscribeEvent("audio:playback", ({ playing }) => {
        if (active && !playing) {
          setPlayingId(null);
        }
      }),
    ]).then((fns) => {
      if (!active) fns.forEach((f) => f());
      else unlisteners.push(...fns);
    });
    return () => {
      active = false;
      unlisteners.forEach((f) => f());
    };
  }, [open, mode, loadData, selectedEntry?.id, selectedEntry?.storedOn]);

  const filteredWalkthroughs = useMemo(() => {
    const q = debouncedQuery.toLowerCase();
    if (!q) return walkthroughs;
    return walkthroughs.filter((w) => w.title.toLowerCase().includes(q));
  }, [walkthroughs, debouncedQuery]);

  const filteredMeetings = useMemo(() => {
    const q = debouncedQuery.toLowerCase();
    if (!q) return meetings;
    return meetings.filter(
      (m) =>
        m.title.toLowerCase().includes(q) ||
        locationLabel(m).toLowerCase().includes(q) ||
        m.engineLabel.toLowerCase().includes(q)
    );
  }, [meetings, debouncedQuery]);

  if (!open) return null;

  const saveVersion = async (entry: HistoryEntry, version: TranscriptVersion) => {
    if (entry.storedOn || entry.originDeviceId || savingVersion) return;
    const id = entry.id;
    setSavingVersion(true);
    try {
      const updated = await updateHistoryEntry(id, { version });
      if (!updated) throw new Error("This entry is no longer available.");
      setSelectedEntry(prev => prev?.id === id && !prev.storedOn ? { ...updated, alsoOn: prev.alsoOn } : prev);
      onNotify("success", version === "original" ? "History now shows the original" : "History now shows the AI version");
    } catch (err) {
      onNotify("error", `Couldn't change the transcript version. ${String(err)}`);
    } finally {
      setSavingVersion(false);
    }
  };

  const handleCopy = async (text: string, label = "Copied to clipboard") => {
    try {
      await navigator.clipboard.writeText(text);
      onNotify("success", label);
    } catch {
      onNotify("error", "Clipboard unavailable");
    }
  };

  const handleTogglePlay = async (entry: HistoryEntry) => {
    const copy = entry.storedOn ?? entry.alsoOn;
    if (fetching) return;
    try {
      if (playingId === recordKey(entry)) {
        await audioPlaybackStop();
        setPlayingId(null);
      } else {
        if (entry.audioPath) await audioPlaybackPlay(entry.audioPath);
        else if (copy?.hasAudio) {
          setFetching("Getting audio from " + copy.host + "…");
          if (!await playPairedRecord(copy.scope, "dictation", entry.id)) return;
        } else return;
        setPlayingId(recordKey(entry));
      }
    } catch (err) {
      onNotify("error", `Audio playback failed: ${String(err)}`);
    } finally {
      setFetching("");
    }
  };

  const deleteHostCopy = async (item: HistoryEntry | MeetingSummary) => {
    try {
      await removePairedCopy(item);
      setSelectedEntry(null);
      onNotify("success", "Deleted the copy on " + item.storedOn?.host);
    } catch (err) {
      onNotify("error", String(err));
    }
  };

  const handleDeleteEntry = async (entry: HistoryEntry) => {
    try {
      if (!await deleteHistoryEntry(entry.id)) throw new Error("The record is no longer available for deletion.");
      setHistory((prev) => prev.filter((item) => item.id !== entry.id));
      if (selectedEntry?.id === entry.id) setSelectedEntry(null);
      onNotify("info", "Deleted history entry");
    } catch (err) {
      onNotify("error", `Delete failed: ${String(err)}`);
    }
  };

  const handleExportHistory = async () => {
    setMenuOpen(false);
    try {
      const exported = await exportHistory("md", history);
      const blob = new Blob([exported.content], { type: exported.mime });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `openwhisper-history-${new Date().toISOString().slice(0, 10)}.${exported.extension}`;
      a.click();
      URL.revokeObjectURL(url);
      onNotify("success", "Exported history as Markdown");
    } catch (err) {
      onNotify("error", `Export failed: ${String(err)}`);
    }
  };

  const handleClearHistory = async () => {
    setMenuOpen(false);
    const local = history.filter((item) => !item.originDeviceName && !item.storedOn);
    let deleted = 0;
    for (const item of local) {
      if (await deleteHistoryEntry(item.id).catch(() => false)) deleted++;
    }
    await loadData();
    onNotify(deleted === local.length ? "info" : "error", `Cleared ${deleted} of ${local.length} visible local entries`);
  };

  const handleOpenMeetingTranscript = async (mtg: MeetingSummary) => {
    if (fetching) return;
    try {
      if (mtg.storedOn) setFetching("Getting meeting from " + mtg.storedOn.host + "…");
      const detail = await openMeeting(mtg);
      if (detail) onOpenMeetingReader(detail);
      else onNotify("warning", "That meeting is no longer available.");
    } catch (err) {
      onNotify("error", `Could not open meeting: ${String(err)}`);
    } finally {
      setFetching("");
    }
  };

  const handleDeleteMeeting = async (id: string) => {
    try {
      if (!await deleteMeeting(id)) throw new Error("The meeting is no longer available for deletion.");
      setMeetings((prev) => prev.filter((m) => m.id !== id));
      onNotify("info", "Deleted meeting");
    } catch (err) {
      onNotify("error", `Could not delete meeting: ${String(err)}`);
    }
  };

  const heading =
    mode === "walkthroughs"
      ? "Walkthroughs"
      : mode === "meetings"
        ? "Past Meetings"
        : "History";

  const searchPlaceholder =
    mode === "walkthroughs"
      ? "Search walkthroughs..."
      : mode === "meetings"
        ? "Search meetings..."
        : "Search history...";

  const itemCount =
    mode === "walkthroughs"
      ? filteredWalkthroughs.length
      : mode === "meetings"
        ? filteredMeetings.length
        : history.length;

  const countLabel =
    mode === "walkthroughs"
      ? `${itemCount} ${itemCount === 1 ? "walkthrough" : "walkthroughs"}`
      : mode === "meetings"
        ? `${itemCount} ${itemCount === 1 ? "meeting" : "meetings"}`
        : itemCount >= 100
          ? "100+ entries"
          : `${itemCount} ${itemCount === 1 ? "entry" : "entries"}`;

  return (
    <aside id="historySidebar" className="ow-sidebar" aria-label={heading}>
      {/* Sidebar Header */}
      <div className="ow-sidebar__header">
        <div className="ow-sidebar__header-left">
          {mode !== "walkthroughs" && (
            <div className="ow-sidebar__menu-wrap" ref={menuRef}>
              <button
                type="button"
                className="ow-sidebar__icon-btn"
                onClick={() => setMenuOpen((v) => !v)}
                aria-label={`${heading} actions`}
                aria-expanded={menuOpen}
              >
                <Menu size={16} />
              </button>
              {menuOpen && (
                <div className="ow-menu-dropdown ow-sidebar__dropdown" role="menu">
                  {mode === "history" ? (
                    <>
                      <button type="button" role="menuitem" className="ow-menu-row" onClick={() => void handleExportHistory()}>
                        <Download size={13} />
                        <span className="ow-menu-row__label">Export history…</span>
                      </button>
                      <button
                        type="button"
                        role="menuitem"
                        className="ow-menu-row"
                        onClick={() => {
                          setMenuOpen(false);
                          paired.refresh();
                          void loadData();
                        }}
                      >
                        <RefreshCw size={13} />
                        <span className="ow-menu-row__label">Refresh</span>
                      </button>
                      <div className="ow-menu-sep" />
                      <button type="button" role="menuitem" className="ow-menu-row ow-menu-row--danger" onClick={() => void handleClearHistory()}>
                        <Trash2 size={13} />
                        <span className="ow-menu-row__label">Clear history</span>
                      </button>
                    </>
                  ) : (
                    <>
                      <button
                        type="button"
                        role="menuitem"
                        className="ow-menu-row"
                        onClick={() => {
                          setMenuOpen(false);
                          paired.refresh();
                          void loadData();
                        }}
                      >
                        <RefreshCw size={13} />
                        <span className="ow-menu-row__label">Refresh</span>
                      </button>
                      <button type="button" role="menuitem" className="ow-menu-row" onClick={() => {
                        setMenuOpen(false);
                        setArchive(filteredMeetings.filter(m => m.status === "completed" && !m.originDeviceId && !m.storedOn));
                      }}>
                        <Download size={13} />
                        <span className="ow-menu-row__label">Export past meetings…</span>
                      </button>
                    </>
                  )}
                </div>
              )}
            </div>
          )}
          <h2 className="ow-sidebar__title">{heading}</h2>
        </div>

        {mode === "walkthroughs" ? (
          <button
            type="button"
            className="ow-link-btn"
            onClick={() => onOpenWalkthroughLibrary()}
          >
            Open library
          </button>
        ) : (
          <button
            type="button"
            className="ow-sidebar__icon-btn"
            onClick={onOpenCalendar}
            title="History Calendar (Ctrl+Shift+D)"
            aria-label="Open History Calendar"
          >
            <Calendar size={16} />
          </button>
        )}
      </div>

      {/* Search bar */}
      <div className="ow-sidebar__search">
        <Search size={14} className="ow-sidebar__search-icon" />
        <input
          type="text"
          className="ow-sidebar__search-input"
          placeholder={searchPlaceholder}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        {query && (
          <button
            type="button"
            className="ow-sidebar__search-clear"
            onClick={() => setQuery("")}
            aria-label="Clear search"
          >
            <X size={12} />
          </button>
        )}
      </div>

      {/* Entry count */}
      {itemCount > 0 && <div className="ow-sidebar__count">{countLabel}</div>}

      {(fetching || paired.notice) && <div role="status" className="ow-paired-notice">{fetching || paired.notice}</div>}

      {/* Scrollable card list */}
      <div className="ow-sidebar__list">
        {/* HISTORY PAGE */}
        {mode === "history" && (
          <>
            {history.length === 0 ? (
              <div className="ow-sidebar__empty">
                {debouncedQuery ? "No matching entries" : "No history yet"}
              </div>
            ) : (
              history.map((item) => {
                const isPlaying = playingId === recordKey(item);
                const version = !item.storedOn && !item.originDeviceId && historyVersion(item);
                const versionAction = version === "ai" ? "Undo AI edit" : "Use AI version";
                return (
                  <article
                    key={recordKey(item)}
                    id="historyItem"
                    className="ow-hist-card"
                    onClick={() => {
                      setPreviewVersion(undefined);
                      setSelectedEntry(item);
                    }}
                  >
                    <div className="ow-hist-card__top">
                      <RefChip value={item.ref} />
                      <span className="ow-hist-card__date">{formatEntryTimestamp(item.createdAt)}</span>
                      <span className="ow-hist-card__model" title={item.modelId}>
                        {item.modelId}
                      </span>
                    </div>

                    <div className="ow-hist-card__chips">
                      {locationLabel(item) && <span className="ow-record-origin" title={locationLabel(item)}>{locationLabel(item)}</span>}
                      {item.version === "original" && <span className="ow-chip ow-chip--neutral">Original</span>}
                      {item.cleanedUp && (
                        <span className="ow-chip ow-chip--purple">
                          <Sparkles size={10} /> AI cleaned
                        </span>
                      )}
                      {item.appContext && (
                        <span className="ow-chip ow-chip--neutral">{item.appContext}</span>
                      )}
                      {item.source !== "dictation" && (
                        <span className="ow-chip ow-chip--neutral">{item.source === "failed_recording" ? "Saved audio" : item.source}</span>
                      )}
                      {item.annotations && (
                        <span className="ow-chip ow-chip--purple">✦ Note</span>
                      )}
                    </div>

                    {item.title && <div className="ow-hist-card__title">{item.title}</div>}

                    <p className="ow-hist-card__text">{item.text || (item.source === "failed_recording" ? "Transcription interrupted. Retry with a local model." : "Nothing was transcribed")}</p>

                    <div
                      className="ow-hist-card__footer"
                      onClick={(e) => e.stopPropagation()}
                    >
                      {item.audioPath || item.storedOn?.hasAudio || item.alsoOn?.hasAudio ? (
                        <button
                          type="button"
                          className="ow-hist-card__play"
                          onClick={() => void handleTogglePlay(item)}
                        >
                          {isPlaying ? <Square size={11} /> : <Play size={11} />}
                          <span>{isPlaying ? "Stop" : "Play"}</span>
                        </button>
                      ) : (
                        <span className="ow-hist-card__meta">
                          {item.wordCount}w &middot; {formatDurationMs(item.durationMs)}
                        </span>
                      )}

                      <div className="ow-row" style={{ gap: "6px" }}>
                        {version && (
                          <button
                            type="button"
                            className="ow-hist-card__action-ghost"
                            title={versionAction}
                            aria-label={versionAction}
                            disabled={savingVersion}
                            onClick={() => void saveVersion(item, version === "ai" ? "original" : "ai")}
                          >
                            {version === "ai" ? <Undo2 size={13} /> : <Redo2 size={13} />}
                          </button>
                        )}
                        <button
                          type="button"
                          className="ow-hist-card__action-ghost"
                          title="Copy text"
                          onClick={() => void handleCopy(item.text)}
                        >
                          <Copy size={12} />
                        </button>
                        {item.audioPath && item.source === "failed_recording" && (
                          <button
                            type="button"
                            className="ow-hist-card__retranscribe"
                            disabled={retrying !== null}
                            onClick={async () => {
                              setRetrying(item.id);
                              try {
                                const saved = await retryRecording(item.id);
                                setHistory((rows) => rows.map((row) => row.id === saved.id ? saved : row));
                                onNotify("success", "Transcript saved to History");
                              } catch (err) {
                                onNotify("error", String(err));
                              } finally {
                                setRetrying(null);
                              }
                            }}
                          >
                            {retrying === item.id ? "Transcribing…" : "Retry transcription"}
                          </button>
                        )}
                      </div>
                    </div>
                  </article>
                );
              })
            )}
          </>
        )}

        {/* WALKTHROUGHS PAGE */}
        {mode === "walkthroughs" && (
          <>
            {filteredWalkthroughs.length === 0 ? (
              <div className="ow-sidebar__empty">
                {debouncedQuery ? "No matching walkthroughs" : "No walkthroughs yet"}
              </div>
            ) : (
              filteredWalkthroughs.map((wt) => {
                const isInterrupted = wt.status !== "ready";
                return (
                  <article
                    key={wt.id}
                    className="ow-wt-card"
                    onClick={() => onOpenWalkthroughLibrary(wt.id)}
                  >
                    <div className="ow-wt-card__top">
                      <span className="ow-hist-card__date">
                        <RefChip value={wt.ref} /> {formatEntryTimestamp(wt.createdAt)}
                      </span>
                      <span
                        className={`ow-chip ${isInterrupted ? "ow-chip--warning" : "ow-chip--accent"}`}
                      >
                        {isInterrupted ? "Interrupted" : "AI write-up"}
                      </span>
                    </div>

                    <div className="ow-wt-card__title">{wt.title}</div>

                    <div className="ow-wt-card__thumb" aria-hidden="true">
                      <div className="ow-wt-card__thumb-chrome">
                        <span />
                        <span />
                        <span />
                      </div>
                      <div className="ow-wt-card__thumb-body">
                        <div className="ow-wt-card__thumb-rail" />
                        <div className="ow-wt-card__thumb-main" />
                      </div>
                    </div>

                    <div className="ow-wt-card__meta">
                      {wt.shotCount} {wt.shotCount === 1 ? "screenshot" : "screenshots"} &middot;{" "}
                      {formatDurationSec(wt.durationSec)}
                    </div>
                  </article>
                );
              })
            )}
          </>
        )}

        {/* PAST MEETINGS PAGE */}
        {mode === "meetings" && (
          <>
            {filteredMeetings.length === 0 ? (
              <div className="ow-sidebar__empty">
                {debouncedQuery ? "No matching meetings" : "No past meetings yet"}
              </div>
            ) : (
              filteredMeetings.map((mtg) => {
                const incomplete = meetingProcessingFailed(mtg);
                const statusTone =
                  mtg.status === "completed" && !incomplete
                    ? "success"
                    : mtg.status === "live"
                      ? "danger"
                      : "warning";
                const statusLabel = incomplete ? "Incomplete" : meetingStatusLabel[mtg.status];
                return (
                  <article
                    key={recordKey(mtg)}
                    className="ow-mtg-card"
                    onClick={() => void handleOpenMeetingTranscript(mtg)}
                  >
                    <div className="ow-mtg-card__top">
                      <RefChip value={mtg.ref} />
                      <strong className="ow-mtg-card__title">{mtg.title}</strong>
                      <button
                        type="button"
                        className="ow-hist-card__action-ghost"
                        title="Delete meeting"
                        onClick={(e) => {
                          e.stopPropagation();
                          setDeleteRecord(mtg);
                        }}
                      >
                        <Trash2 size={12} />
                      </button>
                    </div>
                    <div className="ow-hist-card__date">{formatMeetingDate(mtg.startedAt)}</div>
                    {locationLabel(mtg) && <span className="ow-record-origin" title={locationLabel(mtg)}>{locationLabel(mtg)}</span>}
                    <p className="ow-mtg-card__sub">
                      {!mtg.storedOn && <>{mtg.speakerCount} {mtg.speakerCount === 1 ? "speaker" : "speakers"} &middot; {mtg.wordCount.toLocaleString()} words &middot;{" "}</>}
                      {mtg.engineLabel}
                    </p>
                    <div className="ow-mtg-card__footer">
                      <span className="ow-hist-card__meta">
                        {formatDurationSec(mtg.durationSec)}
                      </span>
                      <span className={`ow-chip ow-chip--${statusTone}`}>{statusLabel}</span>
                      {mtg.hasInsights && <span className="ow-chip ow-chip--purple">Insights</span>}
                    </div>
                  </article>
                );
              })
            )}
          </>
        )}
      </div>

      {archive && <MeetingArchive meetings={archive} onClose={() => setArchive(null)} />}
      {/* HistoryEntryDialog viewer modal (1:1 history_entry_dialog/dictation) */}
      <Modal
        open={selectedEntry !== null && !deleteRecord}
        wide
        title={selectedEntry ? formatEntryTimestamp(selectedEntry.createdAt) : ""}
        onClose={() => setSelectedEntry(null)}
        footer={
          selectedEntry && (
            <div className="ow-entry-modal__footer">
              <div className="ow-row" style={{ gap: "8px" }}>
                <button
                  type="button"
                  className="ow-btn ow-btn--primary"
                  onClick={() => void handleCopy(shownText, "Copied transcript")}
                >
                  Copy
                </button>
                {activeVersion && shownVersion === "ai" && (
                  <button
                    type="button"
                    className="ow-btn ow-btn--neutral"
                    onClick={() => void handleCopy(selectedEntry.rawText, "Copied original transcript")}
                  >
                    Copy Original
                  </button>
                )}
                <button
                  type="button"
                  className="ow-btn ow-btn--neutral"
                  onClick={() => {
                    onOpenTranscriptViewer(
                      selectedEntry.title || formatEntryTimestamp(selectedEntry.createdAt),
                      shownText,
                      shownVersion === "ai" ? selectedEntry.rawText : null
                    );
                    setSelectedEntry(null);
                  }}
                >
                  Expand
                </button>
              </div>
              <div className="ow-row" style={{ gap: "8px" }}>
                <button
                  type="button"
                  className="ow-btn ow-btn--danger"
                  onClick={() => setDeleteRecord(selectedEntry)}
                >
                  Delete
                </button>
                <button
                  type="button"
                  className="ow-btn ow-btn--neutral"
                  onClick={() => setSelectedEntry(null)}
                >
                  Close
                </button>
              </div>
            </div>
          )
        }
      >
        {selectedEntry && (
          <div className="ow-entry-modal">
            <div className="ow-entry-modal__badges">
              <span className="ow-chip ow-chip--accent">{selectedEntry.modelId}</span>
              {selectedEntry.version === "original" && <span className="ow-chip ow-chip--neutral">Original</span>}
              {selectedEntry.cleanedUp && (
                <span className="ow-chip ow-chip--success">✦ AI cleaned</span>
              )}
              {selectedEntry.appContext && (
                <span className="ow-chip ow-chip--neutral">{selectedEntry.appContext}</span>
              )}
            </div>

            <div className="ow-entry-modal__details">
              <div className="ow-entry-modal__section-title">Details</div>
              <dl className="ow-entry-modal__kv">
                {locationLabel(selectedEntry) && <><dt>Location</dt><dd>{locationLabel(selectedEntry)}</dd></>}
                {selectedEntry.ref && (
                  <>
                    <dt>Reference</dt>
                    <dd>
                      <RefChip value={selectedEntry.ref} />
                    </dd>
                  </>
                )}
                <dt>Audio duration</dt>
                <dd>{formatDurationMs(selectedEntry.durationMs)}</dd>
                <dt>Words</dt>
                <dd>{selectedEntry.wordCount.toLocaleString()}</dd>
                <dt>Source</dt>
                <dd>{selectedEntry.source}</dd>
                <dt>Model</dt>
                <dd>{selectedEntry.modelId}</dd>
                {selectedEntry.appContext && (
                  <>
                    <dt>App</dt>
                    <dd>{selectedEntry.appContext}</dd>
                  </>
                )}
              </dl>
            </div>

            <div className="ow-entry-modal__transcript-box">
              <div className="ow-entry-modal__transcript-head">
                <span className="ow-entry-modal__section-title">Transcript</span>
                {activeVersion && (
                  <div className="ow-entry-modal__versions">
                    {shownVersion && shownVersion !== activeVersion && !selectedEntry.storedOn && !selectedEntry.originDeviceId && (
                      <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                        disabled={savingVersion} onClick={() => void saveVersion(selectedEntry, shownVersion)}>
                        Use this version
                      </button>
                    )}
                    <div className="ow-mini-switch" role="group" aria-label="Transcript version">
                      {(["original", "ai"] as const).map(version => (
                        <button key={version} type="button"
                          className={shownVersion === version ? "is-active" : ""}
                          aria-pressed={shownVersion === version}
                          onClick={() => setPreviewVersion(version)}>
                          {version === "ai" ? "AI" : "Original"}
                        </button>
                      ))}
                    </div>
                  </div>
                )}
              </div>
              <div className="ow-entry-modal__text ow-selectable">
                {shownText}
              </div>
              {(selectedEntry.audioPath || selectedEntry.storedOn?.hasAudio || selectedEntry.alsoOn?.hasAudio) && (
                <div style={{ marginTop: "10px" }}>
                  <button
                    type="button"
                    className="ow-hist-card__play"
                    onClick={() => void handleTogglePlay(selectedEntry)}
                  >
                    {playingId === recordKey(selectedEntry) ? <Square size={12} /> : <Play size={12} />}
                    <span>{fetching || (playingId === recordKey(selectedEntry) ? "Stop" : "Play")}</span>
                  </button>
                </div>
              )}
            </div>
          </div>
        )}
      </Modal>
      <Modal
        open={Boolean(deleteRecord)}
        title={deleteRecord?.storedOn ? `Delete from ${deleteRecord.storedOn.host}?` : "Delete this record?"}
        onClose={() => setDeleteRecord(null)}
        footer={
          <div className="ow-row" style={{ gap: "8px" }}>
            <button className="ow-btn ow-btn--neutral" onClick={() => setDeleteRecord(null)}>Cancel</button>
            <button className="ow-btn ow-btn--danger" onClick={() => {
              if (!deleteRecord) return;
              setDeleteRecord(null);
              if (deleteRecord.storedOn) void deleteHostCopy(deleteRecord);
              else if ("startedAt" in deleteRecord) void handleDeleteMeeting(deleteRecord.id);
              else void handleDeleteEntry(deleteRecord);
            }}>Delete</button>
          </div>
        }
      >
        <strong>{deleteRecord?.title}</strong>
        <p className="ow-muted">
          {deleteRecord?.storedOn
            ? `This removes the record and its recordings from ${deleteRecord.storedOn.host}.`
            : deleteRecord?.alsoOn
              ? `This removes only the copy on this computer. The copy on ${deleteRecord.alsoOn.host} stays there.`
            : deleteRecord?.originDeviceName
            ? `This removes the record and its files kept here for ${deleteRecord.originDeviceName}. That computer will lose access to this copy.`
            : "This removes the record and its recordings from this computer."} This cannot be undone.
        </p>
      </Modal>
    </aside>
  );
}
