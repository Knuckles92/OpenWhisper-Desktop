import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Calendar,
  Copy,
  Download,
  FolderOpen,
  Menu,
  Play,
  Redo2,
  RefreshCw,
  Search,
  StickyNote,
  Square,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
import {
  audioPlaybackPlay,
  audioPlaybackState,
  audioPlaybackStop,
  type AudioPlaybackState,
  getDictationState,
  recordingMeetingId,
  deleteHistoryEntry,
  deleteMeeting,
  clearPastMeetings,
  openMeetingDashboard,
  openMeetingFolder,
  clearLocalHistory,
  keepFailedRecording,
  openRecordingsFolder,
  recordingRetryQueue,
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
  recordingDestination,
  retranscribeRecording,
  type RecordingDestination,
  subscribeEvent,
  type HistoryEntry,
  type MeetingSummary,
  type WalkthroughSummary,
} from "../lib/ipc";
import { locationLabel, mergeCopies, openMeeting, recordKey, removePairedCopy, usePairedRecords } from "../lib/pairedRecords";
import { RefChip } from "./RefChip";
import { HistoryPlaybackLine } from "./HistoryPlaybackLine";
import { HistoryCleanupChip, HistoryRecordingDetails } from "./HistoryDetails";
import { WalkthroughSidebarCard } from "./WalkthroughSidebarCard";
import { AgentNoteBadge, AgentNotesDialog } from "./AgentNotesDialog";
import { formatDurationMs, formatDurationSec, meetingTranscriptText, meetingStatusLabel } from "../lib/format";
import { MeetingArchive } from "./MeetingArchive";
import { MeetingSidebarCard, type MeetingCardAction } from "./MeetingSidebarCard";
import { MeetingReaderEditor } from "./MeetingReaderEditor";
import { Modal } from "./Modal";
import { ExportModal } from "./ExportModal";
import { confirmDeletion, DeleteRecordDialog } from "./DeleteRecordDialog";
import { meetingPages, localNotesId, retryPage, retryRecordings, type OpenTranscript } from "../lib/historyControls";

export type SidebarTab = "history" | "walkthroughs" | "meetings";

async function stopHistoryPlayback(path: string | null) {
  try {
    const current = await audioPlaybackState();
    if (current.playing && current.path === path) await audioPlaybackStop();
  } catch {
    // The desktop player can already be gone as the window closes.
  }
}

