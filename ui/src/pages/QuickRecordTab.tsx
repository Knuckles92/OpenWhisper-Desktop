import { formatLanguageLabel } from "../lib/dictationLanguages";
import { PairedEngineControls } from "../components/PairedEngineControls";
import { SpeechSetup } from "../components/SpeechSetup";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type DragEvent } from "react";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Check,
  Copy,
  FileAudio,
  Laptop,
  Server,
  Maximize2,
  Mic,
  AudioLines,
  Globe,
  Plus,
  RefreshCw,
  Trash2,
  UploadCloud,
  Wifi,
  X,
} from "lucide-react";
import { RemoteLinkWire, useRemoteActivity } from "../components/RemoteLinkWire";
import { AudioLevelMeter } from "../components/AudioLevelMeter";
import { SegmentedControl } from "../components/SegmentedControl";
import { Switch } from "../components/Switch";
import { QuickRecordStage } from "../components/QuickRecordStage";
import {
  cancelDictation,
  getCoreSettings,
  patchCoreSettings,
  subscribeFileDrops,
  type BatchRelation,
  type CoreSettings,
  enqueueUploadFiles,
  getDictationState,
  getRecordingProfile,
  getRemoteStatus,
  isTauriRuntime,
  listAudioDevices,
  recordingMeetingId,
  listSpeechModels,
  listUploadJobs,
  pickUploadFiles,
  probeUploadFile,
  removeUploadJob,
  reloadRuntime,
  scanRemoteHosts,
  startDictation,
  startProfileDictation,
  STANDARD_CLEANUP,
  startMicTest,
  stopDictation,
  stopMicTest,
  subscribeEvent,
  getHistoryEntry,
  type AppSettings,
  type AudioDevice,
  type DictationState,
  type HistoryEntry,
  type MeetingUpdatedEvent,
  type RemoteDiscoveredHost,
  type RemoteStatusInfo,
  type RuntimeStatus,
  type SpeechBackendId,
  type SpeechComputeDevice,
  type SpeechModelInfo,
  type UploadFileInput,
  type UploadJob,
  listCleanupProfiles,
  type CleanupProfileLibrary,
  type RecordingProfile,
} from "../lib/ipc";
import {
  handsFreeHint, meetingMicHint, quickRecordState, requestRestyle, stopHint, updateRecordingMeeting,
} from "./quickRecord";
import { isLocalBackend, previewUnavailableReason, remoteHardware, usesTranscribeCpp } from "../lib/speechEngines";
import { formatAudioDuration, formatBytes, formatDurationSec, formatShortDuration, shortcutLabel } from "../lib/format";
import { useStudioScroll } from "./useStudioScroll";
import "./tabs.css";

