import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  Download,
  Edit3,
  ExternalLink,
  FolderOpen,
  Headphones,
  MessageSquareText,
  Mic,
  Pause,
  Play,
  Plus,
  RotateCcw,
  Send,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import { AudioLevelMeter, Modal, SegmentedControl, StatusBanner, Switch } from "../components";
import {
  askMeetingQuestion,
  playPairedRecord,
  playMeetingAudio,
  audioPlaybackState,
  audioPlaybackSeek,
  audioPlaybackStop,
  deleteMeeting,
  exportMeeting,
  getMeetingDetail,
  getServerStatuses,
  setServerEnabled,
  isTauriRuntime,
  listAudioDevices,
  listMeetings,
  listRecoverableMeetings,
  openMeetingDashboard,
  openMeetingFolder,
  onDashboardAccessChanged,
  pauseMeeting,
  rerunMeetingStep,
  resolveRecoverableMeeting,
  resumeMeeting,
  setMeetingInsightsEnabled,
  startMeeting,
  stopMeeting,
  subscribeEvent,
  updateMeeting,
  type AppSettings,
  type AudioDevice,
  type MeetingCaptionsEvent,
  type MeetingCaptureEvent,
  type MeetingDashboardLinks,
  type MeetingDetail,
  type MeetingExportFormat,
  type MeetingQuestionAnswer,
  type MeetingRerunStep,
  type MeetingSummary,
  type RecoverableMeeting,
} from "../lib/ipc";
import { locationLabel, mergeCopies, openMeeting, recordKey, removePairedCopy, usePairedRecords } from "../lib/pairedRecords";
import { MeetingScreenshots } from "../components/MeetingScreenshots";
import { MeetingSetup } from "./MeetingSetup";
import { MeetingLine } from "../components/MeetingLine";
import { MeetingAgentCard } from "../components/MeetingAgentCard";
import { FinishingMeeting, MeetingSteps, useMeetingFinish } from "./MeetingFinalization";
import { formatBytes, formatDurationSec, meetingNotesText, meetingProcessingFailed, meetingStatusLabel } from "../lib/format";
import { useStudioScroll } from "./useStudioScroll";
import "./tabs.css";

// Meters update up to 60 times a second. Repaint transcript rows only
// when a saved turn changes, independently of live draft captions.
const SavedTurns = memo(function SavedTurns({ segments }: { segments: MeetingDetail["segments"] }) {
  return segments.map((seg) => (
    <div key={seg.id} className="ow-mtg-segment">
      <div className="ow-mtg-segment-head">
        <strong style={{ color: seg.speakerColor || "var(--ow-accent-soft)" }}>
          {seg.speaker}
        </strong>
        <span className="ow-mono ow-muted">{formatDurationSec(seg.startSec)}</span>
      </div>
      <div style={{ fontSize: "0.9rem" }}>{seg.text}</div>
    </div>
  ));
});