export interface HistorySidebarProps {
  open: boolean;
  mode: SidebarTab;
  refreshToken?: number;
  edgeTab?: ReactNode;
  onClose: () => void;
  onOpenMeetingReader: (detail: MeetingDetail) => void;
  onOpenCalendar: () => void;
  onOpenWalkthroughLibrary: (walkthroughId?: string) => void;
  onOpenTranscriptViewer: OpenTranscript;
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
  edgeTab,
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
  const [loadedModes, setLoadedModes] = useState<Record<SidebarTab, boolean>>({
    history: false,
    walkthroughs: false,
    meetings: false,
  });
  // Keep paired records and event listeners alive through the 240ms close slide
  // so rows never vanish mid-transition while closing.
  const [keepAlive, setKeepAlive] = useState(open);
  const [pending, setPending] = useState<HistoryEntry[]>([]);
  const [page, setPage] = useState(0);
  const retry = retryPage(pending, page);
  const [retrying, setRetrying] = useState<{id: string; position: number; total: number}>();
  const cancel = useRef<AbortController | null>(null);
  const [stopping, setStopping] = useState(false);
  const [clearChoice, setClearChoice] = useState<"history" | "audio">();
  const [clearing, setClearing] = useState(false);
  const [clearMeetings, setClearMeetings] = useState<boolean>();
  const [exportOpen, setExportOpen] = useState(false);
  const [playback, setPlayback] = useState<{ key: string; initial: AudioPlaybackState } | null>(null);
  const playingId = playback?.key;
  const clearPlayback = useCallback(() => setPlayback(null), []);
  const [menuOpen, setMenuOpen] = useState(false);
  const [archive, setArchive] = useState(false);
  const [deleteRecord, setDeleteRecord] = useState<HistoryEntry | MeetingSummary | null>(null);
  const [selectedEntry, setSelectedEntry] = useState<HistoryEntry | null>(null);
  const [notesEntry, setNotesEntry] = useState<HistoryEntry | null>(null);
  const [notesMeeting, setNotesMeeting] = useState<MeetingSummary | null>(null);
  const [editingMeeting, setEditingMeeting] = useState<MeetingDetail | null>(null);
  const [meetingsLoading, setMeetingsLoading] = useState(true);
  const [meetingsError, setMeetingsError] = useState("");
  const [secondPass, setSecondPass] = useState<
    | { entry: HistoryEntry; destination: RecordingDestination }
    | { ids: string[]; queued: boolean; destination: RecordingDestination }
  >();
  const [transcribing, setTranscribing] = useState(false);
  const [previewVersion, setPreviewVersion] = useState<TranscriptVersion>();
  const [savingVersion, setSavingVersion] = useState(false);
  const activeVersion = selectedEntry && historyVersion(selectedEntry);
  const shownVersion = previewVersion ?? activeVersion;
  const shownText = selectedEntry
    ? shownVersion === "original" ? selectedEntry.rawText : selectedEntry.aiText ?? selectedEntry.text
    : "";
  const [fetching, setFetching] = useState("");
  const drawerActive = open || keepAlive;
  const paired = usePairedRecords(!drawerActive || mode === "walkthroughs" ? null : mode === "history" ? "dictation" : "meeting", debouncedQuery ? 500 : 100, refreshToken);
  const history = useMemo(() => {
    const q = debouncedQuery.toLowerCase();
    const rows = mergeCopies(localHistory, paired.list?.dictations ?? [], paired.list);
    return rows.filter(item => !item.storedOn || !q ||
      [item.title, item.text, item.rawText, item.aiText, item.storedOn.host, item.sourceName,
        item.createdAt, item.appContext].some(s => s?.toLowerCase().includes(q)));
  }, [localHistory, paired.list, debouncedQuery]);
  const meetings = useMemo(() => mergeCopies(localMeetings, paired.list?.meetings ?? [], paired.list), [localMeetings, paired.list]);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const sidebarRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (open) {
      setKeepAlive(true);
      return;
    }
    if (typeof document !== "undefined" && sidebarRef.current?.contains(document.activeElement)) {
      (document.activeElement as HTMLElement).blur();
    }
    const id = window.setTimeout(() => setKeepAlive(false), 260);
    return () => window.clearTimeout(id);
  }, [open]);

  useEffect(() => {
    const id = window.setTimeout(() => setDebouncedQuery(query.trim()), 200);
    return () => window.clearTimeout(id);
  }, [query]);

  useEffect(() => {
    setArchive(false);
    setClearChoice(undefined);
    setClearMeetings(undefined);
    setEditingMeeting(null);
    setNotesMeeting(null);
    setExportOpen(false);
    setPage(0);
    setQuery("");
    setDebouncedQuery("");
    setMenuOpen(false);
  }, [mode]);

  useEffect(() => () => {
    cancel.current?.abort();
  }, [mode, open]);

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
        const failures = debouncedQuery ? [] : await recordingRetryQueue();
        const queued = new Set(failures.map(row => row.id));
        const rows = await queryHistory({
          search: debouncedQuery || undefined,
          limit: 100 + failures.length,
        });
        if (version === loadVersion.current) {
          setPending(failures);
          setHistory(rows.filter(row => !queued.has(row.id)).slice(0, 100));
        }
      } else if (mode === "walkthroughs") {
        const rows = await listWalkthroughs(debouncedQuery);
        if (version === loadVersion.current) setWalkthroughs(rows);
      } else {
        setMeetingsLoading(true);
        setMeetingsError("");
        const rows = debouncedQuery
          ? await meetingPages(page => listMeetings({ ...page, search: debouncedQuery }))
          : await listMeetings({ limit: 104 });
        if (version === loadVersion.current) setMeetings(rows);
      }
    } catch (err) {
      if (version !== loadVersion.current) return;
      if (mode === "meetings") {
        setMeetings([]);
        setMeetingsError(String(err));
      } else onNotify("error", `Could not load ${mode}: ${String(err)}`);
    } finally {
      if (version === loadVersion.current) {
        if (mode === "meetings") setMeetingsLoading(false);
        setLoadedModes((prev) => (prev[mode] ? prev : { ...prev, [mode]: true }));
      }
    }
  }, [mode, debouncedQuery, onNotify]);

  useEffect(() => {
    if (!open) {
      ++loadVersion.current;
      setMenuOpen(false);
      setEditingMeeting(null);
      setArchive(false);
      setSelectedEntry(null);
      setNotesEntry(null);
      setNotesMeeting(null);
      setDeleteRecord(null);
      setClearChoice(undefined);
      setExportOpen(false);
      return;
    }
    void loadData();
  }, [open, loadData, refreshToken]);

  useEffect(() => {
    if (!drawerActive) return;
    let active = true;
    const unlisteners: Array<() => void> = [];
    void Promise.all([
      subscribeEvent("history:changed", (event) => {
        if (!active || mode !== "history") return;
        void loadData();
        if (event.action === "cleared") {
          setNotesEntry(null);
          setSelectedEntry(null);
          setDeleteRecord(null);
          setExportOpen(false);
          return;
        }
        if (event.action === "deleted") setNotesEntry(entry => entry?.id === event.entryId ? null : entry);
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
      subscribeEvent("audio:playback", ({ playing, path }) => {
        if (active) setPlayback(prev => playing && prev?.initial.path === path ? prev : null);
      }),
    ]).then((fns) => {
      if (!active) fns.forEach((f) => f());
      else unlisteners.push(...fns);
    });
    return () => {
      active = false;
      unlisteners.forEach((f) => f());
    };
  }, [drawerActive, mode, loadData, selectedEntry?.id, selectedEntry?.storedOn]);

  const filteredMeetings = useMemo(() => {
    const q = debouncedQuery.toLowerCase();
    const past = meetings.filter(m => m.status !== "live" && m.status !== "paused" && m.status !== "processing");
    if (!q) return past;
    return past.filter(
      (m) => m.contentMatch || m.previewText?.toLowerCase().includes(q) ||
        m.startedAt.toLowerCase().includes(q) ||
        formatMeetingDate(m.startedAt).toLowerCase().includes(q) ||
        formatDurationSec(m.durationSec).includes(q) ||
        meetingStatusLabel[m.status]?.toLowerCase().includes(q) ||
        m.title.toLowerCase().includes(q) ||
        m.ref?.toLowerCase().includes(q) ||
        locationLabel(m).toLowerCase().includes(q) ||
        m.engineLabel.toLowerCase().includes(q) ||
        m.agentBadge?.summary?.toLowerCase().includes(q) ||
        m.agentBadge?.tags.some(tag => tag.toLowerCase().includes(q))
    );
  }, [meetings, debouncedQuery]);

  const playingInDialog = !!selectedEntry && playingId === recordKey(selectedEntry);
  useEffect(() => {
    if (!playback || (open && mode === "history")) return;
    clearPlayback();
    void stopHistoryPlayback(playback.initial.path);
  }, [open, mode, playback, clearPlayback]);

  function closeEntry() {
    if (playingInDialog && playback) {
      clearPlayback();
      void stopHistoryPlayback(playback.initial.path);
    }
    setSelectedEntry(null);
  }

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
        clearPlayback();
      } else {
        const [dictation, meeting] = await Promise.all([getDictationState(), recordingMeetingId()]);
        if (dictation === "recording" || meeting) {
          onNotify("warning", meeting ? "Playback is off during a meeting." : "Playback is off while you’re recording.");
          return;
        }
        let initial: AudioPlaybackState;
        if (entry.audioPath) initial = await audioPlaybackPlay(entry.audioPath);
        else if (copy?.hasAudio) {
          setFetching("Getting audio from " + copy.host + "…");
          if (!await playPairedRecord(copy.scope, "dictation", entry.id)) return;
          initial = await audioPlaybackState();
        } else return;
        if (initial.playing) setPlayback({ key: recordKey(entry), initial });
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

  const handleDeleteEntry = async (entry: HistoryEntry, deleteAudio: boolean) => {
    try {
      if (!await deleteHistoryEntry(entry.id, deleteAudio, entry.source === "failed_recording"))
        throw new Error("The recording changed. Review it in History before deleting.");
      setHistory((prev) => prev.filter((item) => item.id !== entry.id));
      if (selectedEntry?.id === entry.id) setSelectedEntry(null);
      onNotify("info", "Deleted history entry");
    } catch (err) {
      onNotify("error", `Delete failed: ${String(err)}`);
    }
  };

  const handleExportHistory = (selected?: HistoryEntry) => {
    setMenuOpen(false);
    setSelectedEntry(selected ?? null);
    setExportOpen(true);
  };

  const handleClearHistory = async () => {
    if (!clearChoice || clearing) return;
    setClearing(true);
    try {
      const result = await clearLocalHistory(clearChoice === "audio");
      setClearChoice(undefined);
      await loadData();
      const text = `Cleared ${result.entries} local entries. Removed ${result.recordings} recordings.`;
      onNotify(result.failures ? "warning" : "success", result.failures ? `${text} Could not remove ${result.failures} recordings.` : text);
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setClearing(false);
    }
  };

  const reviewRetries = async (ids: string[], queued: boolean) => {
    if (cancel.current || !ids.length) return;
    try {
      const destination = await recordingDestination();
      if (destination.cleanupProvider || ["remote", "openai_api"].includes(destination.backend)) {
        setSecondPass({ ids, queued, destination });
      } else {
        await runRetries(ids, queued, destination);
      }
    } catch (error) {
      onNotify("error", String(error));
    }
  };

  const runRetries = async (ids: string[], queued: boolean, destination: RecordingDestination) => {
    if (cancel.current || !ids.length) return;
    const controller = new AbortController();
    cancel.current = controller;
    try {
      await audioPlaybackStop();
      const result = await retryRecordings(ids, controller.signal, (id, position) =>
        setRetrying({ id, position, total: ids.length }), id => retryRecording(id, destination, queued));
      if (result.failed) onNotify("error", `Saved ${result.saved}. Failed ${result.failed}. ${result.error}`);
      else if (result.remaining) onNotify("info", `Saved ${result.saved}. Kept ${result.remaining} for later.`);
      else onNotify("success", result.saved === 1 ? "Transcript saved to History" : `Saved ${result.saved} transcripts to History`);
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      cancel.current = null;
      setStopping(false);
      setRetrying(undefined);
    }
  };

  const showRecordings = (id?: string) => {
    setMenuOpen(false);
    void openRecordingsFolder(id).catch(err => onNotify("error", String(err)));
  };

  async function transcribeAgain() {
    if (!secondPass || transcribing) return;
    if ("ids" in secondPass) {
      setSecondPass(undefined);
      await runRetries(secondPass.ids, secondPass.queued, secondPass.destination);
      return;
    }
    setTranscribing(true);
    try {
      const { entry, destination } = secondPass;
      const scope = entry.audioPath ? null : (entry.storedOn ?? entry.alsoOn)?.scope ?? null;
      await audioPlaybackStop();
      const result = await retranscribeRecording(entry.id, scope, destination);
      setSecondPass(undefined);
      setSelectedEntry(result);
      onNotify("success", "Saved a new transcript in History.");
    } catch (error) {
      onNotify("error", String(error));
      setSecondPass(undefined);
    } finally {
      setTranscribing(false);
    }
  }

  const meetingAction = async (mtg: MeetingSummary, action: MeetingCardAction) => {
    if (fetching) return;
    try {
      if (action === "notes") return setNotesMeeting(mtg);
      if (action === "delete") return await requestDelete(mtg);
      if (action === "folder") return await openMeetingFolder(mtg.id);
      if (action === "web") {
        await openMeetingDashboard(mtg.id);
        return;
      }
      if (action === "reference" && mtg.ref) {
        await navigator.clipboard.writeText(mtg.ref);
        return onNotify("success", "Reference copied.");
      }
      if (mtg.storedOn) setFetching("Getting meeting from " + mtg.storedOn.host + "…");
      const detail = await openMeeting(mtg);
      if (!detail) return onNotify("warning", "That meeting is no longer available.");
      if (action === "edit") {
        if (detail.status !== "completed" || detail.storedOn || detail.originDeviceId || detail.originDeviceName) {
          return onNotify("warning", "This meeting is no longer available for editing.");
        }
        setEditingMeeting(detail);
      } else if (action === "copy") {
        const text = meetingTranscriptText(detail);
        if (!text) return onNotify("info", "No transcript to copy.");
        await navigator.clipboard.writeText(text);
        onNotify("success", "Transcript copied.");
      } else onOpenMeetingReader(detail);
    } catch (err) {
      const label = action === "reference" || action === "copy" ? "copy to the clipboard"
        : action === "web" ? "open the meeting dashboard" : action === "folder" ? "show the recording folder" : "open meeting";
      onNotify("error", `Could not ${label}. ${String(err)}`);
    } finally {
      setFetching("");
    }
  };

  const handleDeleteMeeting = async (id: string, recordings: boolean) => {
    try {
      if (!await deleteMeeting(id, recordings)) throw new Error("The meeting is no longer available for deletion.");
      setMeetings((prev) => prev.filter((m) => m.id !== id));
      onNotify("info", "Deleted meeting");
    } catch (err) {
      onNotify("error", `Could not delete meeting: ${String(err)}`);
    }
  };

  const remove = (item: HistoryEntry | MeetingSummary, recordings: boolean) => {
    setDeleteRecord(null);
    if (item.storedOn) void deleteHostCopy(item);
    else if ("startedAt" in item) void handleDeleteMeeting(item.id, recordings);
    else void handleDeleteEntry(item, recordings);
  };

  const requestDelete = async (item: HistoryEntry | MeetingSummary) => {
    if (await confirmDeletion(item)) setDeleteRecord(item);
    else remove(item, false);
  };

  const clearFinished = async () => {
    if (clearMeetings === undefined || clearing) return;
    setClearing(true);
    try {
      const {deleted, skipped} = await clearPastMeetings(clearMeetings);
      setClearMeetings(undefined);
      await loadData();
      onNotify(skipped ? "warning" : "info", "Removed " + deleted.length + " past meetings." +
        (skipped ? " Could not remove " + skipped + " meetings." : ""));
    } catch (err) {
      onNotify("error", "Could not clear past meetings. " + String(err));
    } finally {
      setClearing(false);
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
      ? walkthroughs.length
      : mode === "meetings"
        ? filteredMeetings.length
        : history.length;

  const countLabel =
    mode === "walkthroughs"
      ? `${itemCount} ${itemCount === 1 ? "walkthrough" : "walkthroughs"}`
      : mode === "meetings"
        ? itemCount > 100 ? "100+ meetings" : `${itemCount} ${itemCount === 1 ? "meeting" : "meetings"}`
        : itemCount >= 100
          ? "100+ entries"
          : `${itemCount} ${itemCount === 1 ? "entry" : "entries"}`;

  return (
    <>
      <div className={`ow-sidebar-drawer ${open ? "ow-sidebar-drawer--open" : ""}`}>
        {edgeTab}
        <aside
          ref={sidebarRef}
          id="historySidebar"
          className="ow-sidebar"
          aria-label={heading}
          aria-hidden={open ? "false" : "true"}
          inert={!open}
        >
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
                      <button type="button" role="menuitem" className="ow-menu-row" onClick={() => showRecordings()}>
                        <FolderOpen size={13} />
                        <span className="ow-menu-row__label">Open recordings folder</span>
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
                      {(["history", "audio"] as const).map(choice => (
                        <button key={choice} type="button" role="menuitem"
                          className="ow-menu-row ow-menu-row--danger" disabled={clearing || !!retrying}
                          onClick={() => { setMenuOpen(false); setClearChoice(choice); }}>
                          <Trash2 size={13} />
                          <span className="ow-menu-row__label">{choice === "audio" ? "Clear history + recordings" : "Clear history"}</span>
                        </button>
                      ))}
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
                        setArchive(true);
                      }}>
                        <Download size={13} />
                        <span className="ow-menu-row__label">Export past meetings…</span>
                      </button>
                      <button type="button" role="menuitem" className="ow-menu-row" onClick={() => {
                        setMenuOpen(false);
                        void openMeetingFolder().catch(err => onNotify("error", String(err)));
                      }}>
                        <FolderOpen size={13} />
                        <span className="ow-menu-row__label">Open meetings folder</span>
                      </button>
                      {[false, true].map(recordings => (
                        <button key={String(recordings)} type="button" role="menuitem" disabled={clearing}
                          className="ow-menu-row ow-menu-row--danger"
                          onClick={() => { setMenuOpen(false); setClearMeetings(recordings); }}>
                          <Trash2 size={13} />
                          <span className="ow-menu-row__label">{recordings ? "Clear meetings + recordings" : "Clear past meetings"}</span>
                        </button>
                      ))}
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
            {(pending.length > 0 || retrying) && (
              <div className="ow-row ow-row--between ow-row--wrap" role="group" aria-label="Recording retries">
                <strong>Waiting for retry ({pending.length})</strong>
                {retrying ? (
                  <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={stopping}
                    onClick={() => { cancel.current?.abort(); setStopping(true); }}>
                    {stopping ? "Finishing current recording…" : `Cancel ${retrying.position}/${retrying.total}`}
                  </button>
                ) : (
                  <button className="ow-btn ow-btn--primary ow-btn--sm" disabled={!retry.available.length}
                    title="Retry all available recordings on every page with the local speech model"
                    onClick={() => void reviewRetries(retry.available, true)}>Retry all</button>
                )}
                {retry.pages > 1 && (
                  <div className="ow-row" style={{gap: 8}}>
                    <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={!retry.page}
                      onClick={() => setPage(retry.page - 1)}>Previous</button>
                    <span>{retry.page + 1} / {retry.pages}</span>
                    <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={retry.page + 1 === retry.pages}
                      onClick={() => setPage(retry.page + 1)}>Next</button>
                  </div>
                )}
              </div>
            )}
            {history.length === 0 && pending.length === 0 ? (
              loadedModes.history ? (
                <div className="ow-sidebar__empty">
                  {debouncedQuery ? "No matching entries" : "No history yet"}
                </div>
              ) : null
            ) : (
              [...retry.shown, ...history].map((item, index) => {
                const isPlaying = playingId === recordKey(item);
                const notesId = localNotesId(item);
                const version = !item.storedOn && !item.originDeviceId && historyVersion(item);
                const versionAction = version === "ai" ? "Undo AI edit" : "Use AI version";
                return (
                  <article
                    key={recordKey(item)}
                    id="historyItem"
                    className="ow-hist-card"
                    onContextMenu={notesId ? e => { e.preventDefault(); setNotesEntry(item); } : undefined}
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
                      <HistoryCleanupChip entry={item} />
                      {item.appContext && (
                        <span className="ow-chip ow-chip--neutral">{item.appContext}</span>
                      )}
                      {item.source !== "dictation" && (
                        <span className="ow-chip ow-chip--neutral">{item.source === "failed_recording" ? "Saved audio" : item.source}</span>
                      )}
                      {item.agentBadge && notesId
                        ? <AgentNoteBadge badge={item.agentBadge} onOpen={() => setNotesEntry(item)} />
                        : item.annotations && (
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
                        {notesId && !item.agentBadge && <button type="button" className="ow-hist-card__action-ghost"
                          title="Agent Notes" aria-label="Agent Notes"
                          onClick={() => setNotesEntry(item)}>
                          <StickyNote size={13} />
                        </button>}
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
                        {item.source !== "failed_recording" && <button
                          type="button"
                          className="ow-hist-card__action-ghost"
                          title="Copy text"
                          onClick={() => void handleCopy(item.text)}
                        >
                          <Copy size={12} />
                        </button>}
                        {item.audioPath && item.source === "failed_recording" && !item.originDeviceId && !item.storedOn && (
                          <button
                            type="button"
                            className="ow-hist-card__retranscribe"
                            disabled={!!retrying}
                            onClick={() => void reviewRetries([item.id], false)}
                          >
                            {retrying?.id === item.id ? "Transcribing…" : "Retry transcription"}
                          </button>
                        )}
                      </div>
                    </div>
                    {isPlaying && !playingInDialog && playback &&
                      <HistoryPlaybackLine initial={playback.initial} onEnd={clearPlayback} />}
                    {index < retry.shown.length && (
                      <div className="ow-row ow-row--between" onClick={event => event.stopPropagation()}>
                        <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={!!retrying}
                          title="Exclude this recording from Retry all and keep the audio for manual retry"
                          onClick={() => void keepFailedRecording(item.id).then(kept =>
                            onNotify(kept ? "success" : "warning", kept ? "Kept in History for manual retry." : "Recording no longer queued.")
                          ).catch(err => onNotify("error", String(err)))}>Keep</button>
                        <button className="ow-btn ow-btn--danger ow-btn--sm" disabled={!!retrying}
                          onClick={() => { setDeleteRecord(item); }}>Discard</button>
                      </div>
                    )}
                  </article>
                );
              })
            )}
          </>
        )}

        {/* WALKTHROUGHS PAGE */}
        {mode === "walkthroughs" && (
          <>
            {walkthroughs.length === 0 ? (
              loadedModes.walkthroughs ? (
                <div className="ow-sidebar__empty">
                  {debouncedQuery ? "No matching walkthroughs" : "No walkthroughs yet"}
                </div>
              ) : null
            ) : (
              walkthroughs.map(wt => <WalkthroughSidebarCard key={wt.id} item={wt}
                onNotesChanged={() => void loadData()}
                date={formatEntryTimestamp(wt.createdAt)} onOpen={onOpenWalkthroughLibrary} onNotify={onNotify} />)
            )}
          </>
        )}

        {/* PAST MEETINGS PAGE */}
        {mode === "meetings" && <>
          {meetingsError && <div className="ow-sidebar__empty" role="alert">
            Past meetings could not be loaded. {meetingsError}
            <button className="ow-btn ow-btn--neutral" onClick={() => void loadData()}>Retry</button>
          </div>}
          {meetingsLoading && <div role="status" className="ow-paired-notice">Loading past meetings…</div>}
          {!meetingsLoading && !meetingsError && !filteredMeetings.length &&
            <div className="ow-sidebar__empty">{debouncedQuery ? "No matching meetings" : "No past meetings yet"}</div>}
          {filteredMeetings.slice(0, 100).map(item =>
            <MeetingSidebarCard key={recordKey(item)} item={item} date={formatMeetingDate(item.startedAt)} onAction={meetingAction} />)}
          {filteredMeetings.length > 100 && <div className="ow-sidebar__empty">
            Showing the first 100 meetings. Refine your search to find older meetings.
          </div>}
        </>}
      </div>
        </aside>
      </div>

      {/* Modals stay outside the transformed drawer so fixed positioning covers the full window. */}
      {editingMeeting && <MeetingReaderEditor meeting={editingMeeting} mode="edit"
        onClose={() => setEditingMeeting(null)}
        onSaved={() => { setEditingMeeting(null); void loadData(); onNotify("success", "Meeting saved."); }} />}

      {archive && <MeetingArchive onClose={() => setArchive(false)} />}
      {notesMeeting && <AgentNotesDialog kind="meeting" id={notesMeeting.id}
        title={[notesMeeting.ref, notesMeeting.title].filter(Boolean).join(" · ")}
        onClose={() => setNotesMeeting(null)} />}
      {notesEntry && <AgentNotesDialog kind="transcription" id={notesEntry.id}
        title={[notesEntry.ref, notesEntry.title || formatEntryTimestamp(notesEntry.createdAt)].filter(Boolean).join(" · ")}
        onClose={() => setNotesEntry(null)} />}
      {/* HistoryEntryDialog viewer modal (1:1 history_entry_dialog/dictation) */}
      <Modal
        open={selectedEntry !== null && !deleteRecord && !exportOpen && !notesEntry}
        wide
        title={selectedEntry ? formatEntryTimestamp(selectedEntry.createdAt) : ""}
        onClose={closeEntry}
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
                    Copy original
                  </button>
                )}
                <button
                  type="button"
                  className="ow-btn ow-btn--neutral"
                  onClick={() => {
                    onOpenTranscriptViewer(
                      selectedEntry.title || formatEntryTimestamp(selectedEntry.createdAt),
                      shownText,
                      shownVersion === "ai" ? selectedEntry.rawText : null,
                      localNotesId(selectedEntry)
                    );
                    closeEntry();
                  }}
                >
                  Expand
                </button>
              </div>
              <div className="ow-row" style={{ gap: "8px" }}>
                <button
                  type="button"
                  className="ow-btn ow-btn--danger-outline"
                  disabled={!!retrying}
                  onClick={() => { void requestDelete(selectedEntry); }}
                >
                  Delete
                </button>
                <button
                  type="button"
                  className="ow-btn ow-btn--neutral"
                  onClick={closeEntry}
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
              <HistoryCleanupChip entry={selectedEntry} />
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
                <HistoryRecordingDetails entry={selectedEntry} />
                <dt>Words</dt>
                <dd>{selectedEntry.wordCount.toLocaleString()}</dd>
                <dt>Source</dt>
                <dd>{selectedEntry.sourceName || selectedEntry.source}</dd>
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
              <div className="ow-row ow-row--wrap" style={{gap: 8}}>
                {localNotesId(selectedEntry) && <button className="ow-btn ow-btn--neutral ow-btn--sm"
                  aria-label="Agent Notes" onClick={() => setNotesEntry(selectedEntry)}>
                  <StickyNote size={13}/> {(selectedEntry.annotations || selectedEntry.agentBadge) && "✦ "}Agent Notes
                </button>}
                <button className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => void handleExportHistory(selectedEntry)}>
                  <Download size={13}/> Export…
                </button>
                {selectedEntry.audioPath && !selectedEntry.storedOn && (
                  <button className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => showRecordings(selectedEntry.id)}>
                    <FolderOpen size={13}/> Show in folder
                  </button>
                )}
                {selectedEntry.source !== "failed_recording" &&
                  (selectedEntry.audioPath || selectedEntry.storedOn?.hasAudio || selectedEntry.alsoOn?.hasAudio) &&
                  <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={!!retrying || transcribing}
                    onClick={() => void recordingDestination().then(destination =>
                      setSecondPass({ entry: selectedEntry, destination })
                    ).catch(error => onNotify("error", String(error)))}>Transcribe again…</button>}
              </div>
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
                    {playingInDialog ? <Square size={12} /> : <Play size={12} />}
                    <span>{fetching || (playingInDialog ? "Stop" : "Play")}</span>
                  </button>
                  {playingInDialog && playback &&
                    <HistoryPlaybackLine initial={playback.initial} onEnd={clearPlayback} />}
                </div>
              )}
            </div>
          </div>
        )}
      </Modal>
      {exportOpen && <ExportModal open selectedEntry={selectedEntry}
        onClose={() => setExportOpen(false)} onNotify={text => onNotify("info", text)} />}
      {secondPass && <Modal open title={"ids" in secondPass ? "Retry transcription?" : "Transcribe again?"}
        onClose={() => { if (!transcribing) setSecondPass(undefined); }}
        footer={<>
          <button className="ow-btn ow-btn--neutral" disabled={transcribing} autoFocus
            onClick={() => setSecondPass(undefined)}>Cancel</button>
          <button className="ow-btn ow-btn--primary" disabled={transcribing} onClick={() => void transcribeAgain()}>
            {transcribing ? "Transcribing…" : "ids" in secondPass ? "Retry" : "Transcribe again"}
          </button>
        </>}>
        {"ids" in secondPass
          ? <p>{secondPass.ids.length === 1 ? "Retry one saved recording." : `Retry ${secondPass.ids.length} saved recordings.`} Each successful transcript updates its entry in History.</p>
          : <p>The original will stay in History. This creates a new transcript.</p>}
        <p>{secondPass.destination.backend === "remote"
          ? "Audio will be sent to " + (secondPass.destination.host || "your paired computer") + "."
          : secondPass.destination.backend === "openai_api"
            ? secondPass.destination.speechDestination + " Using " + secondPass.destination.model + "."
            : "Audio will be transcribed locally with " + secondPass.destination.model + "."}</p>
        {secondPass.destination.cleanupProvider && <p>Text will be sent to {secondPass.destination.cleanupProvider}
          {secondPass.destination.cleanupModel ? " · " + secondPass.destination.cleanupModel : ""} for cleanup.</p>}
      </Modal>}
      <Modal open={!!clearChoice}
        title={clearChoice === "audio" ? "Clear History and recordings?" : "Clear History?"}
        onClose={() => { if (!clearing) setClearChoice(undefined); }}
        footer={<>
          <button type="button" autoFocus className="ow-btn ow-btn--neutral" disabled={clearing}
            onClick={() => setClearChoice(undefined)}>Cancel</button>
          <button type="button" className="ow-btn ow-btn--danger" disabled={clearing}
            onClick={() => void handleClearHistory()}>{clearing ? "Clearing…" :
              clearChoice === "audio" ? "Clear history + recordings" : "Clear history"}</button>
        </>}>
        <p>This permanently deletes all local History entries, including entries outside the current search.
          Copies on other computers and entries kept for them stay in place.</p>
        <p>{clearChoice === "audio"
          ? "RustyWhisper recordings in the current recordings folder will also be deleted, including kept and pending retries."
          : "Saved recordings stay on disk. You’ll lose the retry queue and its protection from storage limits."}</p>
      </Modal>
      <Modal open={clearMeetings !== undefined}
        title={clearMeetings ? "Clear past meetings and recordings?" : "Clear past meetings?"}
        onClose={() => { if (!clearing) setClearMeetings(undefined); }}
        footer={<div className="ow-row" style={{ gap: 8 }}>
          <button type="button" className="ow-btn ow-btn--neutral" autoFocus disabled={clearing}
            onClick={() => setClearMeetings(undefined)}>Cancel</button>
          <button type="button" className="ow-btn ow-btn--danger" disabled={clearing}
            onClick={() => void clearFinished()}>{clearing ? "Clearing…" : "Clear past meetings"}</button>
        </div>}>
        <p>Delete all finished meetings on this computer, including meetings outside the current search?
          Live and interrupted meetings, paired copies and records held for other computers stay in place.</p>
        <p>{clearMeetings ? "Saved recordings and captures will also be deleted, including recordings kept after earlier deletions. This cannot be undone."
          : "Saved recordings and captures stay on disk. This cannot be undone."}</p>
      </Modal>
      {deleteRecord && <DeleteRecordDialog item={deleteRecord} onCancel={() => setDeleteRecord(null)}
        onWarning={text => onNotify("warning", text)} onDelete={audio => remove(deleteRecord, audio)} />}
    </>
  );
}