export interface QuickRecordTabProps {
  settingsOpen?: boolean;
  handsFree?: boolean;
  unsavedPreview: string;
  onDismissPreview: () => void;
  settings: AppSettings;
  dictationState: DictationState;
  runtimeStatus: RuntimeStatus | null;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onDictationStateChange: (state: DictationState) => void;
  onOpenSettings: (destination?: string) => void;
  onOpenTranscriptViewer: (title: string, text: string, rawText?: string | null) => void;
  onNotify: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

const ACCEPTED_EXTS = new Set([
  "wav",
  "mp3",
  "m4a",
  "ogg",
  "flac",
  "wma",
  "mp4",
  "mkv",
  "webm",
  "aac",
  "opus",
]);

const CLOUD_MODELS = [
  { id: "gpt-4o-transcribe", label: "GPT-4o Transcribe" },
  { id: "gpt-4o-mini-transcribe", label: "GPT-4o Mini Transcribe" },
  { id: "whisper-1", label: "Whisper-1" },
] as const;

interface QueueItem {
  localId: string;
  jobId?: string;
  fileName: string;
  fileSizeBytes: number;
  filePath?: string | null;
  durationSec?: number;
  channels?: number;
  sampleRate?: number;
  reading?: boolean;
  status: "staged" | "queued" | "transcribing" | "completed" | "failed" | "stopped";
  progress: number;
  transcript?: string;
  rawTranscript?: string;
  combined?: boolean;
  error?: string;
}

interface LastTranscriptResult {
  entryId?: string;
  profile?: RecordingProfile;
  title: string;
  text: string;
  rawText: string | null;
  durationSec: number;
  transcriptionTimeSec: number;
  wordCount: number;
  fileSizeBytes?: number;
  engineLabel: string;
  source: HistoryEntry["source"];
  stats?: HistoryEntry["dictationStats"];
}

function transcriptResult(entry: HistoryEntry): LastTranscriptResult {
  return {
    entryId: entry.id,
    profile: entry.dictationStats?.profile,
    title: entry.title || "Latest dictation",
    text: entry.text,
    rawText: entry.rawText && entry.rawText !== entry.text ? entry.rawText : null,
    durationSec: entry.durationMs / 1000,
    transcriptionTimeSec: (entry.dictationStats?.transcriptionMs ?? 0) / 1000,
    wordCount: entry.wordCount,
    engineLabel: entry.modelId,
    source: entry.source,
    stats: entry.dictationStats,
  };
}

function ResultMetadata({ result, text }: { result: LastTranscriptResult; text: string }) {
  const stats = result.stats;
  if (!stats || result.source !== "dictation") return null;
  const count = text.match(/\S+/g)?.length ?? 0;
  const parts = [count.toLocaleString() + (count === 1 ? " word" : " words")];
  if (result.rawText) parts.push("cleaned up");
  if (result.durationSec) parts.push(formatAudioDuration(result.durationSec) + " recorded");
  parts.push("transcribed in " + formatShortDuration(stats.transcriptionMs));
  if (stats.remoteHost) {
    parts.push("on " + stats.remoteHost);
    if (stats.requests && stats.networkMs != null) parts.push(formatShortDuration(stats.networkMs) + " network");
  }
  const line = parts.join(" · ");
  const detail = [line];
  if (stats.cleanupMs != null) detail.push("AI cleanup took " + formatShortDuration(stats.cleanupMs));
  if (stats.fileSizeBytes != null) detail.push("Recording size " + formatBytes(stats.fileSizeBytes));
  return <div className="ow-qr-result-meta" title={detail.join("\n")}>{line}</div>;
}

function hasAcceptedExtension(fileName: string): boolean {
  const parts = fileName.toLowerCase().split(".");
  if (parts.length < 2) return true;
  const ext = parts[parts.length - 1];
  return ACCEPTED_EXTS.has(ext);
}

function uploadText(queue: QueueItem[], raw = false) {
  return queue.flatMap((item) => {
    const text = raw ? item.rawTranscript ?? item.transcript : item.transcript;
    if (item.status !== "completed" || !text) return [];
    return queue.length > 1 && !item.combined ? ["## " + item.fileName + "\n\n" + text] : [text];
  }).join("\n\n");
}

function UploadDetails({ item, cloud }: { item: QueueItem; cloud: boolean }) {
  const chunks = item.durationSec ? Math.ceil((item.durationSec * 32000 + 44) / (23 * 1024 * 1024)) : 0;
  return (
    <div className="ow-upload-meta-chips">
      {item.fileSizeBytes > 0 && <span className="ow-meta-chip">{formatBytes(item.fileSizeBytes)}</span>}
      {item.reading && <span className="ow-meta-chip">Reading…</span>}
      {item.durationSec !== undefined && <span className="ow-meta-chip">{formatDurationSec(item.durationSec)}</span>}
      {item.sampleRate && <span className="ow-meta-chip">{item.sampleRate / 1000} kHz</span>}
      {item.channels && (
        <span className="ow-meta-chip">
          {item.channels === 1 ? "Mono" : item.channels === 2 ? "Stereo" : item.channels + " ch"}
        </span>
      )}
      {cloud && chunks > 0 && (
        <span className="ow-meta-chip">{chunks === 1 ? "One pass" : "About " + chunks + " chunks"}</span>
      )}
    </div>
  );
}

export function QuickRecordTab({
  settingsOpen = false,
  handsFree = false,
  unsavedPreview,
  onDismissPreview,
  settings,
  dictationState,
  runtimeStatus,
  onUpdateSettings,
  onDictationStateChange,
  onOpenSettings,
  onOpenTranscriptViewer,
  onNotify,
}: QuickRecordTabProps) {
  const [devices, setDevices] = useState<AudioDevice[]>([]);
  const [models, setModels] = useState<SpeechModelInfo[]>([]);
  const [reconnecting, setReconnecting] = useState(false);
  const [remoteStatus, setRemoteStatus] = useState<RemoteStatusInfo | null>(null);
  const [discoveredHosts, setDiscoveredHosts] = useState<RemoteDiscoveredHost[]>([]);
  const [scanningHosts, setScanningHosts] = useState(false);

  // Live dictation state
  const [elapsedSec, setElapsedSec] = useState(0);
  const [audioLevel, setAudioLevel] = useState(0);
  const [livePreview, setLivePreview] = useState("");
  const [activeProfile, setActiveProfile] = useState<RecordingProfile | null>(null);
  const hasLiveLevelRef = useRef(false);
  const activity = useRemoteActivity(remoteStatus);

  // Inline Microphone Check drawer
  const [engineOpen, setEngineOpen] = useState(false);
  const [setupOpen, setSetupOpen] = useState(false);
  const [micCheckOpen, setMicCheckOpen] = useState(false);
  const [micTestRunning, setMicTestRunning] = useState(false);
  const [micTestLevel, setMicTestLevel] = useState(0);
  const [meetingId, setMeetingId] = useState<string | null>(null);
  const meetingActive = meetingId !== null;
  const [meetingMode, setMeetingMode] = useState<CoreSettings["meeting_quick_record"] | null>(null);

  useEffect(() => {
    let mounted = true;
    // Subscribe first. Replay any transitions that arrived while checking the
    // active recording so a slow initial response cannot undo a start, pause or stop.
    let pending: MeetingUpdatedEvent[] | null = [];
    const listener = subscribeEvent("meeting:updated", event => {
      if (!mounted) return;
      pending?.push(event);
      setMeetingId(current => updateRecordingMeeting(current, event));
    });
    void listener.then(async () => {
      if (!mounted) return;
      const initial = await recordingMeetingId();
      if (!mounted || !pending) return;
      setMeetingId(pending.reduce(updateRecordingMeeting, initial));
      pending = null;
    }).catch(err => {
      pending = null;
      if (mounted) onNotify("warning", String(err));
    });
    return () => {
      mounted = false;
      void listener.then(unlisten => unlisten(), () => {});
    };
  }, [onNotify]);

  useEffect(() => {
    setMeetingMode(null);
    if (!meetingActive || settingsOpen) return;
    let current = true;
    void getCoreSettings().then(prefs => {
      if (current) setMeetingMode(prefs.meeting_quick_record);
    }).catch(err => { if (current) onNotify("warning", String(err)); });
    return () => { current = false; };
  }, [meetingActive, settingsOpen, onNotify]);

  // Inline Upload Queue (swaps in-place for record_deck + command_row)
  const [queue, setQueue] = useState<QueueItem[]>([]);
  const [batchRelation, setBatchRelation] = useState<BatchRelation>("separate");
  const [customRelationNote, setCustomRelationNote] = useState("");
  const [customCombine, setCustomCombine] = useState(false);
  const [uploadProfile, setUploadProfile] = useState("");
  const [decodeOnHost, setDecodeOnHost] = useState(false);
  useEffect(() => { setDecodeOnHost(false); }, [settings.selectedBackend, settings.remotePairedHost]);
  const uploadStarted = useRef<number | null>(null);
  const lastDisplayedUpload = useRef("");
  const stoppedUploads = useRef(new Set<string>());

  const saveBatchSettings = (patch: Partial<CoreSettings>) => {
    void patchCoreSettings(patch).catch((err) => onNotify("error", String(err)));
  };

  useEffect(() => {
    let mounted = true;
    void getCoreSettings().then((prefs) => {
      if (!mounted) return;
      setBatchRelation(prefs.transcript_batch_relation);
      setCustomRelationNote(prefs.transcript_batch_custom_instructions);
      setCustomCombine(prefs.transcript_batch_custom_combine);
    }).catch((err) => { if (mounted) onNotify("warning", String(err)); });
    return () => { mounted = false; };
  }, [onNotify]);
  const [dragState, setDragState] = useState<"idle" | "hover" | "reject">("idle");
  const [dropError, setDropError] = useState<string | null>(null);
  const [pickingFiles, setPickingFiles] = useState(false);
  const [uploadElapsedSec, setUploadElapsedSec] = useState(0);
  const [uploadDecodeSummary, setUploadDecodeSummary] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  // Collapsible Transcription output & Stats strip
  const [transcriptOpen, setTranscriptOpen] = useState(false);
  const [statsOpen, setStatsOpen] = useState(false);
  const [transcriptView, setTranscriptView] = useState<"fixed" | "raw">("fixed");
  const [lastResult, setLastResult] = useState<LastTranscriptResult | null>(null);
  const openResultId = transcriptOpen ? lastResult?.entryId : undefined;
  useEffect(() => {
    if (!openResultId) return;
    let revision = 0;
    const listener = subscribeEvent("history:changed", event => {
      if (event.entryId !== openResultId) return;
      const request = ++revision;
      if (event.action === "deleted") {
        setLastResult(prev => prev?.entryId === openResultId ? null : prev);
      } else if (event.action === "updated") {
        void getHistoryEntry(openResultId).then(entry => {
          if (!entry || request !== revision) return;
          setLastResult(prev => prev?.entryId === openResultId
            ? transcriptResult({ ...entry, dictationStats: prev.stats }) : prev);
        }).catch(() => undefined);
      }
    });
    return () => {
      revision++;
      void listener.then(unlisten => unlisten());
    };
  }, [openResultId]);
  const [copiedRecently, setCopiedRecently] = useState(false);

  const recordShortcut = settings.globalHotkeysEnabled ? shortcutLabel(settings.recordToggleHotkey) : "";
  const cancelShortcut = settings.globalHotkeysEnabled ? shortcutLabel(settings.cancelHotkey) : "";
  useEffect(() => {
    if (runtimeStatus?.ready) setSetupOpen(false);
  }, [runtimeStatus?.ready]);
  const isRecording = dictationState === "recording";
  const stopShortcut = stopHint(settings, activeProfile, handsFree);
  useEffect(() => {
    if (!isRecording) {
      if (dictationState === "idle") setActiveProfile(null);
      return;
    }
    // Entering Quick Record halfway through a hotkey recording misses its start event.
    let current = true;
    void getRecordingProfile().then(profile => {
      if (current) setActiveProfile(profile);
    }).catch(() => {});
    return () => { current = false; };
  }, [isRecording, dictationState, settings]);
  const isBusy = dictationState !== "idle" && !isRecording;
  const isUploading = queue.some((q) => q.status === "queued" || q.status === "transcribing");
  const live = isRecording || isBusy;
  const { canStart, locked, view } = quickRecordState({
    live, uploading: isUploading, meeting: meetingActive, engineOpen, files: queue.length > 0,
    unsaved: !!unsavedPreview && !queue.length, result: transcriptOpen ? lastResult?.source : undefined,
  });

  // A native file picker may return after a meeting or recording has started.
  const filesLocked = useRef(locked);
  useLayoutEffect(() => {
    filesLocked.current = locked;
    if (locked) {
      setDragState("idle");
      setMicCheckOpen(false);
      setMicTestRunning(false);
    }
    return () => { filesLocked.current = true; };
  }, [locked, micTestRunning]);

  const hasCompleted = queue.some((q) => q.status === "completed");
  const lockedBatch = isUploading || hasCompleted;
  const allCompleted = queue.length > 0 && queue.every((q) => q.status === "completed");

  // App owns speech readiness and subscribes to speech:status. Enumerate
  // devices and active uploads once, independent of model changes.
  useEffect(() => {
    let mounted = true;
    const load = async () => {
      try {
        const [devs, mods, rem, jobs] = await Promise.all([
          listAudioDevices().catch(() => [] as AudioDevice[]),
          listSpeechModels().catch(() => [] as SpeechModelInfo[]),
          getRemoteStatus().catch(() => null),
          listUploadJobs().catch(() => [] as UploadJob[]),
        ]);
        if (!mounted) return;
        setDevices(devs);
        setModels(mods);
        if (rem) {
          setRemoteStatus(rem);
        }
        // Only pull currently active upload jobs into the inline deck so idle Quick Record stays clean
        const activeJobs = jobs.filter(
          (j) => j.status === "queued" || j.status === "transcribing"
        );
        if (activeJobs.length > 0) {
          setQueue(
            activeJobs.map((j) => ({
              localId: j.id,
              jobId: j.id,
              fileName: j.fileName,
              fileSizeBytes: j.fileSizeBytes,
              durationSec: j.durationSec,
              status: j.status,
              progress: j.progress,
              transcript: j.transcript,
              rawTranscript: j.rawTranscript,
              combined: j.combined,
              error: j.error,
            }))
          );
        }
      } catch (err) {
        if (mounted) {
          onNotify("error", `Failed to load Quick Record state: ${String(err)}`);
        }
      }
    };
    void load();
    return () => {
      mounted = false;
    };
  }, [onNotify]);

  // Subscribe to backend events (audio:level, dictation:state, dictation:preview, upload:progress, remote:status_changed)
  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];
    void Promise.all([
      subscribeEvent("audio:level", (ev) => {
        if (!active) return;
        const clamped = Math.max(0, Math.min(1, ev.level));
        if (ev.source === "mic_test") {
          setMicTestLevel(clamped);
          return;
        }
        hasLiveLevelRef.current = true;
        setAudioLevel(clamped);
        if (micTestRunning) setMicTestLevel(clamped);
      }),
      subscribeEvent("dictation:state", ({ state, profile }) => {
        if (!active) return;
        onDictationStateChange(state);
        if (state === "recording") {
          setActiveProfile(profile ?? null);
          setEngineOpen(false);
          setTranscriptOpen(false);
          setLivePreview("");
        }
        if (state === "idle") {
          setLivePreview("");
          hasLiveLevelRef.current = false;
        }
      }),
      subscribeEvent("download:progress", ({ status }) => {
        if (status === "installed") {
          void listSpeechModels().then((fresh) => { if (active) setModels(fresh); });
        }
      }),
      subscribeEvent("openwhisper://history-added", (entry) => {
        if (!active || entry.source === "failed_recording") return;
        setLastResult(transcriptResult(entry));
        setTranscriptView("fixed");
        setTranscriptOpen(true);
      }),
      subscribeEvent("dictation:preview", ({ stable, tail, text }) => {
        if (!active) return;
        setLivePreview(text || [stable, tail].filter(Boolean).join(" "));
      }),
      subscribeEvent("upload:progress", (ev) => {
        if (!active || !ev?.jobId || stoppedUploads.current.has(ev.jobId)) return;
        setQueue((prev) =>
          prev.map((item) => {
            if (item.jobId !== ev.jobId || item.status === "stopped" ||
                item.status === "completed" || item.status === "failed") return item;
            return {
              ...item,
              status: ev.status,
              progress: ev.progress,
              fileSizeBytes: ev.fileSizeBytes ?? item.fileSizeBytes,
              durationSec: ev.durationSec ?? item.durationSec,
              combined: ev.combined ?? item.combined,
              transcript: ev.transcript ?? item.transcript,
              rawTranscript: ev.rawTranscript ?? item.rawTranscript,
              error: ev.error ?? item.error,
            };
          })
        );
      }),
      subscribeEvent("remote:status_changed", (status) => {
        if (!active) return;
        setRemoteStatus(status);
      }),
    ]).then((fns) => {
      if (!active) fns.forEach((f) => f());
      else unlisteners.push(...fns);
    });
    return () => {
      active = false;
      unlisteners.forEach((f) => f());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [micTestRunning]);

  // Recording elapsed timer + browser-preview fallback level
  useEffect(() => {
    if (!isRecording) {
      setAudioLevel(0);
      setElapsedSec(0);
      hasLiveLevelRef.current = false;
      return;
    }
    const started = Date.now();
    const timer = window.setInterval(() => {
      setElapsedSec(Math.floor((Date.now() - started) / 1000));
      if (!isTauriRuntime() && !hasLiveLevelRef.current) {
        const wave = 0.28 + Math.abs(Math.sin(Date.now() / 210)) * 0.4 + Math.random() * 0.2;
        setAudioLevel(Math.min(0.95, wave));
      }
    }, isTauriRuntime() ? 1000 : 100);
    return () => window.clearInterval(timer);
  }, [isRecording]);