const LiveTranscript = memo(function LiveTranscript({ detail, drafts, paused }: {
  detail: MeetingDetail | null;
  drafts: MeetingCaptionsEvent["captions"] | undefined;
  paused: boolean;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  useEffect(() => {
    const el = panel.current;
    if (el && follow.current) el.scrollTop = el.scrollHeight;
  }, [detail?.segments, drafts]);
  return (
    <div className="ow-mtg-segments" ref={panel} onScroll={({ currentTarget: el }) => {
      follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
    }}>
      {detail?.segments.length ? <SavedTurns segments={detail.segments} /> : !drafts?.length && (
        <div className="ow-muted" style={{ padding: "16px 4px", fontSize: "0.88rem" }}>
          {paused ? "Recording paused" : "Listening… The transcript will appear as people speak."}
        </div>
      )}
      {drafts?.map(c => (
        <div className="ow-mtg-segment ow-mtg-caption" key={c.channel} aria-live="polite">
          <div className="ow-mtg-segment-head">
            <strong>{c.channel === "mic" ? "Me" : "Others"}</strong>
            <span className="ow-muted">Live caption</span>
          </div>
          <div>{c.text}</div>
        </div>
      ))}
    </div>
  );
});

export interface MeetingModeTabProps {
  settings: AppSettings;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onOpenSettings: (destination?: string) => void;
  onOpenMeetingReader: (meeting: MeetingDetail) => void;
  onNotify: (kind: "info" | "success" | "warning" | "error", message: string) => void;
  pendingMeeting: MeetingDetail | null;
  setupRequested: boolean;
  onSetupShown: () => void;
  onMeetingShown: () => void;
  onMeetingsChanged?: () => void;
}

type BrowserPreviewConsent =
  | { kind: "start" }
  | { kind: "mid_meeting_insights"; meetingId: string }
  | { kind: "rerun_insights"; meetingId: string }
  | { kind: "openai_speakers"; meetingId: string };

function formatClockMmSs(totalSec: number): string {
  const sec = Math.max(0, Math.floor(totalSec));
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  if (h > 0) {
    return `${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function formatMeetingDateLine(iso: string, durationSec?: number): string {
  const d = new Date(iso);
  const dateStr = d.toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
    year: "numeric",
  });
  const timeStr = d.toLocaleTimeString(undefined, {
    hour: "2-digit",
    minute: "2-digit",
  });
  if (durationSec === undefined) return `${dateStr} · ${timeStr}`;
  const mins = Math.max(1, Math.round(durationSec / 60));
  const durStr = durationSec < 60 ? `${Math.max(1, durationSec)} sec` : `${mins} min`;
  return `${dateStr} · ${timeStr} · ${durStr}`;
}

// Only the transport needs to render when the position changes.
function MeetingPlaybackPosition({ onEnded, onNotify }: {
  onEnded: () => void;
  onNotify: MeetingModeTabProps["onNotify"];
}) {
  const [position, setPosition] = useState({ positionMs: 0, durationMs: 0 });
  const [seeking, setSeeking] = useState<number | null>(null);

  useEffect(() => {
    let disposed = false;
    let timer = 0;
    const refresh = async () => {
      try {
        const state = await audioPlaybackState();
        if (disposed) return;
        if (!state.playing) {
          onEnded();
          return;
        }
        setPosition(state);
        timer = window.setTimeout(refresh, 200);
      } catch {
        if (!disposed) onEnded();
      }
    };
    void refresh();
    return () => { disposed = true; window.clearTimeout(timer); };
  }, [onEnded]);

  const seekRecording = async (ms: number) => {
    try {
      const result = await audioPlaybackSeek(ms);
      setPosition((prev) => ({ ...prev, positionMs: result.positionMs }));
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setSeeking(null);
    }
  };

  if (!position.durationMs) return null;
  return (
    <>
      <input type="range" aria-label="Meeting playback position"
        min={0} max={position.durationMs} step={1}
        value={seeking ?? position.positionMs}
        aria-valuetext={formatDurationSec((seeking ?? position.positionMs) / 1000)}
        onKeyDown={(e) => {
          const direction = e.key === "ArrowLeft" || e.key === "ArrowDown" ? -1
            : e.key === "ArrowRight" || e.key === "ArrowUp" ? 1 : 0;
          if (direction === 0) return;
          e.preventDefault();
          const ms = e.currentTarget.valueAsNumber + direction * 5000;
          setSeeking(Math.min(position.durationMs, Math.max(0, ms)));
        }}
        onChange={(e) => setSeeking(e.currentTarget.valueAsNumber)}
        onPointerUp={(e) => void seekRecording(e.currentTarget.valueAsNumber)}
        onPointerCancel={() => setSeeking(null)}
        onKeyUp={(e) => { if (seeking !== null) void seekRecording(e.currentTarget.valueAsNumber); }}
        onBlur={() => setSeeking(null)}
      />
      <span>{formatDurationSec((seeking ?? position.positionMs) / 1000)} / {formatDurationSec(position.durationMs / 1000)}</span>
    </>
  );
}

export function MeetingModeTab({
  settings,
  onUpdateSettings,
  onOpenSettings,
  onOpenMeetingReader,
  onNotify,
  onMeetingsChanged,
  pendingMeeting,
  setupRequested,
  onSetupShown,
  onMeetingShown,
}: MeetingModeTabProps) {
  const [localMeetings, setMeetings] = useState<MeetingSummary[]>([]);
  const paired = usePairedRecords("meeting", 100);
  const meetings = useMemo(() => mergeCopies(localMeetings, paired.list?.meetings ?? [], paired.list), [localMeetings, paired.list]);
  const [getting, setGetting] = useState("");
  const [playingCopy, setPlayingCopy] = useState<string | null>(null);
  const [devices, setDevices] = useState<AudioDevice[]>([]);
  const [captureSystemAudio, setCaptureSystemAudio] = useState(true);
  const [setup, setSetup] = useState<"review" | "start" | "shortcut" | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [introClosed, setIntroClosed] = useState(false);
  const dismissIntro = () => {
    setIntroClosed(true);
    void onUpdateSettings({ meetingModeIntroSeen: true });
  };

  // Per-meeting AI insights toggle MUST start OFF (false) on every session (a04 / a31)
  const [noteTaker, setNoteTaker] = useState<"none" | "builtin" | "own">("none");
  const wantInsights = noteTaker === "builtin";
  const [sharing, setSharing] = useState<boolean | null>(null);
  const [changingAccess, setChangingAccess] = useState(false);
  const [starting, setStarting] = useState(false);

  // Idle title & collapsible brief drawer
  const [briefOpen, setBriefOpen] = useState(false);
  const [newTitle, setNewTitle] = useState("");
  const [meetingBrief, setMeetingBrief] = useState("");

  // Live / Paused session state
  const { run, begin, leave, restore, finish, current } = useMeetingFinish();
  const endingHere = useRef(new Set<string>());
  const listRevision = useRef(0);
  const [liveMeetingId, setLiveMeetingId] = useState<string | null>(null);
  const [livePaused, setLivePaused] = useState(false);
  const [liveInsightsOn, setLiveInsightsOn] = useState(false);
  const [liveSeconds, setLiveSeconds] = useState(0);
  const [liveTitleDraft, setLiveTitleDraft] = useState<{ id: string; value: string } | null>(null);
  const [liveDetail, setLiveDetail] = useState<MeetingDetail | null>(null);
  const liveTitleInput = liveTitleDraft?.id === liveMeetingId ? liveTitleDraft.value
    : liveDetail?.id === liveMeetingId ? liveDetail.title : "";
  const savingTitle = useRef<Promise<void> | null>(null);
  const audioOnly = liveDetail?.id === liveMeetingId && liveDetail.engineLabel === "Audio only";
  const [captions, setCaptions] = useState<MeetingCaptionsEvent | null>(null);
  const [captureEvent, setCaptureEvent] = useState<MeetingCaptureEvent | null>(null);
  const capture = captureEvent?.meetingId === liveMeetingId ? captureEvent.capture
    : liveDetail?.id === liveMeetingId ? liveDetail.capture : undefined;
  const captionSession = useRef<string | null>(null);
  captionSession.current = livePaused ? null : liveMeetingId;
  const [liveWorkspaceTab, setLiveWorkspaceTab] = useState<"transcript" | "notes" | "ask">(
    "transcript"
  );
  const [liveNoteDraft, setLiveNoteDraft] = useState("");
  const [savingNote, setSavingNote] = useState(false);
  useEffect(() => { setLiveNoteDraft(""); }, [liveMeetingId]);
  const [micLevel, setMicLevel] = useState(0);
  const [loopbackLevel, setLoopbackLevel] = useState(0);
  const hasLiveMeterRef = useRef(false);

  // Dashboard links
  const [dashboardLinks, setDashboardLinks] = useState<MeetingDashboardLinks | null>(null);
  const [openingDashboard, setOpeningDashboard] = useState(false);

  useEffect(() => {
    let active = true;
    const unsubscribe = onDashboardAccessChanged((running) => {
      // A user action supersedes an older status request.
      active = false;
      setSharing(running);
      if (!running) setDashboardLinks(null);
    });
    void getServerStatuses().then(({ meetingDashboard }) => {
      if (!active) return;
      setSharing(meetingDashboard.running);
      if (!meetingDashboard.running) setDashboardLinks(null);
    }).catch((err) => {
      if (active) onNotify("error", `Could not check dashboard access: ${String(err)}`);
    });
    return () => { active = false; unsubscribe(); };
  }, [onNotify, settings.meetingDashboardBind, settings.meetingDashboardPort]);

  const changeAccess = async (enabled: boolean) => {
    if (changingAccess || sharing === enabled) return;
    setChangingAccess(true);
    try {
      const result = await setServerEnabled("meeting_dashboard", enabled);
      setSharing(result.running);
      setDashboardLinks(null);
    } catch (err) {
      onNotify("error", `Could not change dashboard access: ${String(err)}`);
    } finally {
      setChangingAccess(false);
    }
  };

  // Result / Completed meeting view
  const [resultDetail, setResultDetail] = useState<MeetingDetail | null>(null);
  const speakers = useMemo(
    () => [...new Set(resultDetail?.segments.map((segment) => segment.speaker))],
    [resultDetail?.segments],
  );
  const endPlayback = useCallback(() => setPlayingCopy(null), []);
  const audioKey = resultDetail && recordKey(resultDetail);
  const playable = resultDetail?.storedOn ? resultDetail.storedOn.hasAudio
    : resultDetail?.hasAudio ?? Boolean(resultDetail?.audioPath);
  const playingMeeting = playingCopy !== null && playingCopy === audioKey;
  useEffect(() => {
    if (!playingCopy) return;
    if (playingCopy !== audioKey) {
      void audioPlaybackStop().catch(() => {});
      setPlayingCopy(null);
      return;
    }
  }, [playingCopy, audioKey]);

  const readOnly = Boolean(resultDetail?.originDeviceName || resultDetail?.storedOn);
  const [resultTab, setResultTab] = useState<"transcript" | "notes" | "insights" | "ask">(
    "transcript"
  );
  const [editingTitle, setEditingTitle] = useState(false);
  const [titleDraft, setTitleDraft] = useState("");
  const [editingNotes, setEditingNotes] = useState(false);
  const [notesDraft, setNotesDraft] = useState("");
  const [renamingSpeaker, setRenamingSpeaker] = useState<string | null>(null);
  const [speakerRenameDraft, setSpeakerRenameDraft] = useState("");
  const [rerunBusy, setRerunBusy] = useState<MeetingRerunStep | null>(null);
  const [questionDraft, setQuestionDraft] = useState("");
  const [askingQuestion, setAskingQuestion] = useState(false);
  const [qaResult, setQaResult] = useState<MeetingQuestionAnswer | null>(null);
  const [deleteConfirmId, setDeleteConfirmId] = useState<string | null>(null);

  // Interrupted meeting recovery
  const [recoverableMeetings, setRecoverableMeetings] = useState<RecoverableMeeting[]>([]);
  const [recoveryModalOpen, setRecoveryModalOpen] = useState(false);
  const [resolvingRecoveryId, setResolvingRecoveryId] = useState<string | null>(null);

  // Browser-preview-only consent modal (Tauri desktop runtime delegates to Rust ConsentPromptModal!)
  const [previewConsent, setPreviewConsent] = useState<BrowserPreviewConsent | null>(null);
  const cancelConsentRef = useRef<HTMLButtonElement | null>(null);

  const destinationProvider = settings.meetingLlmProvider || settings.cleanupProvider || "Local LLM";
  const destinationModel = settings.meetingLlmModel || settings.cleanupModel || "default";
  const destinationSummary = `${destinationProvider} · ${destinationModel}`;

  const showReview = useCallback((detail: MeetingDetail) => {
    setResultDetail(detail);
    setDeleteConfirmId(null);
    setTitleDraft(detail.title);
    setNotesDraft(detail.notesMarkdown ?? "");
    setEditingTitle(false);
    setEditingNotes(false);
    setRenamingSpeaker(null);
    setQaResult(null);
    setResultTab("transcript");
  }, []);

  const loadMeetings = useCallback(async () => {
    const revision = ++listRevision.current;
    try {
      const list = await listMeetings();
      if (revision !== listRevision.current) return;
      restore(list);
      setMeetings(list);
      const live = list.find((m) => m.status === "live" || m.status === "paused");
      setLiveMeetingId(live?.id ?? null);
      setLoaded(true);
      setLivePaused(live?.status === "paused");
      setLiveInsightsOn(Boolean(live?.hasInsights));
      if (live) {
        if (current.current && current.current.id !== live.id) leave();
        setLiveSeconds((seconds) => Math.max(seconds, live.durationSec));
        const d = await getMeetingDetail(live.id).catch(() => null);
        if (d && revision === listRevision.current) {
          setLiveDetail(d);
        }
      } else {
        setLiveDetail(null);
      }
    } catch (err) {
      onNotify("error", `Could not load meetings: ${String(err)}`);
    }
  }, [onNotify, restore, current, leave]);

  useEffect(() => {
    void loadMeetings();
    void listAudioDevices()
      .then((devs) => {
        setDevices(devs);
      })
      .catch(() => {});
    void listRecoverableMeetings()
      .then((rec) => {
        setRecoverableMeetings(rec);
        if (rec.length > 0) setRecoveryModalOpen(true);
      })
      .catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Subscriptions: meeting:updated, meeting:recoverable, audio:level
  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];
    void Promise.all([
      subscribeEvent("remote:status_changed", (status) => {
        if (!active || status.pairedHostName) return;
        setResultDetail(prev => prev?.storedOn ? null : prev);
        setDeleteConfirmId(null);
      }),
      subscribeEvent("audio:playback", ({ playing }) => {
        if (active && !playing) setPlayingCopy(null);
      }),
      subscribeEvent("meeting:capture", (event) => {
        if (active && event.meetingId === captionSession.current) setCaptureEvent(event);
      }),
      subscribeEvent("meeting:notes-status", ({ meetingId, message }) => {
        if (active) setLiveDetail((detail) =>
          detail?.id === meetingId ? { ...detail, noteTakerMessage: message ?? undefined } : detail
        );
      }),
      subscribeEvent("meeting:captions", (event) => {
        if (active && event.meetingId === captionSession.current) setCaptions(event);
      }),
      subscribeEvent("meeting:updated", (ev) => {
        if (!active) return;
        void loadMeetings();
        if (ev.status === "processing" && current.current?.id === ev.meetingId) {
          begin(ev.meetingId, "", ev.backgroundAvailable);
        }
        if ((ev.status === "completed" || ev.status === "needs_recovery" || ev.deleted)
            && !endingHere.current.has(ev.meetingId)) {
          if (finish(ev.meetingId) && ev.status === "completed" && !ev.deleted) {
            void getMeetingDetail(ev.meetingId).then(d => {
              if (active && d && !current.current) showReview(d);
            }).catch(() => {});
          }
        }
        if (ev.meetingId && resultDetail?.id === ev.meetingId && !resultDetail.storedOn) {
          if (ev.deleted) {
            setResultDetail(null);
            setDeleteConfirmId(null);
            return;
          }
          void getMeetingDetail(ev.meetingId).then((d) => {
            if (active) setResultDetail((prev) => prev?.id === ev.meetingId && !prev.storedOn ? d : prev);
          }).catch(() => {});
        }
      }),
      subscribeEvent("meeting:recoverable", (ev) => {
        if (!active) return;
        const list = ev.meetings ?? [];
        setRecoverableMeetings(list);
        if (list.length > 0) setRecoveryModalOpen(true);
      }),
      subscribeEvent("audio:level", (ev) => {
        if (!active) return;
        const clamped = Math.max(0, Math.min(1, ev.level));
        hasLiveMeterRef.current = true;
        if (ev.source === "loopback") {
          setLoopbackLevel(clamped);
        } else if (ev.source !== "mic_test") {
          setMicLevel(clamped);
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
  }, [loadMeetings, resultDetail?.id, begin, current, finish, showReview]);

  // Live timer + fallback meters in browser preview
  useEffect(() => {
    if (!liveMeetingId || livePaused) {
      setCaptureEvent(null);
      setCaptions(null);
      if (!liveMeetingId) {
        setLiveSeconds(0);
        setMicLevel(0);
        setLoopbackLevel(0);
        hasLiveMeterRef.current = false;
      }
      return;
    }
    const secTimer = window.setInterval(() => {
      setLiveSeconds((s) => s + 1);
    }, 1000);
    if (isTauriRuntime()) return () => window.clearInterval(secTimer);
    const meterTimer = window.setInterval(() => {
      if (!hasLiveMeterRef.current) {
        const now = Date.now();
        setMicLevel(Math.min(0.92, 0.25 + Math.abs(Math.sin(now / 260)) * 0.42 + Math.random() * 0.16));
        if (captureSystemAudio) {
          setLoopbackLevel(
            Math.min(0.88, 0.18 + Math.abs(Math.cos(now / 340)) * 0.36 + Math.random() * 0.15)
          );
        } else {
          setLoopbackLevel(0);
        }
      }
    }, 130);
    return () => {
      window.clearInterval(secTimer);
      window.clearInterval(meterTimer);
    };
  }, [liveMeetingId, livePaused, captureSystemAudio]);

  // Default focus to Cancel for OpenAI speaker pass in browser preview (a31-speaker-pass-explicit)
  useEffect(() => {
    if (previewConsent?.kind !== "openai_speakers") return;
    const raf = window.requestAnimationFrame(() => cancelConsentRef.current?.focus());
    return () => window.cancelAnimationFrame(raf);
  }, [previewConsent]);

  useEffect(() => {
    if (pendingMeeting) {
      showReview(pendingMeeting);
      onMeetingShown();
    }
  }, [pendingMeeting, onMeetingShown, showReview]);

  const handleOpenRecentMeeting = async (item: MeetingSummary) => {
    if (getting) return;
    if (!item.storedOn && item.status === "processing") {
      begin(item.id, item.title, item.backgroundAvailable);
      return;
    }
    if (item.status === "needs_recovery" && recoverableMeetings.some((m) => m.id === item.id)) {
      setRecoveryModalOpen(true);
      return;
    }
    try {
      if (item.storedOn) setGetting("Getting meeting from " + item.storedOn.host + "…");
      const detail = await openMeeting(item);
      if (!detail) {
        onNotify("warning", "Meeting could not be loaded");
        return;
      }
      showReview(detail);
    } catch (err) {
      onNotify("error", `Could not open meeting: ${String(err)}`);
    } finally {
      setGetting("");
    }
  };

  const toggleMeetingAudio = async (detail: MeetingDetail) => {
    if (getting) return;
    try {
      const key = recordKey(detail);
      if (playingCopy === key) {
        await audioPlaybackStop();
        setPlayingCopy(null);
      } else {
        setGetting("Getting audio…");
        const playing = detail.storedOn
          ? await playPairedRecord(detail.storedOn.scope, "meeting", detail.id)
          : await playMeetingAudio(detail.id);
        setPlayingCopy(playing ? key : null);
      }
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setGetting("");
    }
  };

  // Start Meeting (Tauri delegates to Rust ConsentPromptModal; browser preview shows local fallback)
  useEffect(() => {
    if (!setupRequested || !loaded) return;
    if (!liveMeetingId && !run && !setup) setSetup("shortcut");
    onSetupShown();
  }, [setupRequested, loaded, liveMeetingId, run, setup, onSetupShown]);

  const handleStartClick = () => {
    if (!settings.meetingSetupComplete) { setSetup("start"); return; }
    startWithConsent();
  };

  const startWithConsent = () => {
    if (wantInsights && !isTauriRuntime()) {
      setPreviewConsent({ kind: "start" });
      return;
    }
    void executeStartMeeting(wantInsights);
  };

  const executeStartMeeting = async (approvedInsights: boolean, captureOnly = false, shortcut = false) => {
    setPreviewConsent(null);
    if (current.current && !current.current.backgroundAvailable) return;
    if (current.current) leave();
    setStarting(true);
    const brief = meetingBrief.trim();
    try {
      let created = await startMeeting(
        shortcut ? "Live Meeting" : newTitle.trim() || "Team Meeting",
        approvedInsights,
        captureSystemAudio,
        !captureOnly && !shortcut && noteTaker === "own",
        captureOnly
      );
      if (captureOnly) onNotify("info", "Recording audio only. Recover this meeting to transcribe it after installing the speech files.");
      if (brief && !shortcut) {
        const updated = await updateMeeting(created.id, { meetingBrief: brief }).catch(err => {
          onNotify("warning", `Recording started but the brief could not be saved: ${String(err)}`);
          return null;
        });
        if (updated) created = updated;
      }
      setLiveMeetingId(created.id);
      setLivePaused(false);
      setLiveInsightsOn(Boolean(created.hasInsights));
      setLiveDetail(created);
      setLiveTitleDraft(null);
      setLiveSeconds(0);
      setResultDetail(null);
      setDashboardLinks(null);
      setNewTitle("");
      setMeetingBrief("");
      // Reset next-meeting toggle to OFF so subsequent sessions stay opt-in
      setNoteTaker("none");
      await loadMeetings();
      onMeetingsChanged?.();
    } catch (err) {
      onNotify("error", `Could not start meeting: ${String(err)}`);
    } finally {
      setStarting(false);
    }
  };

  const handleTogglePause = async () => {
    if (!liveMeetingId) return;
    try {
      const updated = livePaused
        ? await resumeMeeting(liveMeetingId)
        : await pauseMeeting(liveMeetingId);
      setLivePaused(!livePaused);
      if (updated) setLiveDetail(updated);
      await loadMeetings();
    } catch (err) {
      onNotify("error", `Could not update pause state: ${String(err)}`);
    }
  };

  const saveLiveTitle = async () => {
    const draft = liveTitleDraft;
    if (!draft || draft.id !== liveMeetingId) return;
    const title = draft.value.trim();
    if (!title || title === liveDetail?.title) {
      setLiveTitleDraft(null);
      return;
    }
    try {
      const updated = await updateMeeting(draft.id, { title });
      if (!updated) throw new Error("Meeting not found.");
      setLiveDetail(prev => prev?.id === draft.id ? { ...prev, title: updated.title } : prev);
      setLiveTitleDraft(prev => prev === draft ? null : prev);
    } catch (err) {
      onNotify("error", `Could not save meeting title: ${String(err)}`);
    }
  };

  const handleEndMeeting = async () => {
    const id = liveMeetingId;
    if (!id || endingHere.current.has(id)) return;
    endingHere.current.add(id);
    begin(id, liveTitleInput.trim() || liveDetail?.title || "Meeting");
    try {
      await (savingTitle.current ?? saveLiveTitle());
      const finished = await stopMeeting(id);
      if (finish(id)) {
        setLiveMeetingId(prev => prev === id ? null : prev);
        if (finished?.status === "completed") showReview(finished);
      }
      if (finished && meetingProcessingFailed(finished)) {
        onNotify("warning", "Meeting saved. Some processing steps failed. Check the transcript before sharing.");
      } else if (finished?.status === "completed") {
        onNotify("success", "Meeting ended and finalized");
      } else if (finished?.status === "needs_recovery") {
        onNotify("warning", "Recording stopped. Recover the meeting to finish transcription.");
      }
      onMeetingsChanged?.();
    } catch (err) {
      finish(id);
      onNotify("error", `Could not end meeting: ${String(err)}`);
    } finally {
      endingHere.current.delete(id);
      await loadMeetings();
    }
  };

  const handleToggleMidMeetingInsights = async (next: boolean) => {
    if (!liveMeetingId) return;
    if (next && !isTauriRuntime()) {
      setPreviewConsent({ kind: "mid_meeting_insights", meetingId: liveMeetingId });
      return;
    }
    if (next) {
      await executeEnableMidMeetingInsights(liveMeetingId);
      return;
    }
    try {
      const res = await setMeetingInsightsEnabled(liveMeetingId, false);
      setLiveInsightsOn(res.enabled);
      onNotify("info", res.message);
      await loadMeetings();
    } catch (err) {
      onNotify("error", `Could not disable AI insights: ${String(err)}`);
    }
  };

  const executeEnableMidMeetingInsights = async (meetingId: string) => {
    setPreviewConsent(null);
    try {
      const res = await setMeetingInsightsEnabled(meetingId, true);
      setLiveInsightsOn(res.enabled);
      onNotify("success", res.message);
      await loadMeetings();
    } catch (err) {
      onNotify("error", `Could not enable AI insights: ${String(err)}`);
    }
  };

  const handleOpenDashboard = async (meetingId: string) => {
    if (openingDashboard) return;
    setOpeningDashboard(true);
    try {
      const links = await openMeetingDashboard(meetingId);
      setSharing(true);
      setDashboardLinks(links);
      onNotify("success", "Meeting dashboard opened");
    } catch (err) {
      onNotify("error", `Could not open Meeting Dashboard: ${String(err)}`);
    } finally {
      setOpeningDashboard(false);
    }
  };

  const handleCopyGuestLink = async () => {
    const targetId = liveMeetingId ?? resultDetail?.id;
    if (!targetId) return;
    try {
      if (!sharing || !(await getServerStatuses()).meetingDashboard.running) {
        setSharing(false);
        setDashboardLinks(null);
        onNotify("warning", "Enable Share in browser to get a guest link.");
        return;
      }
      const links = await openMeetingDashboard(targetId, false);
      setDashboardLinks(links);
      if (!links.guestUrl || links.guestUrl === links.hostUrl) {
        onNotify("warning", "No guest link available yet.");
        return;
      }
      await navigator.clipboard.writeText(links.guestUrl);
      onNotify("success", "Guest dashboard link copied to clipboard");
    } catch (err) {
      onNotify("error", `Could not copy guest link: ${String(err)}`);
    }
  };

  const handleAddLiveNote = async () => {
    if (!liveMeetingId || savingNote || !liveNoteDraft.trim()) return;
    setSavingNote(true);
    try {
      const updated = await updateMeeting(liveMeetingId, { addLiveNote: liveNoteDraft.trim() });
      if (!updated) throw new Error("Meeting not found.");
      setLiveDetail(prev => prev?.id === liveMeetingId ? updated : prev);
      setLiveNoteDraft(prev => prev === liveNoteDraft ? "" : prev);
    } catch (err) {
      onNotify("error", `Could not add note: ${String(err)}`);
    } finally {
      setSavingNote(false);
    }
  };

  const handleAskQuestion = async (meetingId: string) => {
    if (!questionDraft.trim() || askingQuestion) return;
    setAskingQuestion(true);
    try {
      const answer = await askMeetingQuestion(meetingId, questionDraft.trim());
      setQaResult(answer);
    } catch (err) {
      onNotify("error", `Could not answer question: ${String(err)}`);
    } finally {
      setAskingQuestion(false);
    }
  };

  const handleRequestRerunStep = (meetingId: string, step: MeetingRerunStep) => {
    // In Tauri desktop runtime, ALWAYS delegate to backend DesktopConsentGate (never double prompt!)
    if (step === "retranscribe" || isTauriRuntime()) {
      void executeRerunStep(meetingId, step);
      return;
    }
    setPreviewConsent({
      kind: step === "openai_speakers" ? "openai_speakers" : "rerun_insights",
      meetingId,
    });
  };

  const executeRerunStep = async (meetingId: string, step: MeetingRerunStep) => {
    setPreviewConsent(null);
    setRerunBusy(step);
    try {
      const res = await rerunMeetingStep(meetingId, step);
      const detail = res.detail;
      if (detail) {
        // The user may have closed this review or started another meeting.
        setResultDetail(prev => prev?.id === meetingId && !prev.storedOn ? detail : prev);
      }
      onNotify(res.ok ? "success" : "warning", res.message);
      await loadMeetings();
      onMeetingsChanged?.();
    } catch (err) {
      onNotify("error", `Step re-run failed: ${String(err)}`);
    } finally {
      setRerunBusy(null);
    }
  };

  const handleSaveTitle = async () => {
    if (!resultDetail || !titleDraft.trim()) return;
    try {
      const updated = await updateMeeting(resultDetail.id, { title: titleDraft.trim() });
      if (updated) setResultDetail(updated);
      setEditingTitle(false);
      onNotify("success", "Meeting title updated");
      await loadMeetings();
      onMeetingsChanged?.();
    } catch (err) {
      onNotify("error", `Could not save title: ${String(err)}`);
    }
  };

  const handleSaveNotes = async () => {
    if (!resultDetail) return;
    try {
      const updated = await updateMeeting(resultDetail.id, { notes: notesDraft });
      if (!updated) throw new Error("Meeting not found.");
      setResultDetail(updated);
      setEditingNotes(false);
      onNotify("success", "Meeting notes saved");
      await loadMeetings();
      onMeetingsChanged?.();
    } catch (err) {
      onNotify("error", `Could not save notes: ${String(err)}`);
    }
  };

  const handleRenameSpeaker = async () => {
    if (!resultDetail || !renamingSpeaker || !speakerRenameDraft.trim()) return;
    const nextName = speakerRenameDraft.trim();
    if (nextName === renamingSpeaker) {
      setRenamingSpeaker(null);
      return;
    }
    try {
      const updated = await updateMeeting(resultDetail.id, {
        renameSpeaker: { from: renamingSpeaker, to: nextName },
      });
      if (updated) setResultDetail(updated);
      setRenamingSpeaker(null);
      setSpeakerRenameDraft("");
      onNotify("success", `Renamed "${renamingSpeaker}" to "${nextName}"`);
      await loadMeetings();
    } catch (err) {
      onNotify("error", `Could not rename speaker: ${String(err)}`);
    }
  };

  const handleExport = async (fmt: MeetingExportFormat) => {
    if (!resultDetail) return;
    try {
      const res = await exportMeeting(resultDetail.id, fmt);
      if (res.content && !isTauriRuntime()) {
        const blob = new Blob([res.content], { type: "text/plain;charset=utf-8" });
        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = res.fileName;
        a.click();
        URL.revokeObjectURL(url);
      }
      onNotify(
        "success",
        `Exported ${res.fileName} (${formatBytes(res.bytesWritten)}) to ${res.outputPath}`
      );
    } catch (err) {
      onNotify("error", `Export failed: ${String(err)}`);
    }
  };

  const handleResolveRecovery = async (id: string, action: "recover" | "discard") => {
    setResolvingRecoveryId(id);
    try {
      const res = await resolveRecoverableMeeting(id, action);
      onNotify(res.ok ? "success" : "warning", res.message);
      const remaining = await listRecoverableMeetings();
      setRecoverableMeetings(remaining);
      if (remaining.length === 0) setRecoveryModalOpen(false);
      await loadMeetings();
      onMeetingsChanged?.();
      if (res.detail) {
        setResultDetail(res.detail);
        setTitleDraft(res.detail.title);
        setNotesDraft(res.detail.notesMarkdown ?? "");
      }
    } catch (err) {
      onNotify("error", `Could not resolve meeting recovery: ${String(err)}`);
    } finally {
      setResolvingRecoveryId(null);
    }
  };

  const handleDeleteMeeting = async (id: string) => {
    try {
      if (!resultDetail || resultDetail.id !== id) return;
      if (resultDetail.storedOn) {
        await removePairedCopy(resultDetail);
        setDeleteConfirmId(null);
        setResultDetail(null);
        onNotify("success", "Deleted the meeting on " + resultDetail.storedOn.host);
        return;
      }
      const ok = await deleteMeeting(id);
      setDeleteConfirmId(null);
      if (ok) {
        if (resultDetail?.id === id) setResultDetail(null);
        onNotify("success", "Meeting deleted locally");
        await loadMeetings();
        onMeetingsChanged?.();
      }
    } catch (err) {
      onNotify("error", `Could not delete meeting: ${String(err)}`);
    }
  };

  const handleCopyText = async (text: string, label: string) => {
    if (!text.trim()) return;
    try {
      await navigator.clipboard.writeText(text);
      onNotify("success", `${label} copied to clipboard`);
    } catch {
      onNotify("warning", "Clipboard unavailable in this context");
    }
  };

  const formatTranscriptText = (detail: MeetingDetail): string => {
    if (detail.segments.length === 0) return meetingNotesText(detail);
    return detail.segments
      .map((s) => `[${formatDurationSec(s.startSec)}] ${s.speaker}: ${s.text}`)
      .join("\n\n");
  };

  const recentMeetings = useMemo(
    () => meetings.filter((m) => m.status !== "live" && m.status !== "paused").slice(0, 3),
    [meetings]
  );

  const background = localMeetings.filter(m => m.status === "processing" && m.id !== run?.id);
  const view = run ? "processing" : liveMeetingId ? "meeting" : resultDetail ? "review" : "idle";
  const scrollRef = useStudioScroll(view);

  return (
    <div className="ow-tab-scroll" ref={scrollRef} data-view={view}>
      <div className="ow-studio-split">
        {/* LEFT COLUMN (#meetingColumn) */}
        <aside id="meetingColumn" className="ow-studio-col" aria-label="Meeting Mode controls">
          <div className="ow-mtg-header-row">
            <h2 className="ow-mtg-title">Meeting Mode</h2>
            <span className="ow-pill ow-pill--beta">Beta</span>
          </div>

          {/* top_slot: Start Meeting when idle OR Open dashboard + Copy guest link while live */}
          {run || !liveMeetingId ? (
            <button
              id="successButton"
              type="button"
              className="ow-cta-success"
              disabled={starting || changingAccess || Boolean(run && !run.backgroundAvailable)}
              onClick={handleStartClick}
            >
              {starting ? "Starting…" : "Start Meeting"}
            </button>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
              {sharing && <div className="ow-mtg-live-actions-row">
                <button
                  type="button"
                  className="ow-mtg-top-action"
                  disabled={openingDashboard}
                  onClick={() => void handleOpenDashboard(liveMeetingId)}
                >
                  <ExternalLink size={13} />
                  {openingDashboard ? "Opening…" : "Open dashboard"}
                </button>
                <button
                  type="button"
                  className="ow-mtg-top-action ow-mtg-top-action--muted"
                  onClick={() => void handleCopyGuestLink()}
                >
                  <Copy size={13} />
                  Copy guest link
                </button>
              </div>}
              {liveDetail && !audioOnly && (
                <button
                  type="button"
                  className="ow-btn ow-btn--neutral ow-btn--sm"
                  onClick={() =>
                    void handleCopyText(formatTranscriptText(liveDetail), "Live transcript")
                  }
                >
                  <Copy size={13} />
                  Copy transcript
                </button>
              )}
            </div>
          )}

          <div className="ow-mtg-access">
            <SegmentedControl
              compact fullWidth ariaLabel="Meeting dashboard access"
              value={sharing === null ? "unknown" : sharing ? "browser" : "private"}
              onChange={(access) => void changeAccess(access === "browser")}
              options={[
                { value: "private", label: "Just me", disabled: changingAccess },
                { value: "browser", label: "Share in browser", disabled: changingAccess },
              ]}
            />
            <span className="ow-muted" role="status">
              {sharing === null ? "Checking dashboard access…" : sharing
                ? settings.meetingDashboardBind === "lan" ? "Dashboard available on the local network." : "Dashboard on this computer only."
                : "Private in this app. The dashboard server is off."}
            </span>
            <button type="button" className="ow-studio-link" onClick={() => onOpenSettings("meeting_dashboard")}>
              Dashboard settings
            </button>
          </div>

          {/* Idle audio input + system loopback selectors */}
          {(run || !liveMeetingId) && (
            <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
              <label className="ow-qr-field">
                <span className="ow-qr-field-label">
                  <Mic size={11} style={{ verticalAlign: "-1px", marginRight: "4px" }} />
                  Microphone
                </span>
                <select
                  className="ow-qr-select"
                  value={settings.audioInputDeviceId ?? ""}
                  onChange={(e) => void onUpdateSettings({ audioInputDeviceId: e.target.value || null })}
                >
                  <option value="">System Default</option>
                  {devices.map((d) => (
                    <option key={d.id} value={d.id}>
                      {d.name}
                    </option>
                  ))}
                </select>
              </label>

              <div className="ow-studio-row" style={{ minHeight: "28px" }}>
                <span className="ow-studio-row-label" style={{ fontSize: "0.857rem" }}>
                  <Headphones size={13} style={{ verticalAlign: "-2px", marginRight: "5px" }} />
                  System audio loopback
                </span>
                <Switch
                  checked={captureSystemAudio}
                  onChange={setCaptureSystemAudio}
                  label="Capture system audio loopback"
                />
              </div>
            </div>
          )}

          <hr className="ow-studio-rule" />

          {run && !run.backgroundAvailable && (
            <p className="ow-muted ow-mtg-wait">You can start a new meeting when transcription finishes.</p>
          )}
          {background.length > 0 && !liveMeetingId && (
            <button type="button" className="ow-studio-link ow-mtg-wait" onClick={() => void handleOpenRecentMeeting(background[0])}>
              View background progress ({background.length})
            </button>
          )}
          {audioOnly ? (
            <p className="ow-muted">Audio only. Install the speech files and use Recover after recording to create a transcript.</p>
          ) : liveMeetingId && !run ? <>
            <div className="ow-studio-row">
              <span>AI insights</span>
              <Switch checked={liveInsightsOn} onChange={(next) => void handleToggleMidMeetingInsights(next)}
                label="Enable AI insights for this meeting" />
            </div>
            <MeetingAgentCard onSettings={() => onOpenSettings("mcp")} onNotify={onNotify}/>
          </> : (
            <fieldset className="ow-note-options" disabled={starting}>
              <legend>Who takes notes?</legend>
              {([
                ["none", "No one", "Recording and transcript only."],
                ["builtin", "OpenWhisper", "Live notes and a final report, with your approval."],
              ] as const).map(([value, title, description]) => (
                <label key={value}>
                  <input type="radio" name="note-taker" checked={noteTaker === value}
                    onChange={() => setNoteTaker(value)} />
                  <span>{title}<small>{description}</small></span>
                </label>
              ))}
              <MeetingAgentCard selected={noteTaker === "own"} onSelect={() => setNoteTaker("own")}
                onSettings={() => onOpenSettings("mcp")} onNotify={onNotify}/>
              <button type="button" className="ow-studio-link"
                onClick={() => onOpenSettings(noteTaker === "own" ? "mcp" : "meeting_intelligence")}>
                {noteTaker === "own" ? "MCP permissions" : "Note taker settings"}
              </button>
            </fieldset>
          )}

          {/* Collapsible Meeting Title & Brief Drawer (idle) */}
          {(run || !liveMeetingId) && (
            <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
              <button
                type="button"
                className="ow-mtg-brief-toggle"
                aria-expanded={briefOpen}
                onClick={() => setBriefOpen((v) => !v)}
              >
                <span className="ow-row" style={{ gap: "6px" }}>
                  {briefOpen ? <ChevronDown size={14} /> : <Plus size={14} />}
                  <span>Add title &amp; meeting brief</span>
                </span>
                <span className="ow-muted" style={{ fontSize: "0.75rem", fontWeight: 500 }}>
                  Optional
                </span>
              </button>

              {briefOpen && (
                <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
                  <input
                    className="ow-input"
                    placeholder="Meeting title (optional)…"
                    value={newTitle}
                    onChange={(e) => setNewTitle(e.target.value)}
                  />
                  <textarea
                    className="ow-textarea"
                    rows={3}
                    style={{ minHeight: "64px" }}
                    placeholder="Goals, agenda, or context for AI notes…"
                    value={meetingBrief}
                    onChange={(e) => setMeetingBrief(e.target.value)}
                  />
                  <span className="ow-muted" style={{ fontSize: "0.76rem" }}>
                    AI insights read this on every pass. You can change it from the dashboard.
                  </span>
                </div>
              )}
            </div>
          )}

          {/* Left Column Footer */}
          <div className="ow-studio-col-footer">
            <button
              type="button"
              className="ow-studio-link"
              disabled={Boolean(liveMeetingId || starting || (run && !run.backgroundAvailable))}
              onClick={() => setSetup("review")}
            >
              Meeting setup →
            </button>
            <span className="ow-muted" style={{ fontSize: "0.76rem" }}>
              {settings.meetingToggleHotkey}
            </span>
          </div>
        </aside>

        {/* RIGHT STAGE (#meetingStagePane): 3 mutually exclusive panes */}
        <main id="meetingStagePane" className="ow-studio-stage">
          {/* Interrupted Meeting Recovery Banner */}
          {recoverableMeetings.length > 0 && (
            <div style={{ marginBottom: "14px" }}>
              <StatusBanner
                tone="warning"
                title={`${recoverableMeetings.length} interrupted meeting${
                  recoverableMeetings.length > 1 ? "s" : ""
                } did not finish`}
                message="Their audio is safe on disk. Finalize to keep them in history, or discard."
                actions={
                  <button
                    type="button"
                    className="ow-btn ow-btn--primary ow-btn--sm"
                    onClick={() => setRecoveryModalOpen(true)}
                  >
                    <RotateCcw size={13} />
                    Recover ({recoverableMeetings.length})
                  </button>
                }
              />
            </div>
          )}

          {run ? (
            <FinishingMeeting run={run} onBackground={leave}/>
          ) : liveMeetingId ? (
            /* PANE 2: LIVE / PAUSED MEETING STAGE */
            <div style={{ display: "flex", flexDirection: "column", flex: 1 }}>
              <div className={`ow-mtg-onair ${livePaused ? "ow-mtg-onair--paused" : ""}`}>
                <div className="ow-mtg-onair-status" role="status" aria-label="Meeting recording">
                  <span
                    className={`ow-status-dot ${
                      livePaused
                        ? "ow-status-dot--warning"
                        : "ow-status-dot--danger ow-status-dot--pulse"
                    }`}
                  />
                  <span>{livePaused ? "PAUSED" : "ACTIVE"}</span>
                </div>

                <div className="ow-mtg-clock">{formatClockMmSs(liveSeconds)}</div>

                <div className="ow-mtg-onair-btns">
                  <button
                    type="button"
                    className="ow-mtg-pill-btn ow-mtg-pill-btn--pause"
                    onClick={() => void handleTogglePause()}
                  >
                    {livePaused ? <Play size={15} /> : <Pause size={15} />}
                    {livePaused ? "Resume" : "Pause"}
                  </button>
                  <button
                    type="button"
                    className="ow-mtg-pill-btn ow-mtg-pill-btn--end"
                    onClick={() => void handleEndMeeting()}
                  >
                    End
                  </button>
                </div>

                <div className="ow-mtg-title-and-shots">
                  <input
                    className="ow-input"
                    aria-label="Meeting title"
                    placeholder="Meeting title (optional)…"
                    value={liveTitleInput}
                    onChange={(e) => liveMeetingId && setLiveTitleDraft({ id: liveMeetingId, value: e.target.value })}
                    onKeyDown={e => { if (e.key === "Enter") e.currentTarget.blur(); }}
                    onBlur={() => {
                      const save = saveLiveTitle();
                      savingTitle.current = save;
                      void save.finally(() => { if (savingTitle.current === save) savingTitle.current = null; });
                    }}
                  />
                  <MeetingScreenshots key={liveMeetingId} meetingId={liveMeetingId} live paused={livePaused} />
                </div>

                <div className="ow-mtg-meters-grid">
                  <AudioLevelMeter
                    level={capture?.mic_receiving === false ? 0 : micLevel}
                    active={!livePaused}
                    height={22}
                    bars={20}
                    label="Microphone"
                  />
                  <AudioLevelMeter
                    level={captureSystemAudio && capture?.loopback_receiving !== false ? loopbackLevel : 0}
                    active={!livePaused && captureSystemAudio}
                    height={22}
                    bars={20}
                    label={captureSystemAudio ? "System audio" : "System audio (Off)"}
                  />
                </div>
                {liveDetail?.noteTakerMessage && (
                  <div role="status" className="ow-mtg-capture-status">
                    {liveDetail.noteTakerMessage}
                  </div>
                )}
                {!livePaused && capture?.message && (
                  <div role="status" className="ow-mtg-capture-status">
                    {capture.message}
                  </div>
                )}
              </div>

              {dashboardLinks && (
                <div
                  className="ow-row ow-row--between ow-row--wrap"
                  style={{
                    marginTop: "10px",
                    padding: "8px 12px",
                    borderRadius: "10px",
                    background: "var(--ow-surface)",
                    border: "1px solid var(--ow-accent-tint-border)",
                    fontSize: "0.82rem",
                    gap: "8px",
                  }}
                >
                  <span className="ow-mono" style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                    Dashboard running
                  </span>
                  <div className="ow-row" style={{ gap: "6px" }}>
                    <button
                      type="button"
                      className="ow-btn ow-btn--neutral ow-btn--sm"
                      onClick={() => void handleCopyText(dashboardLinks.hostUrl, "Host URL")}
                    >
                      <Copy size={12} />
                      Copy host link
                    </button>
                    <button
                      type="button"
                      className="ow-btn ow-btn--neutral ow-btn--sm"
                      onClick={() => void handleCopyGuestLink()}
                    >
                      <Copy size={12} />
                      Guest link
                    </button>
                  </div>
                </div>
              )}

              {/* Live Transcript, Notes & Ask Question Workspace */}
              <div className="ow-mtg-live-workspace" data-meeting-id={liveMeetingId}>
                <div className="ow-row ow-row--between ow-row--wrap">
                  <SegmentedControl<"transcript" | "notes" | "ask">
                    compact
                    ariaLabel="Live meeting workspace"
                    value={liveWorkspaceTab}
                    onChange={setLiveWorkspaceTab}
                    options={[
                      { value: "transcript", label: "Transcript" },
                      { value: "notes", label: "Notes & Insights" },
                      { value: "ask", label: "Ask Question" },
                    ]}
                  />
                  <span className="ow-pill ow-pill--neutral">
                    {audioOnly ? "Audio only" : liveInsightsOn ? (liveDetail?.noteTakerMessage ? "AI insights" : "AI insights on") : "Transcript only"}
                  </span>
                </div>

                {liveWorkspaceTab === "transcript" && audioOnly && (
                  <p className="ow-muted">Recording locally. Live transcription is off for this meeting.</p>
                )}
                {liveWorkspaceTab === "transcript" && !audioOnly && (
                  <LiveTranscript
                    key={liveMeetingId}
                    detail={liveDetail?.id === liveMeetingId ? liveDetail : null}
                    paused={livePaused}
                    drafts={!livePaused && captions && captions.meetingId === liveMeetingId
                      ? captions.captions : undefined}
                  />
                )}

                {liveWorkspaceTab === "notes" && (
                  <div style={{ display: "flex", flexDirection: "column", gap: "8px", flex: 1 }}>
                    <div
                      className="ow-selectable"
                      aria-live="polite"
                      style={{
                        flex: 1,
                        minHeight: "100px",
                        maxHeight: "180px",
                        overflowY: "auto",
                        background: "var(--ow-field)",
                        border: "1px solid var(--ow-border-subtle)",
                        borderRadius: "9px",
                        padding: "10px 12px",
                        whiteSpace: "pre-wrap",
                        fontSize: "0.88rem",
                      }}
                    >
                      {meetingNotesText(liveDetail) ||
                        "No live notes yet. Jot a timestamped note below."}
                    </div>
                    <div className="ow-row" style={{ gap: "6px" }}>
                      <input
                        className="ow-input"
                        aria-label="Add a timestamped note"
                        placeholder="Jot a timestamped note…"
                        value={liveNoteDraft}
                        onChange={(e) => setLiveNoteDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                            e.preventDefault();
                            void handleAddLiveNote();
                          }
                        }}
                      />
                      <button
                        type="button"
                        className="ow-btn ow-btn--primary"
                        disabled={savingNote || !liveNoteDraft.trim()}
                        onClick={() => void handleAddLiveNote()}
                      >
                        Add
                      </button>
                    </div>
                  </div>
                )}

                {liveWorkspaceTab === "ask" && (
                  <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
                    <div className="ow-row" style={{ gap: "6px" }}>
                      <input
                        className="ow-input"
                        placeholder="Ask about what was decided or mentioned so far…"
                        value={questionDraft}
                        onChange={(e) => setQuestionDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            e.preventDefault();
                            void handleAskQuestion(liveMeetingId);
                          }
                        }}
                      />
                      <button
                        type="button"
                        className="ow-btn ow-btn--primary"
                        disabled={!questionDraft.trim() || askingQuestion}
                        onClick={() => void handleAskQuestion(liveMeetingId)}
                      >
                        <Send size={13} />
                        {askingQuestion ? "Asking…" : "Ask"}
                      </button>
                    </div>
                    {qaResult && (
                      <div className="ow-mtg-segment">
                        <div style={{ fontSize: "0.9rem" }}>{qaResult.answer}</div>
                        {qaResult.citations.length > 0 && (
                          <div className="ow-muted" style={{ fontSize: "0.78rem" }}>
                            Citations: {qaResult.citations.join(" · ")}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                )}
              </div>
            </div>
          ) : resultDetail ? (
            /* PANE 3: COMPLETED / RESULT FINALIZATION CARD (matches meeting_mode_tab/result-completed PNG) */
            <div className="ow-mtg-result-card">
              <div className="ow-mtg-result-head">
                <div style={{ minWidth: 0, flex: 1 }}>
                  {editingTitle ? (
                    <div className="ow-row" style={{ gap: "6px" }}>
                      <input
                        className="ow-input"
                        value={titleDraft}
                        onChange={(e) => setTitleDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") void handleSaveTitle();
                          if (e.key === "Escape") setEditingTitle(false);
                        }}
                      />
                      <button
                        type="button"
                        className="ow-btn ow-btn--primary ow-btn--sm"
                        onClick={() => void handleSaveTitle()}
                      >
                        Save
                      </button>
                    </div>
                  ) : (
                    <div className="ow-row" style={{ gap: "6px" }}>
                      <h2 className="ow-stage-heading">{resultDetail.title}</h2>
                      {!readOnly && (<button
                        type="button"
                        className="ow-btn ow-btn--ghost ow-btn--icon"
                        style={{ width: "26px", height: "26px" }}
                        title="Rename meeting"
                        aria-label="Rename meeting"
                        onClick={() => {
                          setTitleDraft(resultDetail.title);
                          setEditingTitle(true);
                        }}
                      >
                        <Edit3 size={13} />
                      </button>)}
                    </div>
                  )}
                  <div className="ow-muted" style={{ fontSize: "0.84rem", marginTop: "3px" }}>
                    {locationLabel(resultDetail) && <span className="ow-record-origin">{locationLabel(resultDetail)}</span>}
                    {formatMeetingDateLine(resultDetail.startedAt, resultDetail.durationSec)} ·{" "}
                    {resultDetail.speakerCount > 0 && <>{resultDetail.speakerCount} {resultDetail.speakerCount === 1 ? "speaker" : "speakers"} · </>}
                    {resultDetail.wordCount.toLocaleString()} {resultDetail.wordCount === 1 ? "word" : "words"}
                  </div>
                </div>

                <div className="ow-mtg-result-actions-col">
                  <div className="ow-row" style={{ gap: "10px" }}>
                    <button
                      type="button"
                      className="ow-studio-link"
                      onClick={() => onOpenMeetingReader(resultDetail)}
                    >
                      Read meeting…
                    </button>
                    {!readOnly && (<button
                      type="button"
                      className="ow-studio-link"
                      disabled={openingDashboard}
                      onClick={() => void handleOpenDashboard(resultDetail.id)}
                    >
                      Open report
                    </button>)}
                    <button
                      type="button"
                      className="ow-btn ow-btn--ghost ow-btn--icon"
                      style={{ width: "26px", height: "26px" }}
                      aria-label="Close meeting wrap-up"
                      onClick={() => setResultDetail(null)}
                    >
                      <X size={15} />
                    </button>
                  </div>
                  {!readOnly && (<button
                    type="button"
                    className="ow-studio-link"
                    disabled={rerunBusy !== null}
                    onClick={() => handleRequestRerunStep(resultDetail.id, "openai_speakers")}
                  >
                    Re-run speakers
                  </button>)}
                </div>
              </div>

              <hr className="ow-studio-rule" />

              {!readOnly && <>
                <strong className={meetingProcessingFailed(resultDetail) ? "ow-mtg-warning" : ""}>
                  {meetingProcessingFailed(resultDetail)
                    ? "Meeting saved with issues"
                    : resultDetail.hasInsights ? "Final Insights Ready" : "Meeting Saved (Transcript Only)"}
                </strong>
                <MeetingSteps steps={resultDetail.finalization?.steps}
                  actions={{ busy: rerunBusy, retry: step => handleRequestRerunStep(resultDetail.id, step) }}/>
              </>}

              {/* Detail Tabs: Transcript / Notes / Insights / Ask */}
              <SegmentedControl<"transcript" | "notes" | "insights" | "ask">
                compact
                ariaLabel="Meeting detail view"
                value={resultTab}
                onChange={setResultTab}
                options={[
                  { value: "transcript", label: `Transcript (${resultDetail.segments.length})` },
                  { value: "notes", label: "Notes" },
                  { value: "insights", label: `Insights (${resultDetail.insights.length})` },
                  ...(readOnly ? [] : [{ value: "ask" as const, label: "Ask" }]),
                ]}
              />

              {resultTab === "transcript" && (
                <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
                  {!readOnly && renamingSpeaker && (
                    <div className="ow-row" style={{ gap: "6px" }}>
                      <span className="ow-muted" style={{ fontSize: "0.82rem" }}>
                        Rename &ldquo;{renamingSpeaker}&rdquo; to:
                      </span>
                      <input
                        className="ow-input"
                        style={{ maxWidth: "200px" }}
                        value={speakerRenameDraft}
                        onChange={(e) => setSpeakerRenameDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") void handleRenameSpeaker();
                          if (e.key === "Escape") setRenamingSpeaker(null);
                        }}
                      />
                      <button
                        type="button"
                        className="ow-btn ow-btn--primary ow-btn--sm"
                        onClick={() => void handleRenameSpeaker()}
                      >
                        Apply
                      </button>
                      <button
                        type="button"
                        className="ow-btn ow-btn--ghost ow-btn--sm"
                        onClick={() => setRenamingSpeaker(null)}
                      >
                        Cancel
                      </button>
                    </div>
                  )}

                  <div className="ow-mtg-segments">
                    {resultDetail.segments.length === 0 ? (
                      <div className="ow-muted" style={{ fontSize: "0.86rem", padding: "8px 2px" }}>
                        No speaker segments recorded for this meeting.
                      </div>
                    ) : (
                      resultDetail.segments.map((seg) => (
                        <MeetingLine
                          key={seg.id}
                          line={seg}
                          readOnly={readOnly}
                          speakers={speakers}
                          onRenameSpeaker={(name) => {
                            setRenamingSpeaker(name);
                            setSpeakerRenameDraft(name);
                          }}
                          onSave={async (editLine) => {
                            try {
                              const updated = await updateMeeting(resultDetail.id, { editLine });
                              if (updated) setResultDetail(updated);
                              return true;
                            } catch (err) {
                              onNotify("error", String(err));
                              return false;
                            }
                          }}
                        />
                      ))
                    )}
                  </div>
                </div>
              )}

              {resultTab === "notes" && (
                <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
                  {editingNotes ? (
                    <>
                      <textarea
                        className="ow-textarea"
                        rows={7}
                        value={notesDraft}
                        onChange={(e) => setNotesDraft(e.target.value)}
                      />
                      <div className="ow-row" style={{ gap: "8px", justifyContent: "flex-end" }}>
                        <button
                          type="button"
                          className="ow-btn ow-btn--ghost ow-btn--sm"
                          onClick={() => {
                            setNotesDraft(resultDetail.notesMarkdown ?? "");
                            setEditingNotes(false);
                          }}
                        >
                          Cancel
                        </button>
                        <button
                          type="button"
                          className="ow-btn ow-btn--primary ow-btn--sm"
                          onClick={() => void handleSaveNotes()}
                        >
                          Save notes
                        </button>
                      </div>
                    </>
                  ) : (
                    <>
                      <div
                        className="ow-selectable"
                        style={{
                          background: "var(--ow-field)",
                          border: "1px solid var(--ow-border-subtle)",
                          borderRadius: "10px",
                          padding: "12px 14px",
                          whiteSpace: "pre-wrap",
                          fontSize: "0.9rem",
                          maxHeight: "220px",
                          overflowY: "auto",
                        }}
                      >
                        {meetingNotesText(resultDetail) || "No notes yet."}
                      </div>
                      <div className="ow-row" style={{ gap: "8px" }}>
                        {!readOnly && (<button
                          type="button"
                          className="ow-btn ow-btn--neutral ow-btn--sm"
                          onClick={() => {
                            setNotesDraft(resultDetail.notesMarkdown ?? "");
                            setEditingNotes(true);
                          }}
                        >
                          <Edit3 size={13} />
                          Edit notes
                        </button>)}
                        <button
                          type="button"
                          className="ow-btn ow-btn--ghost ow-btn--sm"
                          onClick={() =>
                            void handleCopyText(meetingNotesText(resultDetail), "Meeting notes")
                          }
                        >
                          <Copy size={13} />
                          Copy notes
                        </button>
                      </div>
                    </>
                  )}
                </div>
              )}

              {resultTab === "insights" && (
                <div className="ow-mtg-segments">
                  {resultDetail.insights.length === 0 ? (
                    <div className="ow-muted" style={{ fontSize: "0.86rem", padding: "8px 2px" }}>
                      No insights generated yet. Use &ldquo;Regenerate Insights&rdquo; above to run
                      a summary pass.
                    </div>
                  ) : (
                    resultDetail.insights.map((ins) => (
                      <div key={ins.id} className="ow-mtg-segment">
                        <div className="ow-row ow-row--between">
                          <span
                            className={`ow-pill ${
                              ins.kind === "decision"
                                ? "ow-pill--success"
                                : ins.kind === "action_item"
                                  ? "ow-pill--accent"
                                  : ins.kind === "question"
                                    ? "ow-pill--warning"
                                    : "ow-pill--neutral"
                            }`}
                          >
                            {ins.kind === "action_item"
                              ? "Action item"
                              : ins.kind.charAt(0).toUpperCase() + ins.kind.slice(1)}
                          </span>
                          {ins.owner && (
                            <span className="ow-muted" style={{ fontSize: "0.78rem" }}>
                              Owner: {ins.owner}
                            </span>
                          )}
                        </div>
                        <div style={{ fontSize: "0.9rem" }}>{ins.text}</div>
                      </div>
                    ))
                  )}
                </div>
              )}

              {!readOnly && resultTab === "ask" && (
                <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
                  <div className="ow-row" style={{ gap: "6px" }}>
                    <input
                      className="ow-input"
                      placeholder="Ask a question about this meeting…"
                      value={questionDraft}
                      onChange={(e) => setQuestionDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.preventDefault();
                          void handleAskQuestion(resultDetail.id);
                        }
                      }}
                    />
                    <button
                      type="button"
                      className="ow-btn ow-btn--primary"
                      disabled={!questionDraft.trim() || askingQuestion}
                      onClick={() => void handleAskQuestion(resultDetail.id)}
                    >
                      <MessageSquareText size={13} />
                      {askingQuestion ? "Asking…" : "Ask"}
                    </button>
                  </div>
                  {qaResult && (
                    <div className="ow-mtg-segment">
                      <div style={{ fontSize: "0.9rem" }}>{qaResult.answer}</div>
                      {qaResult.citations.length > 0 && (
                        <div className="ow-muted" style={{ fontSize: "0.78rem" }}>
                          Citations: {qaResult.citations.join(" · ")}
                        </div>
                      )}
                    </div>
                  )}
                </div>
              )}

              {playable && (
                <div className="ow-mtg-player">
                  <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                    disabled={Boolean(getting)} onClick={() => void toggleMeetingAudio(resultDetail)}>
                    <Headphones size={13} />
                    {getting || (playingMeeting ? "Stop" : "Play recording")}
                  </button>
                  {playingMeeting && <MeetingPlaybackPosition onEnded={endPlayback} onNotify={onNotify} />}
                </div>
              )}

              {/* Footer Action Row */}
              <div
                className="ow-row ow-row--between ow-row--wrap"
                style={{
                  marginTop: "auto",
                  paddingTop: "10px",
                  borderTop: "1px solid var(--ow-border-subtle)",
                  gap: "8px",
                }}
              >
                <div className="ow-row ow-row--wrap" style={{ gap: "8px" }}>
                  <button
                    type="button"
                    className="ow-btn ow-btn--success"
                    onClick={() => setResultDetail(null)}
                  >
                    <CheckCircle2 size={14} />
                    Done
                  </button>
                  {!resultDetail.storedOn && <>
                  <button
                    type="button"
                    className="ow-btn ow-btn--neutral ow-btn--sm"
                    onClick={() => void handleExport("md")}
                  >
                    <Download size={13} />
                    Markdown
                  </button>
                  <button
                    type="button"
                    className="ow-btn ow-btn--neutral ow-btn--sm"
                    onClick={() => void handleExport("txt")}
                  >
                    TXT
                  </button>
                  <button
                    type="button"
                    className="ow-btn ow-btn--neutral ow-btn--sm"
                    onClick={() => void handleExport("json")}
                  >
                    JSON
                  </button>
                  </>}
                </div>

                <div className="ow-row" style={{ gap: "6px" }}>
                  {!resultDetail.storedOn && (playable || resultDetail.hasRecordingFolder) && (
                    <button
                      type="button"
                      className="ow-btn ow-btn--ghost ow-btn--sm"
                      title={resultDetail.audioPath ?? "Open recording folder"}
                      onClick={() =>
                        void openMeetingFolder(resultDetail.id).catch((err) =>
                          onNotify("error", String(err))
                        )
                      }
                    >
                      <FolderOpen size={13} />
                      Open folder
                    </button>
                  )}
                  <button
                    type="button"
                    className="ow-btn ow-btn--danger-outline ow-btn--icon"
                    title="Delete meeting"
                    aria-label={`Delete meeting ${resultDetail.title}`}
                    onClick={() => setDeleteConfirmId(resultDetail.id)}
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
              </div>
            </div>
          ) : (
            /* PANE 1: EMPTY STAGE (exact match to meeting_mode_tab/idle PNG) */
            <div className="ow-stage-empty">
              <div>
                <h2 className="ow-stage-heading">No meeting running</h2>
                <p className="ow-stage-subtitle">
                  Capture your microphone and system audio. Follow the transcript and notes here,
                  or choose Share in browser to open the dashboard.
                </p>
              </div>

              <div className="ow-step-list">
                <div className="ow-step-item">
                  <span className="ow-step-circle">1</span>
                  <div>
                    <div className="ow-step-title">Start and talk</div>
                    <div className="ow-step-desc">Press Start Meeting when the call begins.</div>
                  </div>
                </div>

                <div className="ow-step-item">
                  <span className="ow-step-circle">2</span>
                  <div>
                    <div className="ow-step-title">Follow along</div>
                    <div className="ow-step-desc">
                      Read the live transcript or add a note as you go.
                    </div>
                  </div>
                </div>

                <div className="ow-step-item">
                  <span className="ow-step-circle">3</span>
                  <div>
                    <div className="ow-step-title">Find it later</div>
                    <div className="ow-step-desc">
                      The transcript and audio stay in Past Meetings, with a final report when AI
                      insights are on.
                    </div>
                  </div>
                </div>
              </div>

              {(getting || paired.notice) && <div role="status" className="ow-paired-notice">{getting || paired.notice}</div>}
              {recentMeetings.length > 0 && (
                <div className="ow-recent-section">
                  <span className="ow-studio-overline">RECENT</span>
                  {recentMeetings.map((m) => (
                    <button
                      key={recordKey(m)}
                      type="button"
                      className="ow-recent-row"
                      onClick={() => void handleOpenRecentMeeting(m)}
                    >
                      <div className="ow-recent-body">
                        <span className="ow-recent-title">{m.title}</span>
                        <span className="ow-recent-meta">
                          {locationLabel(m) && `${locationLabel(m)} · `}
                          {m.ref ? `${m.ref} · ` : ""}
                          {formatMeetingDateLine(m.startedAt, m.durationSec)}
                        </span>
                      </div>
                      <span
                        className={`ow-pill ${
                          m.status !== "completed" || meetingProcessingFailed(m)
                            ? "ow-pill--warning"
                            : m.hasInsights
                              ? "ow-pill--success"
                              : "ow-pill--neutral"
                        }`}
                      >
                        {m.storedOn ? "Open" : meetingProcessingFailed(m) ? "Incomplete" : m.status !== "completed"
                          ? meetingStatusLabel[m.status]
                          : m.hasInsights
                            ? "Ready"
                            : "Off"}
                      </span>
                      <ChevronRight size={14} style={{ color: "var(--ow-text-muted)" }} />
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}
        </main>
      </div>

      {setup && <MeetingSetup starting={setup !== "review"} system={captureSystemAudio}
        offline={settings.hfAccessPolicy === "offline"}
        onExit={(start, captureOnly) => {
          setSetup(null);
          if (!start) return;
          if (captureOnly || setup === "shortcut") void executeStartMeeting(false, captureOnly, setup === "shortcut");
          else startWithConsent();
        }} />}
      <Modal open={loaded && !introClosed && !settings.meetingModeIntroSeen && !liveMeetingId &&
        !run && !setupRequested && !setup && !resultDetail && !pendingMeeting && !recoveryModalOpen && !starting}
        title="Welcome to Meeting Mode" subtitle="Meeting Mode is in beta. Check the audio and ask participants for permission before recording."
        onClose={dismissIntro} footer={<>
          <button className="ow-btn ow-btn--neutral" onClick={dismissIntro}>Skip</button>
          <button className="ow-btn ow-btn--primary" onClick={dismissIntro}>Got it</button>
        </>}>
        <div className="ow-meeting-setup">
          <section><strong>During a meeting</strong>
            <div>Record your microphone and the sound from your call. Follow the transcript here or open the browser dashboard.</div>
            <div>Turn on AI insights for a meeting to get notes and ask questions. Review the transcript and recording in Past Meetings.</div>
          </section>
          <section><strong>Before you start</strong>
            <div>Use Meeting setup to check your microphone, speakers and speech files. Choose how to transcribe meetings and identify speakers in Settings.</div>
          </section>
          <small>This introduction appears once.</small>
        </div>
      </Modal>

      {/* Interrupted Meetings Recovery Modal (matches meeting_recovery_dialog/two-rows PNG) */}
      <Modal
        open={recoveryModalOpen && recoverableMeetings.length > 0}
        wide
        title="Some meetings did not finish"
        subtitle="Finalize a meeting to transcribe the available audio on this computer and keep it in history. Discard permanently deletes the meeting and its audio."
        onClose={() => setRecoveryModalOpen(false)}
        footer={
          <button
            type="button"
            className="ow-btn ow-btn--neutral"
            onClick={() => setRecoveryModalOpen(false)}
          >
            Close
          </button>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
          {recoverableMeetings.map((rec) => {
            const busy = resolvingRecoveryId === rec.id;
            return (
              <div key={rec.id} className="ow-mtg-recovery-row">
                <div className="ow-mtg-recovery-info">
                  <strong>{rec.title || "Untitled meeting"}</strong>
                  <div className="ow-muted">
                    {formatMeetingDateLine(rec.startedAt)} · {formatBytes(rec.audioBytes)}
                  </div>
                </div>
                <div className="ow-row" style={{ gap: "8px" }}>
                  <button
                    type="button"
                    className="ow-btn ow-btn--primary"
                    disabled={busy}
                    onClick={() => void handleResolveRecovery(rec.id, "recover")}
                  >
                    {busy ? "Finalizing…" : "Finalize"}
                  </button>
                  <button
                    type="button"
                    className="ow-btn ow-btn--danger"
                    disabled={busy}
                    onClick={() => void handleResolveRecovery(rec.id, "discard")}
                  >
                    Discard
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      </Modal>

      {/* Browser Preview Fallback Consent Modal (NEVER rendered in Tauri desktop runtime) */}
      <Modal
        open={Boolean(previewConsent) && !isTauriRuntime()}
        title={
          previewConsent?.kind === "openai_speakers"
            ? "Identify Speakers (OpenAI)"
            : "Turn On AI Insights"
        }
        subtitle={
          previewConsent?.kind === "openai_speakers"
            ? "This explicit pass sends meeting audio to OpenAI for speaker identification."
            : `Transcript text will be sent to ${destinationSummary} for live notes and a final report. Audio stays local.`
        }
        onClose={() => setPreviewConsent(null)}
        footer={
          <div className="ow-row" style={{ gap: "8px" }}>
            <button
              ref={cancelConsentRef}
              type="button"
              className="ow-btn ow-btn--neutral"
              onClick={() => setPreviewConsent(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary"
              onClick={() => {
                if (!previewConsent) return;
                if (previewConsent.kind === "start") {
                  void executeStartMeeting(true);
                } else if (previewConsent.kind === "mid_meeting_insights") {
                  void executeEnableMidMeetingInsights(previewConsent.meetingId);
                } else if (previewConsent.kind === "rerun_insights") {
                  void executeRerunStep(previewConsent.meetingId, "insights");
                } else if (previewConsent.kind === "openai_speakers") {
                  void executeRerunStep(previewConsent.meetingId, "openai_speakers");
                }
              }}
            >
              <Sparkles size={14} />
              Approve for this meeting
            </button>
          </div>
        }
      >
        <p className="ow-muted" style={{ fontSize: "0.9rem" }}>
          Approval applies to this session only and is not silently reused on future meetings.
        </p>
      </Modal>

      {/* Delete Confirmation Modal */}
      <Modal
        open={Boolean(deleteConfirmId)}
        title={resultDetail?.storedOn ? `Delete from ${resultDetail.storedOn.host}?` : "Delete meeting?"}
        subtitle={resultDetail?.storedOn
          ? `This permanently removes the transcript, notes and recordings on ${resultDetail.storedOn.host}.`
          : resultDetail?.alsoOn
          ? `This removes only the copy on this computer. The copy on ${resultDetail.alsoOn.host} stays there.`
          : resultDetail?.originDeviceName
          ? `This removes the transcript, notes and recordings kept here for ${resultDetail.originDeviceName}. That computer will lose access to this copy.`
          : "Removes the local meeting transcript, notes, and audio from this computer."}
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
              onClick={() => deleteConfirmId && void handleDeleteMeeting(deleteConfirmId)}
            >
              Delete
            </button>
          </div>
        }
      >
        <p className="ow-muted" style={{ fontSize: "0.9rem" }}>
          {resultDetail?.title}
        </p>
      </Modal>
    </div>
  );
}