  // Mic test fallback level animation in browser preview & cleanup on unmount
  useEffect(() => {
    if (!micTestRunning) {
      setMicTestLevel(0);
      return;
    }
    if (isTauriRuntime()) return;
    const timer = window.setInterval(() => {
      setMicTestLevel(0.22 + Math.abs(Math.sin(Date.now() / 240)) * 0.45 + Math.random() * 0.18);
    }, 110);
    return () => window.clearInterval(timer);
  }, [micTestRunning]);

  useEffect(() => {
    return () => {
      if (micTestRunning) {
        void stopMicTest().catch(() => {});
      }
    };
  }, [micTestRunning]);

  // Upload elapsed timer
  useEffect(() => {
    if (!isUploading) return;
    const started = Date.now();
    const timer = window.setInterval(() => {
      setUploadElapsedSec(Math.floor((Date.now() - started) / 1000));
    }, 500);
    return () => window.clearInterval(timer);
  }, [isUploading]);

  // Stage dropped/picked files into inline FileInfoCard / UploadQueue
  const stageFiles = useCallback(
    (inputs: UploadFileInput[], profileId?: string) => {
      if (filesLocked.current) return;
      const valid: UploadFileInput[] = [];
      const rejected: string[] = [];
      for (const item of inputs) {
        if (hasAcceptedExtension(item.fileName)) {
          valid.push(item);
        } else {
          rejected.push(item.fileName);
        }
      }
      if (rejected.length > 0) {
        setDragState("reject");
        setDropError(`Unsupported file type: ${rejected[0]}`);
        window.setTimeout(() => setDragState("idle"), 1800);
        onNotify("warning", `Skipped unsupported file: ${rejected[0]}`);
      } else {
        setDropError(null);
      }
      if (valid.length === 0) return;

      const added: QueueItem[] = valid.map((f, idx) => ({
        localId: `staged-${Date.now()}-${idx}-${Math.random().toString(36).slice(2, 6)}`,
        fileName: f.fileName,
        fileSizeBytes: f.fileSizeBytes,
        filePath: f.filePath ?? null,
        reading: isTauriRuntime() && !!f.filePath,
        status: "staged",
        progress: 0,
      }));
      setUploadDecodeSummary(null);
      setEngineOpen(false);
      setTranscriptOpen(false);
      setDecodeOnHost(false);
      if (profileId !== undefined || !queue.length || hasCompleted) setUploadProfile(profileId ?? "");
      if (hasCompleted) {
        for (const row of queue) {
          if (row.jobId) void removeUploadJob(row.jobId).catch(() => {});
        }
      }
      setQueue((prev) => hasCompleted ? added : [...prev, ...added]);
      // Limit each drop to one header probe at a time, including FFprobe processes.
      void (async () => {
        for (const item of added) {
          if (!item.reading || !item.filePath) continue;
          const info = await probeUploadFile(item.filePath).catch(() => null);
          setQueue((rows) => rows.map((row) => row.localId !== item.localId ? row : {
            ...row, ...info, reading: false, durationSec: row.durationSec ?? info?.durationSec,
          }));
        }
      })();
    },
    [onNotify, queue, hasCompleted]
  );

  // Native Tauri v2 OS drag-and-drop listener
  useEffect(() => {
    if (!isTauriRuntime() || locked) return;
    let active = true;
    let unlisten: (() => void) | null = null;
    void subscribeFileDrops(
      (hover) => { if (active) setDragState(hover ? "hover" : "idle"); },
      (files, x, y) => {
        if (!active) return;
        const tile = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-upload-profile]");
        stageFiles(files, tile?.dataset.uploadProfile);
      }
    )
      .then((fn) => {
        if (!active) fn();
        else unlisten = fn;
      })
      .catch(() => {
        // Fallback to browse button if webview drag-drop is unavailable
      });
    return () => {
      active = false;
      unlisten?.();
    };
  }, [stageFiles, locked]);

  const pairedRemote = settings.selectedBackend === "remote" && Boolean(settings.remotePairedHost);
  const reconnect = async () => {
    if (reconnecting) return;
    setReconnecting(true);
    try {
      const status = await reloadRuntime();
      onNotify(status.ready ? "success" : "warning",
        status.ready ? "Connected to the paired speech engine." : status.message);
    } catch (err) {
      onNotify("error", `Could not reconnect: ${String(err)}`);
    } finally {
      setReconnecting(false);
    }
  };

  // Dictation handlers (full try/catch; never stuck in "transcribing")
  const handleStartRecording = async (profileId?: string) => {
    if (runtimeStatus && !runtimeStatus.ready) {
      if (pairedRemote) return reconnect();
      onNotify("warning", runtimeStatus.message);
      if (settings.clientOnly && isLocalBackend(settings.selectedBackend)) {
        onOpenSettings("voice_model");
      } else if (!isLocalBackend(settings.selectedBackend)) {
        onOpenSettings(settings.selectedBackend === "remote" ? "remote_engine" : "api_keys");
      } else {
        setSetupOpen(true);
        setEngineOpen(true);
      }
      return;
    }
    try {
      if (micTestRunning) {
        await stopMicTest().catch(() => {});
        setMicTestRunning(false);
      }
      setEngineOpen(false);
      setTranscriptOpen(false);
      const next = await (profileId ? startProfileDictation(profileId) : startDictation());
      onDictationStateChange(next);
    } catch (err) {
      onNotify("error", `Could not start recording: ${String(err)}`);
      if (pairedRemote) setEngineOpen(true);
      const actual = await getDictationState().catch(() => "idle" as DictationState);
      onDictationStateChange(actual);
    }
  };

  const handleStopRecording = async () => {
    onDictationStateChange("transcribing");
    try {
      const res = await stopDictation();
      onDictationStateChange(res.state);
      if (res.entry) {
        setLastResult(transcriptResult(res.entry));
        setTranscriptView("fixed");
        setTranscriptOpen(true);
        onNotify("success", "Transcription complete and saved to History");
      }
    } catch (err) {
      const actual = await getDictationState().catch(() => "idle" as DictationState);
      onDictationStateChange(actual);
      onNotify("error", `Transcription failed: ${String(err)}`);
    }
  };

  const handleCancelRecording = async () => {
    try {
      const next = await cancelDictation();
      onDictationStateChange(next);
      onNotify("info", "Recording canceled");
    } catch (err) {
      const actual = await getDictationState().catch(() => "idle" as DictationState);
      onDictationStateChange(actual);
      onNotify("error", `Could not cancel recording: ${String(err)}`);
    }
  };

  const handleToggleMicTest = async () => {
    try {
      if (micTestRunning) {
        await stopMicTest();
        setMicTestRunning(false);
      } else {
        await startMicTest(settings.audioInputDeviceId);
        setMicTestRunning(true);
      }
    } catch (err) {
      setMicTestRunning(false);
      onNotify("error", `Microphone test failed: ${String(err)}`);
    }
  };

  const handleBrowseFiles = async () => {
    if (locked) return;
    if (isTauriRuntime()) {
      if (pickingFiles) return;
      setPickingFiles(true);
      try {
        const picked = await pickUploadFiles();
        if (picked.length > 0) {
          stageFiles(picked);
        }
      } catch (err) {
        onNotify("error", `Could not open file picker: ${String(err)}`);
      } finally {
        setPickingFiles(false);
      }
      return;
    }
    fileInputRef.current?.click();
  };

  const handleHtmlFileList = (fileList: FileList | null, profileId?: string) => {
    if (locked || !fileList || fileList.length === 0) return;
    const inputs: UploadFileInput[] = Array.from(fileList).map((f) => {
      const withPath = f as File & { path?: string };
      return {
        fileName: f.name,
        fileSizeBytes: f.size,
        filePath: typeof withPath.path === "string" && withPath.path.trim() ? withPath.path : null,
      };
    });
    if (isTauriRuntime() && inputs.some((item) => !item.filePath)) {
      onNotify("warning", "Click the drop zone to pick local files with filesystem paths.");
      return;
    }
    stageFiles(inputs, profileId);
  };

  const handleHtmlDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    setDragState("idle");
    handleHtmlFileList(e.dataTransfer.files);
  };

  const handleStartUploadTranscribe = async () => {
    if (locked) return;
    const toProcess = queue.filter((q) => q.status === "staged" || q.status === "failed" || q.status === "stopped");
    if (toProcess.length === 0) return;
    uploadStarted.current = Date.now();
    stoppedUploads.current.clear();
    setTranscriptOpen(false);
    for (const item of toProcess) {
      if (item.jobId) void removeUploadJob(item.jobId).catch(() => {});
    }
    const requests = new Map(toProcess.map((item) => [item.localId, crypto.randomUUID()]));
    setQueue((rows) => rows.map((row) => {
      const request = requests.get(row.localId);
      return request ? { ...row, jobId: "upl-" + request, status: "queued", progress: 0, error: undefined } : row;
    }));
    setUploadElapsedSec(0);
    setUploadDecodeSummary(null);

    try {
      const createdJobs = await enqueueUploadFiles(
        toProcess.map((item) => ({
          requestId: requests.get(item.localId),
          fileName: item.fileName,
          fileSizeBytes: item.fileSizeBytes,
          filePath: item.filePath ?? null,
        })),
        settings.selectedModelId,
        {
          relation: toProcess.length > 1 && !hasCompleted ? batchRelation : "separate",
          customInstructions: customRelationNote.trim(),
          customCombine,
          profileId: uploadProfile,
          decodeOnHost: settings.selectedBackend === "remote" && decodeOnHost,
        }
      );

      const byId = new Map(createdJobs.map((job) => [job.id, job]));
      setQueue((rows) => rows.map((item) => {
        if (!item.jobId || item.jobId !== "upl-" + requests.get(item.localId) || item.status === "stopped") return item;
        const job = byId.get(item.jobId);
        return job ? { ...item, ...job } : { ...item, status: "stopped" };
      }));
      if (createdJobs.length < toProcess.length || createdJobs.some((job) => stoppedUploads.current.has(job.id))) return;
      const failed = createdJobs.find((job) => job.status === "failed");
      if (failed) onNotify("error", failed.error || "File transcription failed.");
      else if (!createdJobs.some((job) => job.transcript)) onNotify("info", "No speech detected in these files.");

    } catch (err) {
      setQueue((rows) => rows.map((row) =>
        requests.has(row.localId) && row.jobId === "upl-" + requests.get(row.localId) && row.status !== "stopped"
          ? { ...row, status: "failed", error: String(err) } : row));
      onNotify("error", `Could not start file transcription: ${String(err)}`);
    }
  };

  const handleStopUploads = async () => {
    const activeItems = queue.filter((q) => q.status === "queued" || q.status === "transcribing");
    const ids = activeItems.flatMap((item) => item.jobId ? [item.jobId] : []);
    ids.forEach((id) => stoppedUploads.current.add(id));
    setQueue((prev) =>
      prev.map((q) =>
        q.status === "queued" || q.status === "transcribing"
          ? { ...q, status: "stopped" }
          : q
      )
    );
    await Promise.all(ids.map((id) => removeUploadJob(id).catch(() => false)));
  };

  const handleRemoveQueueItem = async (item: QueueItem) => {
    if (item.jobId) {
      await removeUploadJob(item.jobId).catch(() => {});
    }
    setQueue((prev) => prev.filter((q) => q.localId !== item.localId));
  };

  const handleClearQueue = async () => {
    for (const item of queue) {
      if (item.jobId) {
        await removeUploadJob(item.jobId).catch(() => {});
      }
    }
    setQueue([]);
    setTranscriptOpen(false);
    setUploadDecodeSummary(null);
  };

  const handleMoveQueueItem = (index: number, delta: -1 | 1) => {
    const target = index + delta;
    if (target < 0 || target >= queue.length) return;
    setQueue((prev) => {
      const next = [...prev];
      [next[index], next[target]] = [next[target], next[index]];
      return next;
    });
  };

  const handleCopyText = async (text: string, label = "Transcript") => {
    if (!text.trim()) return;
    try {
      await navigator.clipboard.writeText(text);
      setCopiedRecently(true);
      window.setTimeout(() => setCopiedRecently(false), 1500);
      onNotify("success", `${label} copied to clipboard`);
    } catch {
      onNotify("warning", "Clipboard unavailable in this context");
    }
  };

  const handleScanLan = async () => {
    if (scanningHosts) return;
    setScanningHosts(true);
    try {
      const hosts = await scanRemoteHosts(true);
      setDiscoveredHosts(hosts);
      onNotify(
        "info",
        hosts.length > 0
          ? `Found ${hosts.length} OpenWhisper host${hosts.length > 1 ? "s" : ""} on LAN`
          : "No OpenWhisper hosts found on LAN"
      );
    } catch (err) {
      onNotify("error", `LAN scan failed: ${String(err)}`);
    } finally {
      setScanningHosts(false);
    }
  };

  const handleSettingPatch = async (patch: Partial<AppSettings>) => {
    try {
      await onUpdateSettings(patch);
    } catch (err) {
      onNotify("error", `Could not save setting: ${String(err)}`);
    }
  };

  const localModels = useMemo(
    () => models.filter((m) => isLocalBackend(m.backend)),
    [models]
  );

  const selectedDevice = useMemo(
    () =>
      devices.find((d) => d.id === settings.audioInputDeviceId) ??
      devices.find((d) => d.isDefault) ??
      devices[0] ??
      null,
    [devices, settings.audioInputDeviceId]
  );

  const [profileLibrary, setProfileLibrary] = useState<CleanupProfileLibrary>({
    profiles: [],
    selectedId: "",
  });
  // Settings edits the same library, and every save there updates `settings`.
  useEffect(() => {
    let current = true;
    void listCleanupProfiles().then(library => {
      if (current) setProfileLibrary(library);
    }).catch(() => {});
    return () => { current = false; };
  }, [settings]);

  const shownTranscript = useMemo(() => {
    if (isRecording || isBusy) return livePreview;
    if (!lastResult) return "";
    if (transcriptView === "raw" && lastResult.rawText) return lastResult.rawText;
    return lastResult.text;
  }, [isRecording, isBusy, livePreview, lastResult, transcriptView]);

  const [retrySeconds, setRetrySeconds] = useState(0);
  useEffect(() => {
    if (!remoteStatus?.retryAfterMs || settings.selectedBackend !== "remote") {
      setRetrySeconds(0);
      return;
    }
    const deadline = performance.now() + remoteStatus.retryAfterMs;
    const tick = () => {
      const left = Math.max(0, Math.ceil((deadline - performance.now()) / 1000));
      setRetrySeconds(left);
      if (left === 0) window.clearInterval(timer);
    };
    const timer = window.setInterval(tick, 1000);
    tick();
    return () => window.clearInterval(timer);
  }, [remoteStatus, settings.selectedBackend]);

  const statusSummaryText = useMemo(() => {
    if (dictationState === "recording") return "Recording in progress...";
    if (dictationState === "transcribing") {
      return activity?.waitingForRoom ? "Waiting for the host…" : "Transcribing...";
    }
    if (dictationState === "cleaning_up") return "Cleaning up...";
    if (dictationState === "pasting") return "Pasting...";
    if (settings.selectedBackend === "remote") {
      if (!settings.remotePairedHost) return "Not paired with a remote host";
      if (remoteStatus?.reconnecting) return "Reconnecting…";
      if (retrySeconds > 0 && !remoteStatus?.connected) return `Reconnecting in ${retrySeconds}s`;
      return runtimeStatus?.ready && remoteStatus?.connected !== false ? `Running on ${settings.remotePairedHost}` : "Waiting for the paired computer";
    }
    if (settings.selectedBackend === "openai_api") {
      return `OpenAI Speech API | ${settings.selectedModelId}`;
    }
    if (!runtimeStatus?.ready) return runtimeStatus?.message || "Checking speech engine…";
    const device = runtimeStatus.deviceActive.toUpperCase();
    return "Ready to record · " + (device === "VULKAN" ? "Vulkan GPU" : device);
  }, [
    dictationState,
    runtimeStatus,
    remoteStatus,
    activity?.waitingForRoom,
    retrySeconds,
    localModels,
    settings.computeDevice,
    settings.remotePairedHost,
    settings.selectedBackend,
    settings.selectedModelId,
  ]);

  const statusDotClass = useMemo(() => {
    if (dictationState === "recording") return "ow-status-dot ow-status-dot--pulse";
    if (dictationState === "transcribing" || dictationState === "cleaning_up") {
      return "ow-status-dot ow-status-dot--accent ow-status-dot--pulse";
    }
    if (runtimeStatus && !runtimeStatus.ready) {
      return "ow-status-dot ow-status-dot--warning";
    }
    return "ow-status-dot";
  }, [dictationState, runtimeStatus]);

  const completedText = useMemo(() => uploadText(queue), [queue]);
  useEffect(() => {
    if (isUploading || !completedText) return;
    const completed = queue.filter((item) => item.status === "completed");
    const key = completed.map((item) => item.jobId).join(",");
    if (key === lastDisplayedUpload.current) return;
    lastDisplayedUpload.current = key;
    const elapsed = uploadStarted.current === null ? 0 : (Date.now() - uploadStarted.current) / 1000;
    const raw = uploadText(queue, true);
    setLastResult({
      title: completed.length === 1 ? completed[0].fileName : completed.length + " files",
      text: completedText,
      rawText: raw !== completedText ? raw : null,
      durationSec: completed.reduce((sum, item) => sum + (item.durationSec ?? 0), 0),
      fileSizeBytes: completed.reduce((sum, item) => sum + item.fileSizeBytes, 0),
      transcriptionTimeSec: elapsed,
      wordCount: completed.flatMap((item) => item.transcript?.trim().split(/\s+/) ?? []).filter(Boolean).length,
      engineLabel: runtimeStatus?.loadedModelName ?? settings.selectedModelId,
      source: "upload",
    });
    setTranscriptView("fixed");
    setTranscriptOpen(true);
    if (elapsed) setUploadDecodeSummary("Transcribed in " + elapsed.toFixed(1) + "s");
  }, [isUploading, completedText, queue, runtimeStatus?.loadedModelName, settings.selectedModelId]);

  const activeUploadIndex = queue.findIndex((q) => q.status === "transcribing" && q.progress < 95);
  const activeUploadItem = activeUploadIndex >= 0 ? queue[activeUploadIndex] : queue.find((q) => q.status === "queued") ?? queue.at(-1);
  const uploadStage = activeUploadItem?.progress === 95 ? "Finishing" :
    activeUploadItem?.status === "queued" ? "Preparing" : "Transcribing";
  const overallProgress =
    queue.length === 0
      ? 0
      : Math.round(
          queue.reduce((acc, item) => acc + (item.status === "completed" ? 100 : item.progress), 0) /
            queue.length
        );

  const wpm =
    lastResult && lastResult.durationSec > 0
      ? Math.round((lastResult.wordCount / lastResult.durationSec) * 60)
      : 0;

  const selectedModel = models.find((m) => m.id === settings.selectedModelId);
  const selectedProfile = profileLibrary.profiles.find((p) => p.id === profileLibrary.selectedId);
  const previewReason = previewUnavailableReason(settings, models, runtimeStatus);
  const previewAvailable = !meetingActive && !previewReason;
  const shownProfile = live ? activeProfile : selectedProfile ?? (settings.cleanupEnabled ? STANDARD_CLEANUP : null);
  const [restyling, setRestyling] = useState<string | null>(null);
  const [restyleError, setRestyleError] = useState("");
  const invalidateRestyle = useRef<(() => void) | null>(null);
  useLayoutEffect(() => {
    setRestyling(null);
    setRestyleError("");
    return () => {
      invalidateRestyle.current?.();
      invalidateRestyle.current = null;
    };
  }, [lastResult, transcriptOpen, live, engineOpen]);

  const styles = [STANDARD_CLEANUP, ...profileLibrary.profiles].filter(
    profile => profile.id !== lastResult?.profile?.id
  );
  const restyle = (id: string) => {
    const profile = styles.find(p => p.id === id);
    if (!lastResult?.entryId || !profile || restyling) return;
    const original = lastResult.rawText ?? lastResult.text;
    invalidateRestyle.current?.();
    setRestyleError("");
    setRestyling(id === STANDARD_CLEANUP.id ? "Cleaning up…" : "Rewriting as " + profile.name + "…");
    invalidateRestyle.current = requestRestyle(lastResult.entryId, id, text => {
      setLastResult(prev => prev === lastResult ? {
        ...lastResult, text, rawText: text !== original ? original : null, profile,
        wordCount: text.trim().split(/\s+/).length,
      } : prev);
      setTranscriptView("fixed");
    }, message => {
      setRestyleError(message);
      setRestyling(null);
    });
  };
  const toggleMicCheck = () => {
    if (micCheckOpen && micTestRunning) setMicTestRunning(false);
    setMicCheckOpen(!micCheckOpen);
  };
  const remoteReady = pairedRemote && runtimeStatus?.backend === "remote" && runtimeStatus.ready && (remoteStatus?.connected ?? true);
  const remoteModel = remoteReady ? remoteStatus?.linkEngine || runtimeStatus.loadedModelName || runtimeStatus.loadedModelId : null;
  const hardware = remoteHardware(remoteStatus?.linkDevice ?? runtimeStatus?.deviceActive,
    remoteStatus?.linkComputeType, remoteStatus?.linkGpuName, remoteStatus?.linkGpuMemoryMib);
  const primaryReconnect = pairedRemote && runtimeStatus?.ready === false && canStart;
  const showUnsaved = !live && view === "recording";
  const scrollRef = useStudioScroll(view);
  const previewRef = useRef<HTMLDivElement>(null);
  const followPreview = useRef(true);
  useLayoutEffect(() => {
    if (!live) followPreview.current = true;
    const el = previewRef.current;
    if (el && followPreview.current) el.scrollTop = el.scrollHeight;
  }, [live, shownTranscript]);

  return (
    <div className="ow-tab-scroll" ref={scrollRef} data-view={view}>
      <div id="quickRecordContent" className="ow-studio-split">
        <aside className="ow-qr-column" aria-label="Quick Record controls">
          {isRecording ? (
            <div className="ow-qr-record-subrow">
              <button type="button" className="ow-cta-danger" onClick={() => void handleStopRecording()}>
                <span>Stop · {formatDurationSec(elapsedSec)}</span>
                {stopShortcut && !stopShortcut.release && <kbd className="ow-keycap ow-keycap--on-btn">{stopShortcut.key}</kbd>}
              </button>
              <button type="button" className="ow-cta-warning" aria-label="Cancel"
                aria-description={cancelShortcut || undefined} onClick={() => void handleCancelRecording()}>
                Cancel
                {cancelShortcut && <kbd className="ow-keycap ow-keycap--on-btn">{cancelShortcut}</kbd>}
              </button>
            </div>
          ) : (
            <button id="successButton" type="button" className="ow-cta-success"
              disabled={reconnecting || !canStart} onClick={() => void handleStartRecording()}>
              {reconnecting ? "Connecting…" : isBusy ? statusSummaryText : runtimeStatus && !runtimeStatus.ready
                ? pairedRemote ? "Reconnect" : "Set up speech engine" : "Start Recording"}
              {!isBusy && runtimeStatus?.ready && recordShortcut && <kbd className="ow-keycap ow-keycap--on-btn">{settings.recordMode === "hold" ? "Hold " : ""}{recordShortcut}</kbd>}
            </button>
          )}
          <div className="ow-qr-format">
            <AudioLines size={16} />
            <strong>{shownProfile?.name || "Plain dictation"}</strong>
            {isRecording && handsFree ? (
              <span role="status">{handsFreeHint(stopShortcut?.key)}</span>
            ) : isRecording && stopShortcut?.release ? (
              <span>· Release <kbd className="ow-keycap">{stopShortcut.key}</kbd> to stop</span>
            ) : <span>· AI cleanup {shownProfile ? "on" : "off"}</span>}
          </div>

          <section className="ow-qr-engine-card ow-qr-engine-summary">
            <div className="ow-studio-row">
              <span className="ow-qr-format"><AudioLines size={17} /> Transcription model</span>
              <button type="button" className="ow-studio-link" aria-label="Change the speech engine"
                aria-expanded={engineOpen} disabled={!canStart}
                onClick={() => setEngineOpen(!engineOpen)}>
                {engineOpen ? "Done" : "Change"}
              </button>
            </div>
            <strong>{settings.selectedBackend === "remote" ? remoteModel || settings.remotePairedHost || "Remote computer"
              : selectedModel?.name || CLOUD_MODELS.find((m) => m.id === settings.selectedModelId)?.label || settings.selectedModelId}</strong>
            {remoteReady && (
              <div className="ow-qr-link">
                <div className="ow-qr-link__heading">
                  <span>Remote host</span>
                  <span className="ow-qr-link__connected">●  Connected</span>
                </div>
                <div className="ow-qr-link__diagram">
                  <Laptop size={26} />
                  <span>{remoteStatus?.viaTailscale ? "Tailscale" : "Local network"}</span>
                  <Server size={26} />
                  <RemoteLinkWire connected activity={activity} beat={remoteStatus?.linkBeat} />
                  <span>This PC</span>
                  <span>{remoteStatus?.linkLatencyMs != null
                    ? (remoteStatus.linkLatencyMs || "<1") + " ms latency" : ""}</span>
                  <span title={settings.remotePairedHost ?? undefined}>{settings.remotePairedHost}</span>
                </div>
                {hardware.gpu && (
                  <div className="ow-qr-link__compute">
                    <span>GPU</span><span title={hardware.gpu}>{hardware.gpu}</span>
                  </div>
                )}
                {hardware.memory && (
                  <div className="ow-qr-link__compute">
                    <span>GPU memory</span><span>{hardware.memory}</span>
                  </div>
                )}
                {hardware.compute && (
                  <div className="ow-qr-link__compute">
                    <span>Compute</span><span>{hardware.compute}</span>
                  </div>
                )}
              </div>
            )}
            {!remoteReady && (
              <button type="button" className="ow-qr-status-lead" disabled={locked}
                title={`Test ${selectedDevice?.name || "microphone"}`} aria-expanded={micCheckOpen}
                onClick={toggleMicCheck}>
                <span className={statusDotClass} />
                {statusSummaryText}
              </button>
            )}
          </section>

          {meetingActive && !isRecording && (
            <section className="ow-qr-engine-card" aria-label="Meeting microphone">
              <span role="status">{meetingMicHint(meetingMode)}</span>
              <button type="button" className="ow-studio-link" onClick={() => onOpenSettings("meeting_voice")}>
                Meeting mic settings…
              </button>
            </section>
          )}
          {!meetingActive && <section className="ow-qr-engine-card" aria-label="Recording options">
            <div className="ow-studio-row">
              <button className="ow-qr-mic-button" type="button" disabled={locked}
                aria-label="Test microphone" aria-expanded={micCheckOpen}
                title={`Test ${selectedDevice?.name || "microphone"}`}
                onClick={toggleMicCheck}>
                <Mic size={15} /> Microphone
              </button>
              <select
                className="ow-qr-select"
                aria-label="Microphone device"
                value={settings.audioInputDeviceId ?? ""}
                disabled={locked}
                onChange={(e) =>
                  void handleSettingPatch({
                    audioInputDeviceId: e.target.value || null,
                  })
                }
              >
                <option value="">System default</option>
                {devices.map((d) => (
                  <option key={d.id} value={d.id}>
                    {d.name}
                    {d.isConnected ? "" : " (Disconnected)"}
                  </option>
                ))}
              </select>
            </div>
            <label className="ow-studio-row">
              <Globe size={15} /> Language
              <select className="ow-qr-select" value={settings.language} aria-label="Dictation language"
                disabled={locked || settings.languageOptions.length < 2}
                onChange={(e) => {
                  const code = e.target.value;
                  const host = settings.selectedBackend === "remote" || settings.selectedBackend === "openai_api";
                  if (code === "auto" && !host) {
                    void handleSettingPatch({ language: "auto" });
                  } else {
                    void handleSettingPatch({ activeLanguage: code === "auto" ? "" : code });
                  }
                }}>
                {settings.languageOptions.map((code) => (
                  <option key={code} value={code}>{formatLanguageLabel(code)}</option>
                ))}
                {(settings.languageOptions.length !== 1 || settings.language === "auto") && (
                  <option value="auto">{settings.selectedBackend === "remote" ? "Host default" : "Auto-detect"}</option>
                )}
              </select>
            </label>
            <hr className="ow-studio-rule" />
            <div className="ow-studio-row" title={previewReason || undefined}>
              Live preview
              <Switch label="Live preview" checked={previewAvailable && settings.streamingEnabled}
                disabled={locked || !previewAvailable} onChange={(streamingEnabled) => void handleSettingPatch({ streamingEnabled })} />
            </div>
            <div className="ow-studio-row" title="Remove speaker playback from the recording. Live preview pauses while this is on.">
              Echo cancel
              <Switch label="Echo cancel" checked={settings.echoCancellation} disabled={locked}
                onChange={(echoCancellation) => void handleSettingPatch({ echoCancellation })} />
            </div>
          </section>}
          {micCheckOpen && !locked && (
            <div className="ow-qr-mic-check">
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => void handleToggleMicTest()}>
                <Mic size={13} /> {micTestRunning ? "Stop check" : "Test microphone"}
              </button>
              <AudioLevelMeter level={micTestLevel} active={micTestRunning} height={28} bars={24} label="Microphone level" />
            </div>
          )}
          {!live && !isUploading && (
              <div
                id="dropZone"
                className={`ow-qr-dropzone ${
                  dragState === "hover"
                    ? "ow-qr-dropzone--drag"
                    : dragState === "reject"
                      ? "ow-qr-dropzone--reject"
                      : ""
                }`}
                role="button"
                tabIndex={locked ? -1 : 0}
                aria-disabled={locked}
                aria-label="Drop audio or video files, or click to browse"
                onClick={() => void handleBrowseFiles()}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    void handleBrowseFiles();
                  }
                }}
                onDragOver={(e) => {
                  e.preventDefault();
                  if (locked) e.dataTransfer.dropEffect = "none";
                  else setDragState("hover");
                }}
                onDragLeave={() => setDragState("idle")}
                onDrop={handleHtmlDrop}
              >
                <input
                  ref={fileInputRef}
                  disabled={locked}
                  type="file"
                  onClick={(e) => e.stopPropagation()}
                  multiple
                  accept="audio/*,video/*,.wav,.mp3,.m4a,.ogg,.flac,.wma,.mp4,.mkv,.webm"
                  style={{ display: "none" }}
                  onChange={(e) => {
                    handleHtmlFileList(e.target.files);
                    e.target.value = "";
                  }}
                />
                <div className="ow-qr-dropzone-icon">
                  <UploadCloud size={18} />
                </div>
                <div>
                  <div className="ow-qr-dropzone-title">{pickingFiles ? "Choosing files…" : <>Drop audio here or <span>browse</span></>}</div>
                  <div className="ow-qr-dropzone-sub">{locked ? "Available after the meeting" : dropError || "Drop on a profile to use it"}</div>
                </div>
              </div>
          )}
        </aside>

        <main className="ow-studio-stage ow-qr-stage" aria-label="Quick Record"
          onDragOverCapture={locked ? event => {
            event.preventDefault();
            event.stopPropagation();
            event.dataTransfer.dropEffect = "none";
          } : undefined}>
          {live ? (
            <section className="ow-qr-listening">
              <div className="ow-stage__head">
                <h2 className="ow-stage-heading">{isRecording ? activeProfile?.name || "Listening" : statusSummaryText}</h2>
                {dictationState === "transcribing" && (
                  <button type="button" className="ow-studio-link" aria-label="Cancel"
                    onClick={() => void handleCancelRecording()}>
                    Cancel{cancelShortcut && <kbd className="ow-keycap">{cancelShortcut}</kbd>}
                  </button>
                )}
              </div>
              {activity?.waitingForRoom && <div className="ow-muted" role="status">
                {isRecording ? "The host is busy. Recording continues on this computer." :
                  "The host is busy. OpenWhisper will try again automatically."}
              </div>}
              {isRecording && <AudioLevelMeter level={audioLevel} active height={44} bars={36}
                label={formatDurationSec(elapsedSec)} />}
              <div className="ow-selectable ow-qr-live-text" ref={previewRef}
                role="region" aria-label="Live transcript" tabIndex={0}
                onScroll={({ currentTarget: el }) => {
                  followPreview.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
                }}>{shownTranscript || (isRecording && (settings.streamingEnabled && previewAvailable
                ? "Your words appear here as you speak." : "Your words appear here when you stop."))}</div>
            </section>
          ) : showUnsaved ? (
            <section className="ow-qr-listening" aria-label="Unsaved live preview">
              <div className="ow-stage__head">
                <h2 className="ow-stage-heading">Live preview</h2>
                <button type="button" className="ow-studio-link" onClick={onDismissPreview}>Done</button>
              </div>
              <div className="ow-muted" role="status">
                The final transcript was empty. You can copy these words before starting another recording.
              </div>
              <div className="ow-selectable ow-qr-live-text" tabIndex={0}>{unsavedPreview}</div>
              <div className="ow-stage__head">
                <span className="ow-muted">Not saved to History</span>
                <button type="button" className="ow-btn ow-btn--neutral"
                  onClick={() => void handleCopyText(unsavedPreview, "Live preview")}>
                  <Copy size={15} /> Copy preview
                </button>
              </div>
            </section>
          ) : engineOpen ? (
            <section id="engineCard" className="ow-stage" aria-label="Speech engine controls">
              <div className="ow-stage__head">
                <h2 className="ow-stage-heading">Transcription model</h2>
                <button type="button" className="ow-studio-link" onClick={() => setEngineOpen(false)}>Done</button>
              </div>
              <div className="ow-qr-source-top">
                <SegmentedControl<SpeechBackendId>
                  compact
                  fullWidth
                  ariaLabel="Speech engine source"
                  value={isLocalBackend(settings.selectedBackend) ? "parakeet" : settings.selectedBackend}
                  onChange={(backend) => {
                    if (backend === "parakeet") {
                      if (isLocalBackend(settings.selectedBackend)) return;
                      const installed = localModels.find((m) => m.installed);
                      if (installed) {
                        void handleSettingPatch({
                          selectedBackend: installed.backend as SpeechBackendId,
                          selectedModelId: installed.id,
                        });
                        return;
                      }
                      void handleSettingPatch({ selectedBackend: "parakeet_unified", selectedModelId: "parakeet-unified-en" });
                      return;
                    }
                    void handleSettingPatch({
                      selectedBackend: backend,
                      ...(backend === "openai_api" ? { selectedModelId: CLOUD_MODELS[0].id } : {}),
                    });
                  }}
                  options={[
                    ...(!settings.clientOnly ? [{ value: "parakeet" as const, label: "Local", disabled: locked }] : []),
                    { value: "openai_api", label: "Cloud API", disabled: locked },
                    {
                      value: "remote",
                      label: "Remote computer",
                      disabled: locked,
                      indicator:
                        discoveredHosts.length > 0 &&
                        !remoteStatus?.pairedHostName &&
                        !settings.remotePairedHost,
                    },
                  ]}
                />
              </div>

              {/* Source-specific fields */}
              {!settings.clientOnly && isLocalBackend(settings.selectedBackend) && (
                <div className="ow-qr-fields-row ow-qr-fields-row--local">
                  <label className="ow-qr-field">
                    <span className="ow-qr-field-label">Model</span>
                    <select
                      id="engineField"
                      className="ow-qr-select"
                      value={settings.selectedModelId}
                      disabled={locked}
                      onChange={(e) => {
                        const id = e.target.value;
                        const backend = localModels.find((m) => m.id === id)?.backend;
                        void handleSettingPatch({
                          selectedModelId: id,
                          ...(backend ? { selectedBackend: backend as SpeechBackendId } : {}),
                        });
                      }}
                    >
                      {(localModels.length > 0
                        ? localModels
                        : [
                            {
                              id: settings.selectedModelId,
                              name: settings.selectedModelId,
                              installed: true,
                            },
                          ]
                      ).map((m) => (
                        <option key={m.id} value={m.id} disabled={!m.installed}>
                          {m.name}
                          {m.installed ? "" : " (Download in Settings)"}
                        </option>
                      ))}
                    </select>
                  </label>

                  <div className="ow-qr-field">
                    <span className="ow-qr-field-label">Engine</span>
                    <button type="button" className="ow-qr-select ow-qr-engine-name"
                      title="Models and engines" onClick={() => onOpenSettings("voice_model")}>
                      {usesTranscribeCpp(settings.selectedBackend) ? "transcribe.cpp" : "NeMo-Speech.cpp"}
                    </button>
                  </div>

                  <label className="ow-qr-field">
                    <span className="ow-qr-field-label">Device</span>
                    <select
                      className="ow-qr-select"
                      value={settings.computeDevice}
                      disabled={locked}
                      onChange={(e) =>
                        void handleSettingPatch({
                          computeDevice: e.target.value as SpeechComputeDevice,
                        })
                      }
                    >
                      <option value="auto">Auto</option>
                      {!usesTranscribeCpp(settings.selectedBackend) && <option value="cuda">CUDA</option>}
                      <option value="vulkan">Vulkan</option>
                      <option value="cpu">CPU</option>
                    </select>
                  </label>

                </div>
              )}

              {settings.selectedBackend === "openai_api" && (
                <div className="ow-qr-fields-row">
                  <label className="ow-qr-field">
                    <span className="ow-qr-field-label">Cloud model</span>
                    <select
                      className="ow-qr-select"
                      value={
                        CLOUD_MODELS.some((m) => m.id === settings.selectedModelId)
                          ? settings.selectedModelId
                          : CLOUD_MODELS[0].id
                      }
                      disabled={locked}
                      onChange={(e) => void handleSettingPatch({ selectedModelId: e.target.value })}
                    >
                      {CLOUD_MODELS.map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.label}
                        </option>
                      ))}
                    </select>
                  </label>


                  <div className="ow-qr-field">
                    <span className="ow-qr-field-label">Credentials</span>
                    <button
                      type="button"
                      className="ow-btn ow-btn--neutral ow-btn--sm"
                      style={{ height: "32px" }}
                      onClick={() => onOpenSettings("api_keys")}
                    >
                      API keys…
                    </button>
                  </div>
                </div>
              )}

              {pairedRemote && (remoteReady || remoteStatus?.connected) && (
                <PairedEngineControls key={remoteStatus?.pairedFingerprint ?? settings.remotePairedHost}
                  runtime={runtimeStatus} connected={remoteStatus?.connected} computeType={remoteStatus?.linkComputeType}
                  disabled={locked || reconnecting}
                  onManage={() => {setEngineOpen(false);onOpenSettings("remote_models");}}/>
              )}
              {settings.selectedBackend === "remote" && (
                <div className="ow-qr-remote-box">
                  {remoteStatus?.pairedHostName || settings.remotePairedHost ? (
                    <>
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontWeight: 700, fontSize: "0.9rem" }}>
                          {remoteStatus?.pairedHostName || settings.remotePairedHost}
                        </div>
                        <div className="ow-muted" style={{ fontSize: "0.8rem" }}>
                          {remoteStatus?.pairedHostAddress || settings.remoteHostAddress} ·{" "}
                          {remoteStatus?.connected || settings.remoteConnected
                            ? "Connected"
                            : "Waiting for host"}
                        </div>
                      </div>
                      {!primaryReconnect && (
                        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                          disabled={locked || reconnecting} onClick={() => void reconnect()}>
                          {reconnecting ? "Connecting…" : "Reconnect"}
                        </button>
                      )}
                      <button
                        type="button"
                        className="ow-btn ow-btn--neutral ow-btn--sm"
                        onClick={() => onOpenSettings("remote_engine")}
                      >
                        Manage pairing
                      </button>
                    </>
                  ) : (
                    <>
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontWeight: 700, fontSize: "0.9rem" }}>
                          No remote computer paired
                        </div>
                        <div className="ow-muted" style={{ fontSize: "0.8rem" }}>
                          {discoveredHosts.length > 0
                            ? `Discovered ${discoveredHosts.map((h) => h.name).join(", ")}`
                            : "Transcribe on another computer on your LAN or Tailscale."}
                        </div>
                      </div>
                      <div className="ow-row" style={{ gap: "6px" }}>
                        <button
                          type="button"
                          className="ow-btn ow-btn--neutral ow-btn--sm"
                          disabled={locked || scanningHosts}
                          onClick={() => void handleScanLan()}
                        >
                          <Wifi size={13} />
                          {scanningHosts ? "Scanning…" : "Scan LAN"}
                        </button>
                        <button
                          type="button"
                          className="ow-btn ow-btn--primary ow-btn--sm"
                          onClick={() => onOpenSettings("remote_engine")}
                        >
                          Pair…
                        </button>
                      </div>
                    </>
                  )}
                </div>
              )}
              <div className="ow-stage__head">
                <span className="ow-muted">{statusSummaryText}</span>
                {!settings.clientOnly && !pairedRemote && <button type="button" className="ow-studio-link" onClick={() => onOpenSettings("downloads")}>
                  Downloads
                </button>}
              </div>
              {!settings.clientOnly && setupOpen && !locked && !runtimeStatus?.ready && isLocalBackend(settings.selectedBackend) && (
                <SpeechSetup settings={settings} onSettings={() => onOpenSettings("downloads")} />
              )}
              {remoteStatus?.hostModeEnabled && remoteStatus.connectedClients.length > 0 && (
                <span className="ow-pill ow-pill--success">
                  Sharing with {remoteStatus.connectedClients.map((c) => c.name).join(", ")}
                </span>
              )}
            </section>
          ) : (
            <>
              {view === "upload" && (
                <fieldset id="uploadFileCard" className="ow-upload-card" aria-label="Upload file queue" disabled={meetingActive}>
                  {queue.length === 1 ? (
                    <div className="ow-upload-single-row">
                      <div className="ow-upload-file-icon">
                        <FileAudio size={20} />
                      </div>
                      <div className="ow-upload-file-meta">
                        <div className="ow-upload-file-name" title={queue[0].fileName}>
                          {queue[0].fileName}
                        </div>
                        <UploadDetails item={queue[0]} cloud={settings.selectedBackend === "openai_api"} />
                        <div className="ow-upload-meta-chips">
                          {queue[0].status === "completed" && (
                            <span className="ow-pill ow-pill--success">Done</span>
                          )}
                          {queue[0].status === "failed" && (
                            <span className="ow-pill ow-pill--danger">Failed</span>
                          )}
                        </div>
                      </div>
                      {!isUploading && !allCompleted && <div className="ow-row" style={{ gap: "6px" }}>
                        <button
                          type="button"
                          className="ow-btn ow-btn--ghost ow-btn--sm"
                          disabled={lockedBatch}
                          onClick={() => void handleBrowseFiles()}
                        >
                          <Plus size={13} />
                          Add
                        </button>
                        <button
                          type="button"
                          className="ow-btn ow-btn--ghost ow-btn--sm"
                          disabled={isUploading}
                          onClick={() => void handleRemoveQueueItem(queue[0])}
                        >
                          Remove
                        </button>
                      </div>}
                    </div>
                  ) : (
                    <>
                      <div className="ow-upload-queue-head">
                        <span style={{ fontWeight: 700, fontSize: "0.93rem" }}>
                          {queue.length} files
                        </span>
                        {lockedBatch && (
                          <span className="ow-muted">
                            {queue[0].combined ?? (batchRelation === "sequential" || (batchRelation === "custom" && customCombine))
                              ? "One combined transcript" : "Separate transcripts"}
                          </span>
                        )}
                        {!lockedBatch && (
                          <>
                            <button
                              type="button"
                              className="ow-btn ow-btn--sm"
                              style={{
                                background: "var(--ow-accent-tint)",
                                color: "var(--ow-accent-soft)",
                                borderColor: "var(--ow-accent-tint-border)",
                              }}
                              onClick={() => void handleBrowseFiles()}
                            >
                              <Plus size={13} />
                              Add files…
                            </button>
                            <button
                              type="button"
                              className="ow-btn ow-btn--ghost ow-btn--sm"
                              onClick={() => void handleClearQueue()}
                            >
                              Clear all
                            </button>
                          </>
                        )}
                        {hasCompleted && !allCompleted && !isUploading && (
                          <button type="button" className="ow-studio-link" onClick={() => void handleClearQueue()}>Clear all</button>
                        )}
                      </div>

                      <div className="ow-upload-queue-list">
                        {queue.map((item, idx) => (
                          <div
                            key={item.localId}
                            title={item.error || item.filePath || item.fileName}
                            className={`ow-upload-queue-row ${
                              item.status === "transcribing"
                                ? "ow-upload-queue-row--working"
                                : item.status === "completed"
                                  ? "ow-upload-queue-row--done"
                                  : item.status === "failed"
                                    ? "ow-upload-queue-row--failed"
                                    : ""
                            }`}
                          >
                            <div className="ow-upload-file-icon" style={{ width: "34px", height: "34px", minWidth: "34px" }}>
                              <FileAudio size={16} />
                            </div>
                            <div className="ow-upload-file-meta" style={{ gap: "3px" }}>
                              <div className="ow-upload-file-name" style={{ fontSize: "0.88rem" }}>
                                {item.fileName}
                              </div>
                              <UploadDetails item={item} cloud={settings.selectedBackend === "openai_api"} />
                            </div>

                            <div className="ow-row" style={{ gap: "4px" }}>
                              {item.status === "completed" && !item.combined && item.transcript && (
                                <button
                                  type="button"
                                  className="ow-btn ow-btn--ghost ow-btn--icon"
                                  title={`Copy ${item.fileName} transcript`}
                                  aria-label={`Copy ${item.fileName} transcript`}
                                  onClick={() => void handleCopyText(item.transcript!, item.fileName)}
                                >
                                  <Copy size={13} />
                                </button>
                              )}
                              <span
                                className={`ow-pill ${
                                  item.status === "completed"
                                    ? "ow-pill--success"
                                    : item.status === "transcribing"
                                      ? "ow-pill--accent"
                                      : item.status === "failed"
                                        ? "ow-pill--danger"
                                        : item.status === "stopped"
                                          ? "ow-pill--warning"
                                          : "ow-pill--neutral"
                                }`}
                              >
                                {item.status === "transcribing"
                                  ? item.progress >= 95 ? "Read" : "Working"
                                  : item.status === "completed"
                                    ? "Done"
                                    : item.status === "failed"
                                      ? "Failed"
                                      : item.status === "stopped"
                                        ? "Stopped"
                                        : "Queued"}
                              </span>
                              {!lockedBatch && (
                                <>
                                  <button
                                    type="button"
                                    className="ow-btn ow-btn--ghost ow-btn--icon"
                                    disabled={idx === 0}
                                    aria-label="Move file up"
                                    onClick={() => handleMoveQueueItem(idx, -1)}
                                  >
                                    <ArrowUp size={13} />
                                  </button>
                                  <button
                                    type="button"
                                    className="ow-btn ow-btn--ghost ow-btn--icon"
                                    disabled={idx === queue.length - 1}
                                    aria-label="Move file down"
                                    onClick={() => handleMoveQueueItem(idx, 1)}
                                  >
                                    <ArrowDown size={13} />
                                  </button>
                                  <button
                                    type="button"
                                    className="ow-btn ow-btn--ghost ow-btn--icon"
                                    aria-label={`Remove ${item.fileName}`}
                                    onClick={() => void handleRemoveQueueItem(item)}
                                  >
                                    <X size={13} />
                                  </button>
                                </>
                              )}
                            </div>
                          </div>
                        ))}
                      </div>

                      {!lockedBatch && (
                        <>
                          <label className="ow-upload-relation-row">
                            <span className="ow-qr-field-label">How these files relate</span>
                            <select
                              className="ow-qr-select"
                              value={batchRelation}
                              onChange={(e) => {
                                const relation = e.target.value as BatchRelation;
                                setBatchRelation(relation);
                                saveBatchSettings({ transcript_batch_relation: relation });
                              }}
                            >
                              <option value="separate">Separate recordings</option>
                              <option value="sequential">Parts of one recording, in order</option>
                              <option value="custom">Custom…</option>
                            </select>
                          </label>
                          {batchRelation === "custom" ? (
                            <>
                              <textarea
                                className="ow-input ow-upload-instructions"
                                aria-label="Instructions for AI cleanup"
                                placeholder="Describe how these files relate for AI cleanup…"
                                maxLength={2000}
                                rows={2}
                                value={customRelationNote}
                                onChange={(e) => setCustomRelationNote(e.target.value)}
                                onBlur={() => saveBatchSettings({ transcript_batch_custom_instructions: customRelationNote.trim() })}
                              />
                              <label className="ow-upload-combine">
                                <input
                                  type="checkbox"
                                  checked={customCombine}
                                  onChange={(e) => {
                                    setCustomCombine(e.target.checked);
                                    saveBatchSettings({ transcript_batch_custom_combine: e.target.checked });
                                  }}
                                />
                                Combine into one transcript
                              </label>
                            </>
                          ) : (
                            <div className="ow-muted" style={{ fontSize: "0.785rem" }}>
                              {batchRelation === "separate"
                                ? "Save a separate transcript for each file."
                                : "Join the files in queue order before cleanup and save one transcript."}
                            </div>
                          )}
                        </>
                      )}
                    </>
                  )}

                  {!isUploading && !allCompleted && (
                    <label className="ow-upload-relation-row">
                      <span className="ow-qr-field-label">File cleanup</span>
                      <select
                        className="ow-qr-select"
                        value={uploadProfile}
                        onChange={(event) => setUploadProfile(event.target.value)}
                      >
                        <option value="">Default · AI cleanup {settings.cleanupEnabled ? "on" : "off"}</option>
                        <option value="standard-cleanup">Standard cleanup</option>
                        {profileLibrary.profiles.map((profile) => (
                          <option key={profile.id} value={profile.id}>{profile.name}</option>
                        ))}
                      </select>
                    </label>
                  )}

                  {settings.selectedBackend === "remote" && !isUploading && !allCompleted && (
                    <label className="ow-upload-combine">
                      <input
                        type="checkbox"
                        checked={decodeOnHost}
                        onChange={(event) => setDecodeOnHost(event.target.checked)}
                      />
                      <span>
                        Decode on {settings.remotePairedHost || "the paired host"}
                        <span className="ow-muted" style={{ display: "block" }}>
                          Sends original files, including video and metadata. Up to 512 MiB each.
                        </span>
                      </span>
                    </label>
                  )}

                  {/* Hidden file input remains mounted so "+ Add files..." works in browser preview */}
                  <input
                    ref={fileInputRef}
                    type="file"
                    multiple
                    accept="audio/*,video/*,.wav,.mp3,.m4a,.ogg,.flac,.wma,.mp4,.mkv,.webm"
                    style={{ display: "none" }}
                    onChange={(e) => {
                      handleHtmlFileList(e.target.files);
                      e.target.value = "";
                    }}
                  />

                  {/* Progress panel while transcribing OR actions footer */}
                  {isUploading ? (
                    <div className="ow-upload-progress-panel">
                      <div className="ow-upload-progress-head">
                        <span>
                          <strong style={{ color: "var(--ow-text-heading)" }}>{uploadStage}</strong>{" "}
                          <span className="ow-muted">
                            File {activeUploadItem ? queue.indexOf(activeUploadItem) + 1 : 1} of {queue.length} ·{" "}
                            {activeUploadItem?.fileName}
                          </span>
                        </span>
                        <div className="ow-row" style={{ gap: "10px" }}>
                          <span className="ow-mono ow-muted">
                            {formatDurationSec(uploadElapsedSec)}
                          </span>
                          <button
                            type="button"
                            className="ow-btn ow-btn--ghost ow-btn--sm"
                            onClick={() => void handleStopUploads()}
                          >
                            Stop
                          </button>
                        </div>
                      </div>
                      <div className="ow-upload-progress-track">
                        <div
                          className="ow-upload-progress-fill"
                          style={{ width: `${Math.max(8, overallProgress)}%` }}
                        />
                      </div>
                      <div className="ow-upload-steps">
                        {["Preparing", "Transcribing", "Finishing"].map((stage) => (
                          <span key={stage} className={stage === uploadStage ? "ow-upload-step ow-upload-step--active" : "ow-upload-step"}>
                            <span className={stage === uploadStage ? "ow-status-dot ow-status-dot--accent" : "ow-status-dot"} />
                            {stage}
                          </span>
                        ))}
                      </div>
                    </div>
                  ) : (
                    <div className="ow-upload-footer">
                      <button
                        type="button"
                        className="ow-btn ow-btn--neutral"
                        disabled={completedText.length === 0}
                        onClick={() =>
                          void handleCopyText(
                            completedText,
                            queue.length > 1 ? "All transcripts" : "Transcript"
                          )
                        }
                      >
                        <Copy size={14} />
                        {queue.length > 1 && !queue[0].combined ? "Copy all" : "Copy"}
                      </button>

                      {uploadDecodeSummary && (
                        <span className="ow-muted" style={{ fontSize: "0.84rem" }}>
                          {uploadDecodeSummary}
                        </span>
                      )}

                      <div className="ow-row" style={{ gap: "8px" }}>
                        {allCompleted && (
                          <button
                            type="button"
                            className="ow-btn ow-btn--neutral"
                            onClick={() => void handleClearQueue()}
                          >
                            Done
                          </button>
                        )}
                        {!allCompleted && <button
                          type="button"
                          className="ow-cta-primary"
                          disabled={runtimeStatus?.ready === false}
                          onClick={() => void handleStartUploadTranscribe()}
                        >
                          Transcribe
                        </button>}
                      </div>
                    </div>
                  )}

                  {queue.some((q) => q.status === "failed" && q.error) && (
                    <div
                      className="ow-row"
                      style={{ fontSize: "0.82rem", color: "var(--ow-danger-text)", gap: "6px" }}
                    >
                      <AlertTriangle size={14} />
                      <span>{queue.find((q) => q.error)?.error}</span>
                    </div>
                  )}
                </fieldset>
              )}
              {view === "idle" && (
                <QuickRecordStage
                  settings={settings}
                  library={profileLibrary}
                  onProfileDrop={handleHtmlFileList}
                  onRecordOnce={id => void handleStartRecording(id)}
                  busy={isRecording || isBusy}
                  onLibrary={setProfileLibrary}
                  onUpdateSettings={handleSettingPatch}
                  onOpenSettings={onOpenSettings}
                  onOpenEntry={(entry) =>
                    onOpenTranscriptViewer(entry.title || "Dictation", entry.text, entry.rawText)
                  }
                  onNotify={onNotify}
                />
              )}
              {transcriptOpen && lastResult && (view === "transcript" || view === "upload") && (
                <section className="ow-qr-transcript-section" aria-label="Transcription output">
                  <div className="ow-stage__head">
                    <h2 className="ow-stage-heading">{lastResult.profile?.name ?? "Transcription"}</h2>
                    {lastResult.source === "dictation" && lastResult.entryId && styles.length > 0 && (
                      <select className="ow-qr-select ow-qr-restyle" aria-label="Another style" value=""
                        disabled={!!restyling || !lastResult.text.trim()}
                        onChange={event => restyle(event.target.value)}>
                        <option value="" disabled>Another style…</option>
                        {styles.map(profile => <option key={profile.id} value={profile.id}>{profile.name}</option>)}
                      </select>
                    )}
                    {(view === "transcript" || !allCompleted) && <button type="button" className="ow-studio-link" onClick={() => setTranscriptOpen(false)}>Done</button>}
                  </div>
                  <div id="transcriptPane" className="ow-qr-transcript-pane">
                    <div className="ow-qr-transcript-toolbar">
                      <div>
                        {lastResult?.rawText ? (
                          <div className="ow-fixed-raw-switch" role="tablist" aria-label="Transcript version">
                            <button
                              type="button"
                              role="tab"
                              aria-selected={transcriptView === "fixed"}
                              className={`ow-fixed-raw-btn ${
                                transcriptView === "fixed" ? "ow-fixed-raw-btn--active" : ""
                              }`}
                              onClick={() => setTranscriptView("fixed")}
                            >
                              Fixed
                            </button>
                            <button
                              type="button"
                              role="tab"
                              aria-selected={transcriptView === "raw"}
                              className={`ow-fixed-raw-btn ${
                                transcriptView === "raw" ? "ow-fixed-raw-btn--active" : ""
                              }`}
                              onClick={() => setTranscriptView("raw")}
                            >
                              Raw
                            </button>
                          </div>
                        ) : (
                          <span className="ow-muted" style={{ fontSize: "0.8rem" }}>
                            {isRecording
                              ? "Live preview"
                              : lastResult
                                ? lastResult.title
                                : "Latest transcription"}
                          </span>
                        )}
                      </div>

                      <div className="ow-row" style={{ gap: "4px" }}>
                        <button
                          type="button"
                          className="ow-btn ow-btn--ghost ow-btn--sm"
                          disabled={!!restyling}
                          title="Copy unedited transcript"
                          onClick={() => void handleCopyText(lastResult.rawText ?? lastResult.text, "Raw transcript")}
                        >
                          Copy raw
                        </button>
                        <button
                          type="button"
                          className="ow-btn ow-btn--ghost ow-btn--icon"
                          disabled={!shownTranscript.trim()}
                          title="Expand in Transcript Viewer"
                          aria-label="Expand in Transcript Viewer"
                          onClick={() =>
                            onOpenTranscriptViewer(
                              lastResult?.title || "Transcription",
                              shownTranscript,
                              lastResult?.rawText ?? null
                            )
                          }
                        >
                          <Maximize2 size={14} />
                        </button>
                        <button
                          type="button"
                          className="ow-btn ow-btn--ghost ow-btn--icon"
                          disabled={!lastResult}
                          title="Clear transcription preview"
                          aria-label="Clear transcription preview"
                          onClick={() => {
                            setTranscriptOpen(false);
                            setLastResult(null);
                            setLivePreview("");
                          }}
                        >
                          <Trash2 size={14} />
                        </button>
                        <button
                          type="button"
                          className="ow-btn ow-btn--ghost ow-btn--icon"
                          disabled={!!restyling || !shownTranscript.trim()}
                          title="Copy transcript"
                          aria-label="Copy transcript"
                          onClick={() => void handleCopyText(shownTranscript)}
                        >
                          {copiedRecently ? (
                            <Check size={14} style={{ color: "var(--ow-success-text)" }} />
                          ) : (
                            <Copy size={14} />
                          )}
                        </button>
                      </div>
                    </div>

                    <div className="ow-qr-transcript-body">
                      {lastResult.source === "upload" && queue.length > 1 && !queue[0].combined ? (
                        queue.map((item) => item.status === "completed" && item.transcript && (
                          <section className="ow-upload-section" key={item.localId}>
                            <h3>{item.fileName}</h3>
                            {transcriptView === "raw" ? item.rawTranscript ?? item.transcript : item.transcript}
                          </section>
                        ))
                      ) : shownTranscript ? (
                        shownTranscript
                      ) : (
                        <span className="ow-muted">
                          {"Transcription will appear here...\nStart recording or drop an audio file to begin."}
                        </span>
                      )}
                    </div>
                  </div>
                  {restyling || restyleError
                    ? <div role="status" className="ow-qr-result-meta">{restyling || restyleError}</div>
                    : <ResultMetadata result={lastResult} text={shownTranscript} />}
                  <section aria-label="Transcription stats">
                    <div style={{ display: "flex", justifyContent: "center" }}>
                      <button
                        type="button"
                        className="ow-btn ow-btn--ghost ow-btn--sm"
                        style={{ fontSize: "0.78rem", color: "var(--ow-text-muted)" }}
                        onClick={() => setStatsOpen((v) => !v)}
                      >
                        <RefreshCw size={11} />
                        {statsOpen ? "Hide stats" : "Show stats"}
                      </button>
                    </div>
                    {statsOpen && (
                      <div id="statsWidget" className="ow-qr-stats-strip">
                        <div className="ow-qr-stat-col">
                          <span className="ow-qr-stat-label">Transcription Time</span>
                          <span className="ow-qr-stat-val">
                            {lastResult.stats || lastResult.transcriptionTimeSec ? formatShortDuration(lastResult.transcriptionTimeSec * 1000) : "—"}
                          </span>
                          <span className="ow-qr-stat-sub">
                            {models.find(m => m.id === lastResult.engineLabel)?.name ?? lastResult.engineLabel}
                          </span>
                        </div>
                        <div className="ow-qr-stat-col">
                          <span className="ow-qr-stat-label">Audio Duration</span>
                          <span className="ow-qr-stat-val">{formatAudioDuration(lastResult.durationSec)}</span>
                        </div>
                        <div className="ow-qr-stat-col">
                          <span className="ow-qr-stat-label">
                            {lastResult.fileSizeBytes ? "File Size" : "Words & Pace"}
                          </span>
                          <span className="ow-qr-stat-val">
                            {lastResult.fileSizeBytes
                              ? formatBytes(lastResult.fileSizeBytes)
                              : `${lastResult.wordCount} words${wpm > 0 ? ` · ${wpm} WPM` : ""}`}
                          </span>
                        </div>
                      </div>
                    )}
                  </section>
                </section>
              )}
            </>
          )}
        </main>
      </div>
    </div>
  );
}
