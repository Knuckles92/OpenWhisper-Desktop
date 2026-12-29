import { mergeRemoteJobs } from "../lib/remoteJobs";
import { useWalkthroughPreviews } from "../components/useWalkthroughPreviews";
import { StyleOptions, WalkthroughPrompt, styleFor } from "../components/WalkthroughPrompt";
import { WalkthroughReview, idleReview, copyConfirmation, COPY_LABELS, type ReviewStatus } from "../components/WalkthroughReview";
import { type WalkthroughPromptState } from "../lib/ipc";
import { WalkthroughSnapButton } from "../components/WalkthroughSnapButton";
import { WalkthroughCancelActions, WalkthroughShotTools } from "../components/WalkthroughColumn";
import { useWalkthroughWriting } from "../components/useWalkthroughWriting";
import { WalkthroughWritingStatus } from "../components/WalkthroughWritingStatus";
import { useWalkthroughCancel } from "../components/useWalkthroughCancel";
import { WalkthroughNote } from "../components/WalkthroughNote";
import { WalkthroughDraft } from "../components/WalkthroughDraft";
import { useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { OtherRecording } from "../components/useModeRecordings";
import {
  Camera,
  ChevronDown,
  Clock,
  ExternalLink,
  FolderOpen,
  Pause,
  Play,
  Square,
  X,
} from "lucide-react";
import { Switch } from "../components";
import {
  cancelWalkthrough,
  requestWalkthroughSnap,
  type WalkthroughSnapMode,
  walkthroughStyles,
  listInstalledAgents,
  moveRemoteJob,
  type InstalledAgentInfo,
  type WalkthroughCopyFormat,
  type WalkthroughStyle,
  type WalkthroughWriter,
  type RemoteJobs,
  deleteWalkthrough,
  isTauriRuntime,
  getWalkthroughDetail,
  getWalkthroughPreview,
  editWalkthroughBoard,
  type LiveBoardEdit,
  getCoreSettings,
  getRemoteJobs,
  patchCoreSettings,
  listWalkthroughs,
  pauseWalkthrough,
  showWindow,
  startWalkthrough,
  stopWalkthrough,
  subscribeEvent,
  updateSettings,
  type AppSettings,
  type CoreSettings,
  type WalkthroughDetail,
  type WalkthroughShot,
  type WalkthroughSummary,
} from "../lib/ipc";
import { formatDurationSec, formatRelativeTime, shortcutLabel } from "../lib/format";
import { useStudioScroll } from "./useStudioScroll";
import "./tabs.css";

export interface WalkthroughTabProps {
  requestedReview?: string;
  onReviewOpened?: (id: undefined) => void;
  settings: AppSettings;
  onOpenSettings: (destination?: string) => void;
  onOpenLibrary: (walkthroughId?: string) => void;
  onNotify: (kind: "info" | "success" | "warning" | "error", message: string) => void;
  onWalkthroughsChanged?: () => void;
  onReviewChange?: (state: ReviewStatus) => void;
}

const DELAY_PRESETS = [
  { sec: 0, label: "Instant" },
  { sec: 1, label: "1s" },
  { sec: 2, label: "2s" },
  { sec: 3, label: "3s" },
  { sec: 5, label: "5s" },
  { sec: 10, label: "10s" },
] as const;

const WRITERS = { claude_code: "Claude Code", codex: "Codex", opencode_cli: "OpenCode" } as const;
export function WalkthroughTab({
  requestedReview,
  onReviewOpened,
  settings,
  onOpenSettings,
  onOpenLibrary,
  onNotify,
  onWalkthroughsChanged,
  onReviewChange,
}: WalkthroughTabProps) {
  const [sessions, setSessions] = useState<WalkthroughSummary[]>([]);
  const [recentThumbs, setRecentThumbs] = useState<Record<string, WalkthroughShot | null>>({});
  const [openDetail, setOpenDetail] = useState<WalkthroughDetail | null>(null);
  const closed = useRef(settings.walkthroughClosed);
  const newestId = sessions[0]?.id;
  const closeStoryboard = () => {
    closed.current = newestId ?? "";
    setOpenDetail(null);
    void updateSettings({ walkthroughClosed: closed.current }).catch(error =>
      onNotify("error", "Could not remember the closed walkthrough. " + String(error)));
  };
  const [core, setCore] = useState<CoreSettings | null>(null);
  const [host, setHost] = useState<RemoteJobs>();
  const hostJob = host?.jobs.find(j => j.id === "walkthrough_writeup");
  const [agents, setAgents] = useState<InstalledAgentInfo[]>();
  const [styles, setStyles] = useState<WalkthroughStyle[]>([]);
  const [editingWriter, setEditingWriter] = useState(false);
  const [finishing, setFinishing] = useState(false);
  const finishingRef = useRef(false);
  const writer = core?.walkthrough_write_up_agent ?? "claude_code";
  const loadId = useRef(0);

  // Left-column settings
  // The browser preview simulates capture. Windows and macOS observe physical clicks.
  const supportsAuto = !isTauriRuntime() || /^(win|mac)/i.test(navigator.platform);
  const autoMode = supportsAuto && Boolean(core?.walkthrough_auto_mode);
  const captureDelaySec = core?.walkthrough_capture_delay ?? 0;
  const [delayPopoverOpen, setDelayPopoverOpen] = useState(false);
  const minimizeToTray = Boolean(core?.walkthrough_minimize_to_tray);
  const [aiWriteupOn, setAiWriteupOn] = useState(settings.walkthroughAiWriteup);
  const instructions = core?.walkthrough_write_up_instructions ?? "";
  const selectedStyle = styleFor(instructions, styles);
  const writeupStyle = selectedStyle?.name ?? (instructions ? "Your own" : "Walkthrough");
  const ownPrompt = useRef("");
  if (instructions && styles.length && !selectedStyle) ownPrompt.current = instructions;
  const followNotes = Boolean(core?.walkthrough_write_up_notes);
  const [promptMode, setPromptMode] = useState<"edit" | "new" | null>(null);
  const [exportFormat, setExportFormat] = useState(settings.walkthroughDefaultExport);
  const shortcut = settings.globalHotkeysEnabled ? shortcutLabel(settings.screenshotHotkey) : "";
  const toggleShortcut = settings.globalHotkeysEnabled ? shortcutLabel(settings.walkthroughHotkey) : "";

  // Active recording state
  const [capturingId, setCapturingId] = useState<string | null>(null);
  const [paused, setPaused] = useState(false);
  const [liveDetail, setLiveDetail] = useState<WalkthroughDetail | null>(null);
  const captureAuto = capturingId ? liveDetail?.id === capturingId && !!liveDetail.autoMode : autoMode;
  const [elapsedSec, setElapsedSec] = useState(0);
  const [capturingShot, setCapturingShot] = useState(false);

  const [review, setReview] = useState(idleReview);
  const dictating = useContext(OtherRecording) === "dictation";
  const writing = useWalkthroughWriting();
  const automatic = writing.job?.automatic ? writing.job : null;
  const { dirty, busy: generatingWriteup, mode: reviewMode } = review;
  useEffect(() => {
    if (!capturingId || settings.walkthroughIntroSeen) return;
    void updateSettings({ walkthroughIntroSeen: true }).catch(error => onNotify("error", String(error)));
  }, [capturingId, settings.walkthroughIntroSeen, onNotify]);

  // A specific History, library or tray choice always wins over automatic restore.
  useEffect(() => {
    if (!newestId || newestId === closed.current || capturingId || requestedReview ||
        openDetail || dirty || generatingWriteup || review.modal || finishing) return;
    let active = true;
    void getWalkthroughDetail(newestId).then(detail => {
      if (active && detail && newestId !== closed.current) setOpenDetail(current => current ?? detail);
    }).catch(error => { if (active) onNotify("error", String(error)); });
    return () => { active = false; };
  }, [newestId, capturingId, requestedReview, openDetail, dirty, generatingWriteup, review.modal, finishing, onNotify]);
  useLayoutEffect(() => {
    onReviewChange?.(review);
    return () => onReviewChange?.(idleReview);
  }, [review, onReviewChange]);

  useEffect(() => {
    setAiWriteupOn(settings.walkthroughAiWriteup);
    setExportFormat(settings.walkthroughDefaultExport);
  }, [settings.walkthroughAiWriteup, settings.walkthroughDefaultExport]);

  useEffect(() => {
    let active = true;
    void Promise.all([getCoreSettings(), walkthroughStyles()]).then(([value, presets]) => {
      if (!active) return;
      setCore(value);
      setStyles(presets);
    }).catch((err) => {
      if (active) onNotify("error", `Could not read walkthrough settings: ${String(err)}`);
    });
    return () => { active = false; };
  }, [settings, onNotify]);

  useEffect(() => {
    let active = true;
    if (!aiWriteupOn) return () => { active = false; };
    void listInstalledAgents().then((items) => { if (active) setAgents(items); })
      .catch(() => { if (active) setAgents([]); });
    setHost(undefined);
    if (settings.remotePairedHost) {
      void getRemoteJobs().then(jobs => { if (active) setHost(jobs); }).catch(() => {});
    }
    return () => { active = false; };
  }, [aiWriteupOn, settings.remotePairedHost, settings.remoteHostAddress]);

  const savePreferences = async (patch: Partial<CoreSettings>) => {
    try {
      setCore(await patchCoreSettings(patch));
      return true;
    } catch (err) {
      onNotify("error", `Could not save walkthrough settings: ${String(err)}`);
      return false;
    }
  };

  const selectWriter = async (id: WalkthroughWriter) => {
    setEditingWriter(true);
    try {
      if (id === "remote_host" || (writer === "remote_host" && host?.fingerprint)) {
        if (!host?.fingerprint) throw new Error("Check the paired computer first.");
        const updated = await moveRemoteJob("walkthrough_writeup", id === "remote_host", host.fingerprint);
        setHost(old => mergeRemoteJobs(old, updated));
      }
      if (id !== "remote_host") await savePreferences({ walkthrough_write_up_agent: id });
      else setCore(await getCoreSettings());
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setEditingWriter(false);
    }
  };

  const applyPrompt = (state: WalkthroughPromptState) => {
    setStyles(state.styles);
    setCore((prev) => prev ? { ...prev, walkthrough_write_up_instructions: state.instructions } : prev);
  };

  const loadSessions = useCallback(async () => {
    try {
      const generation = ++loadId.current;
      const rows = await listWalkthroughs();
      if (loadId.current !== generation) return;
      setSessions(rows);
      const active = rows.find((w) => w.status === "capturing" || w.status === "paused");
      setCapturingId(active?.id ?? null);
      setPaused(active?.status === "paused");
      if (active) {
        const d = await getWalkthroughDetail(active.id).catch(() => null);
        if (loadId.current === generation) {
          setLiveDetail(d);
          setElapsedSec((elapsed) => Math.max(elapsed, d?.durationSec ?? 0));
        }
        return;
      }
      setLiveDetail(null);

      // Fetch first shot thumbnails for top 3 recent items
      const recent = rows.slice(0, 3);
      const thumbs = await Promise.all(recent.map(async ({ id }) =>
        [id, await getWalkthroughPreview(id).catch(() => null)] as const
      ));
      if (loadId.current === generation) setRecentThumbs(Object.fromEntries(thumbs));
    } catch (err) {
      onNotify("error", `Could not load walkthroughs: ${String(err)}`);
    }
  }, [onNotify]);

  useEffect(() => {
    void loadSessions();
    return () => { loadId.current += 1; };
  }, [loadSessions]);

  // Live elapsed timer during walkthrough capture
  useEffect(() => {
    if (!capturingId || paused) {
      if (!capturingId) setElapsedSec(0);
      return;
    }
    const timer = window.setInterval(() => {
      setElapsedSec((s) => s + 1);
    }, 1000);
    return () => window.clearInterval(timer);
  }, [capturingId, paused]);

  // Finishing from the tray can mount this tab after the final update.
  useEffect(() => {
    if (!requestedReview || dirty || generatingWriteup || review.modal) return;
    let active = true;
    void getWalkthroughDetail(requestedReview).then((detail) => {
      if (!active) return;
      // Cancel also returns here, but its recording has already been discarded.
      if (detail) setOpenDetail(detail);
      onReviewOpened?.(undefined);
    }).catch((err) => {
      if (active) onNotify("error", String(err));
    });
    return () => { active = false; };
  }, [requestedReview, dirty, generatingWriteup, review.modal, onReviewOpened, onNotify]);

  const handleOpenWalkthrough = async (id: string) => {
    try {
      const detail = await getWalkthroughDetail(id);
      if (!detail) {
        onNotify("warning", "Walkthrough could not be loaded");
        return;
      }
      setOpenDetail(detail);
    } catch (err) {
      onNotify("error", `Failed to open walkthrough: ${String(err)}`);
    }
  };

  const handleStartWalkthrough = useCallback(async () => {
    try {
      const title = `${core?.walkthrough_title.trim() || "Walkthrough"} · ${new Date().toLocaleTimeString([], {
        hour: "numeric",
        minute: "2-digit",
      })}`;
      const created = await startWalkthrough(title, autoMode, aiWriteupOn ? writeupStyle : undefined);
      setCapturingId(created.id);
      setPaused(false);
      setLiveDetail(created);
      setElapsedSec(0);
      onNotify("info", "Walkthrough recording started");
      await loadSessions();
      onWalkthroughsChanged?.();
    } catch (err) {
      onNotify("error", `Could not start walkthrough: ${String(err)}`);
    }
  }, [loadSessions, onNotify, onWalkthroughsChanged, core, autoMode, aiWriteupOn, writeupStyle]);

  const handleFinishWalkthrough = useCallback(async () => {
    if (!capturingId || finishingRef.current) return;
    finishingRef.current = true;
    setFinishing(true);
    try {
      const finished = await stopWalkthrough(capturingId);
      setCapturingId(null);
      setPaused(false);
      setLiveDetail(null);
      if (finished) setOpenDetail(finished);
      // The native paste sequence reports each step and any interruption.
      if (finished && !(finished.exportFormat === "agent_task" && settings.autoPaste)) {
        if (finished.copied) onNotify("success", copyConfirmation(finished.exportFormat));
        else if (finished.copied === false) onNotify("warning", "Walkthrough saved. Try Copy again from Review.");
        else onNotify("success", "Walkthrough saved");
      }
      await loadSessions();
      onWalkthroughsChanged?.();
    } catch (err) {
      await loadSessions();
      onNotify("error", `Could not finish walkthrough: ${String(err)}`);
    } finally {
      finishingRef.current = false;
      setFinishing(false);
    }
  }, [capturingId, loadSessions, onNotify, onWalkthroughsChanged, settings.autoPaste]);

  const handleTogglePause = useCallback(async () => {
    if (!capturingId) return;
    const nextPaused = !paused;
    try {
      const updated = await pauseWalkthrough(capturingId, nextPaused);
      setPaused(nextPaused);
      if (updated) setLiveDetail(updated);
      onNotify("info", nextPaused ? "Walkthrough paused" : "Walkthrough resumed");
      await loadSessions();
    } catch (err) {
      onNotify("error", `Could not update pause state: ${String(err)}`);
    }
  }, [capturingId, paused, loadSessions, onNotify]);

  const handleCancelWalkthrough = useCallback(async () => {
    if (!capturingId || finishingRef.current) return;
    try {
      if (!await cancelWalkthrough(capturingId)) {
        await loadSessions();
        return;
      }
      setCapturingId(null);
      setPaused(false);
      setLiveDetail(null);
      onNotify("info", "Walkthrough canceled");
      await loadSessions();
      onWalkthroughsChanged?.();
    } catch (err) {
      onNotify("error", `Could not cancel walkthrough: ${String(err)}`);
    }
  }, [capturingId, loadSessions, onNotify, onWalkthroughsChanged]);

  const cancel = useWalkthroughCancel(capturingId, finishing, handleCancelWalkthrough);

  const handleTriggerSnap = useCallback(async (mode?: WalkthroughSnapMode) => {
    if (!capturingId || paused || capturingShot) return;
    setCapturingShot(true);
    try {
      await requestWalkthroughSnap(capturingId, mode);
      if (mode) setCore(await getCoreSettings());
    } catch (err) {
      onNotify("error", `Screenshot capture failed: ${String(err)}`);
    } finally {
      setCapturingShot(false);
    }
  }, [capturingId, paused, capturingShot, onNotify]);

  // Subscribe to `walkthrough:updated` and `openwhisper://tray-action`
  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];
    void Promise.all([
      subscribeEvent("openwhisper://settings-updated", () => {
        void getCoreSettings().then((value) => { if (active) setCore(value); });
      }),
      subscribeEvent("walkthrough:removed", ({ ids }) => {
        if (!active) return;
        if (openDetail && ids.includes(openDetail.id)) setOpenDetail(null);
        void loadSessions();
      }),
      subscribeEvent("walkthrough:updated", (ev) => {
        if (!active) return;
        void loadSessions();
        const completed = (ev.status === "ready" || ev.status === "interrupted") && capturingId === ev.walkthroughId;
        if (ev.walkthroughId && !dirty && (completed || openDetail?.id === ev.walkthroughId)) {
          void getWalkthroughDetail(ev.walkthroughId).then((d) => {
            if (active && d) setOpenDetail(d);
          });
        }
      }),
      subscribeEvent("openwhisper://tray-action", ({ action }) => {
        if (!active) return;
        if (action === "walkthrough_cancel" && automatic) {
          writing.cancel();
        } else if (action === "walkthrough_start" && !capturingId && !writing.job && !dirty) {
          void handleStartWalkthrough();
        } else if (action === "walkthrough_stop" && capturingId) {
          void handleFinishWalkthrough();
        } else if (action === "walkthrough_snap" && capturingId) {
          handleTriggerSnap();
        } else if (action === "walkthrough_pause" && capturingId) {
          void handleTogglePause();
        } else if (action === "walkthrough_cancel" && capturingId) {
          cancel.request();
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
  }, [
    capturingId,
    dirty,
    cancel.request,
    automatic,
    writing.cancel,
    writing.job,
    handleFinishWalkthrough,
    handleStartWalkthrough,
    handleTogglePause,
    handleTriggerSnap,
    loadSessions,
    openDetail?.id,
  ]);

  const editBoard = async (edit: LiveBoardEdit) => {
    if (!capturingId || finishing) return;
    try {
      await editWalkthroughBoard(capturingId, edit);
      await loadSessions();
    } catch (err) {
      onNotify("error", String(err));
    }
  };

  const handlePopOutColumn = async () => {
    try {
      await showWindow("walkthrough");
    } catch (err) {
      onNotify("error", `Could not open floating walkthrough column: ${String(err)}`);
    }
  };

  const { previews } = useWalkthroughPreviews(
    liveDetail ?? (openDetail?.status === "interrupted" ? openDetail : null),
    liveDetail ? "thumbnail" : "full",
  );
  const deleteDraft = async (id: string) => {
    try {
      if (await deleteWalkthrough(id)) {
        setOpenDetail(null);
        await loadSessions();
        onWalkthroughsChanged?.();
      }
    } catch (err) { onNotify("error", String(err)); }
  };

  const recentWalkthroughs = useMemo(
    () => sessions.filter((s) => s.id !== capturingId).slice(0, 3),
    [sessions, capturingId]
  );

  const view = automatic ? "writing" : capturingId ? "capturing" : openDetail ? "review" : "idle";
  const scrollRef = useStudioScroll(view === "review" ? reviewMode : view);

  return (
    <div className="ow-tab-scroll" ref={scrollRef} data-view={view}>
      <div className="ow-studio-split">
        {/* LEFT COLUMN (#walkthroughColumn) */}
        <aside id="walkthroughColumn" className="ow-studio-col" aria-label="Walkthrough settings">
          {!capturingId || automatic ? (
            <button
              id="successButton"
              type="button"
              className="ow-cta-success"
              disabled={dictating || finishing || dirty || editingWriter || generatingWriteup || !!writing.job}
              title={dictating ? "Finish Quick Record before starting a Walkthrough." : undefined}
              onClick={() => void handleStartWalkthrough()}
            >
              Start Walkthrough
            </button>
          ) : (
            <button
              id="successButton"
              type="button"
              className="ow-cta-success"
              disabled={finishing} onClick={() => void handleFinishWalkthrough()}
            >
              {finishing ? "Finishing..." : "Finish Walkthrough"}
            </button>
          )}

          {/* Fixed-height keys_slot: idle shortcut rows OR active Cancel button */}
          {(settings.selectedBackend === "remote" || settings.selectedBackend === "openai_api") && (
            <div className="ow-muted" style={{fontSize:"12px", overflowWrap:"anywhere"}}>
              {settings.selectedBackend === "remote"
                ? `Narration and spoken notes go to ${settings.remotePairedHost || "your paired computer"}.`
                : `${settings.speechDestination} This includes narration and spoken notes.`}
            </div>
          )}
          <div className="ow-wt-keys-slot">
            {!capturingId || automatic ? (
              [["Start / finish", toggleShortcut], ["Screenshot", shortcut]].map(([label, key]) => (
                <div key={label} className="ow-wt-key-row">
                  <span className="ow-wt-key-left">
                    <button type="button" className="ow-studio-link" onClick={() => onOpenSettings("walkthroughs")}>
                      {label}
                    </button>
                    {label === "Start / finish" && <span className="ow-wt-new-badge"
                      title="Talk while taking screenshots. Your words and pictures go into one document, in order. Choose how to copy it below.">
                      {settings.walkthroughIntroSeen ? "?" : "New"}
                    </span>}
                  </span>
                  <kbd className={`ow-keycap ${!key ? "ow-keycap--unset" : ""}`}>
                    {key || (settings.globalHotkeysEnabled ? "Set shortcut" : "Disabled")}
                  </kbd>
                </div>
              ))
            ) : (
              <div className="ow-row" style={{ gap: "8px" }}>
                <WalkthroughCancelActions cancel={cancel} disabled={finishing} wide />
              </div>
            )}
          </div>

          <hr className="ow-studio-rule" />

          {/* CAPTURE Section */}
          <span className="ow-studio-overline">CAPTURE</span>

          {supportsAuto && <div className="ow-studio-row">
            <span className="ow-studio-row-label" title="Save screenshots after clicks and drawings. Use the toolbar at the top to draw.">Auto Mode</span>
            <Switch
              checked={captureAuto}
              disabled={Boolean(capturingId)}
              onChange={(checked) => void savePreferences({ walkthrough_auto_mode: checked })}
              label="Auto Mode"
            />
          </div>}

          <div className="ow-studio-row">
            <span className="ow-studio-row-label">Capture delay</span>
            <div className="ow-delay-wrap">
              <button
                type="button"
                className={`ow-delay-btn ${captureDelaySec > 0 ? "ow-delay-btn--active" : ""}`}
                disabled={Boolean(capturingId)}
                onClick={() => setDelayPopoverOpen((v) => !v)}
              >
                <span className="ow-row" style={{ gap: "6px" }}>
                  <Clock size={14} />
                  <span>
                    Delay · {captureDelaySec === 0 ? "Instant" : `${captureDelaySec}s`}
                  </span>
                </span>
                <ChevronDown size={14} />
              </button>

              {delayPopoverOpen && (
                <div className="ow-delay-popover" role="dialog" aria-label="Screenshot delay">
                  <div className="ow-row ow-row--between">
                    <span className="ow-delay-pop-title">Screenshot delay</span>
                    <button
                      type="button"
                      className="ow-btn ow-btn--ghost ow-btn--icon"
                      style={{ width: "22px", height: "22px" }}
                      aria-label="Close delay picker"
                      onClick={() => setDelayPopoverOpen(false)}
                    >
                      <X size={13} />
                    </button>
                  </div>
                  <span className="ow-delay-pop-sub">Restarts after each click or mark</span>
                  <div className="ow-delay-grid">
                    {DELAY_PRESETS.map((preset) => (
                      <button
                        key={preset.sec}
                        type="button"
                        className={`ow-delay-opt ${
                          captureDelaySec === preset.sec ? "ow-delay-opt--selected" : ""
                        }`}
                        onClick={() => {
                          void savePreferences({ walkthrough_capture_delay: preset.sec });
                          setDelayPopoverOpen(false);
                        }}
                      >
                        {preset.label}
                      </button>
                    ))}
                  </div>
                </div>
              )}
            </div>
          </div>

          <div className="ow-studio-row">
            <span className="ow-studio-row-label">Minimize to tray</span>
            <Switch
              checked={minimizeToTray}
              disabled={Boolean(capturingId)}
              onChange={(checked) => void savePreferences({ walkthrough_minimize_to_tray: checked })}
              label="Minimize to tray"
            />
          </div>

          <hr className="ow-studio-rule" />

          {/* WRITE-UP Section */}
          <span className="ow-studio-overline">WRITE-UP</span>

          <div className="ow-studio-row">
            <span className="ow-studio-row-label">AI write-up</span>
            <Switch
              checked={aiWriteupOn}
              disabled={Boolean(capturingId)}
              onChange={(checked) => {
                void updateSettings({ walkthroughAiWriteup: checked })
                  .then((next) => setAiWriteupOn(next.walkthroughAiWriteup))
                  .catch((err) => onNotify("error", String(err)));
              }}
              label="AI write-up"
            />
          </div>

          <div className={`ow-studio-row ${!aiWriteupOn ? "ow-studio-row--disabled" : ""}`}>
            <span className="ow-studio-row-label">Written by</span>
            <select
              className="ow-studio-field-select"
              aria-label="Written by"
              title="Your writer receives the narration and included screenshots."
              disabled={!aiWriteupOn || editingWriter || !core || Boolean(capturingId)}
              value={writer}
              onChange={(e) => void selectWriter(e.target.value as WalkthroughWriter)}
            >
              {Object.entries(WRITERS).map(([id, label]) => {
                const available = agents?.some((a) => (a.id === id || (a.id === "codex-cli" && id === "codex")) && a.available);
                return <option key={id} value={id}>{label}{agents && !available ? " (unavailable)" : ""}</option>;
              })}
              {(hostJob?.offered || writer === "remote_host") && (
                <option value="remote_host">{settings.remotePairedHost || "Paired computer"}{host?.problem ? " (offline)"
                  : hostJob?.available === false || hostJob?.offered === false ? " (unavailable)"
                  : hostJob?.with ? " (" + hostJob.with + ")" : ""}</option>
              )}
            </select>
          </div>

          <div className={`ow-studio-row ${!aiWriteupOn ? "ow-studio-row--disabled" : ""}`}>
            <span className="ow-studio-row-label">Style</span>
            <select
              className="ow-studio-field-select"
              aria-label="Write-up style"
              value={selectedStyle ? `style:${selectedStyle.id}` : "own"}
              disabled={!aiWriteupOn || !styles.length}
              onChange={(e) => {
                const style = e.target.value;
                if (style === ":new") { setPromptMode("new"); return; }
                if (style === ":edit") { setPromptMode("edit"); return; }
                const picked = styles.find((s) => `style:${s.id}` === style);
                const words = !picked ? ownPrompt.current : picked === styles[0] ? "" : picked.instructions;
                void savePreferences({ walkthrough_write_up_instructions: words });
              }}
            >
              <StyleOptions styles={styles}/>
              {ownPrompt.current && <option value="own">Your own</option>}
              <option value=":edit">Edit the prompt...</option>
              <option value=":new">New style...</option>
            </select>
          </div>

          <div className={`ow-studio-row ${!aiWriteupOn ? "ow-studio-row--disabled" : ""}`}>
            <span className="ow-studio-row-label">Follow my notes</span>
            <Switch
              checked={followNotes}
              disabled={!aiWriteupOn}
              onChange={(checked) => void savePreferences({ walkthrough_write_up_notes: checked })}
              label="Follow my notes"
            />
          </div>

          <div style={{ display: "flex", justifyContent: "flex-end" }}>
            <button
              type="button"
              className="ow-studio-link"
              disabled={!aiWriteupOn}
              onClick={() => setPromptMode("edit")}
            >
              Edit the prompt...
            </button>
          </div>

          {aiWriteupOn && (
            <div className="ow-muted ow-wt-agent-hint">
              {writer === "remote_host" ? "The host" : WRITERS[writer] ?? "The writer"} receives narration and screenshots.
            </div>
          )}
          <hr className="ow-studio-rule" />

          <span className="ow-studio-overline">CLIPBOARD</span>
          <div className="ow-studio-row">
            <span className="ow-studio-row-label">On finish</span>
            <select
              className="ow-studio-field-select"
              aria-label="Copy on finish"
              value={exportFormat}
              onChange={(e) => {
                const next = e.target.value as WalkthroughCopyFormat;
                void updateSettings({ walkthroughDefaultExport: next })
                  .then((value) => setExportFormat(value.walkthroughDefaultExport))
                  .catch((err) => onNotify("error", String(err)));
              }}
            >
              {Object.entries(COPY_LABELS).map(([value, label]) => (
                <option key={value} value={value}>{label}</option>
              ))}
            </select>
          </div>

          {/* Left Column Footer */}
          <div className="ow-studio-col-footer">
            <button
              type="button"
              className="ow-studio-link"
              onClick={() => onOpenSettings("walkthroughs")}
            >
              Walkthrough settings →
            </button>
            <div className="ow-row" style={{ gap: "4px" }}>
              <button
                type="button"
                className="ow-btn ow-btn--ghost ow-btn--sm"
                title="Open Walkthrough Library"
                onClick={() => onOpenLibrary(openDetail?.id)}
              >
                <FolderOpen size={13} />
                Library
              </button>
            </div>
          </div>
        </aside>

        {/* RIGHT STAGE (#walkthroughStagePane): 3 mutually exclusive panes */}
        <main id="walkthroughStagePane" className="ow-studio-stage">
          {automatic ? (
            <div className="ow-wt-recording-stage">
              <WalkthroughWritingStatus writing={writing}/>
            </div>
          ) : capturingId ? (
            /* PANE 2: ACTIVE RECORDING + INLINE WALKTHROUGH PANEL */
            <div className="ow-wt-recording-stage">
              <div className="ow-wt-recording-title">
                <span
                  className={`ow-status-dot ${
                    paused
                      ? "ow-status-dot--warning"
                      : "ow-status-dot--danger ow-status-dot--pulse"
                  }`}
                  style={{ width: "12px", height: "12px" }}
                />
                <span>{paused ? "Walkthrough paused" : "Recording your walkthrough"}</span>
              </div>

              <div style={{ fontSize: "0.95rem", color: "var(--ow-text)" }}>
                {captureAuto ? "Auto Mode captures clicks and drawings." : "Use the screenshot button."}
                {shortcut && <> Or press <strong>{shortcut}</strong>.</>}
              </div>
              <div className="ow-muted" style={{ fontSize: "0.857rem" }}>
                It opens here as a storyboard when you finish.
              </div>

              {/* Inline WalkthroughPanel live controls & thumbnails */}
              <div className="ow-wt-live-panel">
                <div className="ow-row ow-row--between ow-row--wrap">
                  <div className="ow-row" style={{ gap: "8px" }}>
                    <span className={`ow-pill ${paused ? "ow-pill--warning" : "ow-pill--danger"}`}>
                      {paused ? "Paused" : "Live"}
                    </span>
                    <span className="ow-mono" style={{ fontWeight: 700, fontSize: "1rem" }}>
                      {formatDurationSec(elapsedSec)}
                    </span>
                    <span className="ow-muted" style={{ fontSize: "0.84rem" }}>
                      · {liveDetail?.shots.length ?? 0} screenshot
                      {(liveDetail?.shots.length ?? 0) === 1 ? "" : "s"}
                    </span>
                  </div>

                  <button
                    type="button"
                    className="ow-btn ow-btn--ghost ow-btn--sm"
                    onClick={() => void handlePopOutColumn()}
                  >
                    <ExternalLink size={13} />
                    Pop out column
                  </button>
                </div>

                <div className="ow-row ow-row--wrap" style={{ gap: "8px" }}>
                  <WalkthroughSnapButton draw={captureAuto} id={capturingId} mode={core?.walkthrough_snap_mode ?? "region"}
                    shortcut={settings.globalHotkeysEnabled ? settings.screenshotHotkey : ""}
                    disabled={capturingShot || paused || finishing} onSnap={(mode) => void handleTriggerSnap(mode)}/>

                  <button type="button" className="ow-btn ow-btn--neutral"
                    disabled={finishing || !liveDetail?.shots.length}
                    title="Undo last capture" onClick={() => void editBoard({ action: "undo" })}>Undo</button>
                  {liveDetail?.notesEnabled && <WalkthroughNote key={liveDetail.id} id={liveDetail.id} disabled={paused || finishing}/>}
                  <button
                    type="button"
                    className="ow-btn ow-btn--neutral"
                    disabled={finishing} onClick={() => void handleTogglePause()}
                  >
                    {paused ? <Play size={14} /> : <Pause size={14} />}
                    {paused ? "Resume" : "Pause"}
                  </button>

                  <button
                    type="button"
                    className="ow-btn ow-btn--success"
                    disabled={finishing} onClick={() => void handleFinishWalkthrough()}
                  >
                    <Square size={14} />
                    {finishing ? "Saving..." : "Finish"}
                  </button>

                  <WalkthroughCancelActions cancel={cancel} disabled={finishing} icon />
                </div>

                {liveDetail && liveDetail.shots.length > 0 && (
                  <div className="ow-wt-live-thumbs">
                    {liveDetail.shots.map((shot, index) => (
                      <div
                        key={shot.id}
                        className="ow-wt-live-thumb"
                        style={{
                          background: shot.imageDataUrl || previews[shot.id]
                            ? `url(${shot.imageDataUrl ?? previews[shot.id]}) center/cover no-repeat`
                            : shot.aspectColor,
                        }}
                      >
                        <span
                          style={{
                            background: "rgba(0,0,0,0.62)",
                            padding: "1px 6px",
                            borderRadius: "4px",
                          }}
                        >
                          #{shot.stepNumber} · {formatDurationSec(shot.timestampSec)}
                        </span>
                        <WalkthroughShotTools id={shot.id} index={index} count={liveDetail.shots.length}
                          disabled={finishing} onEdit={(edit) => void editBoard(edit)}/>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          ) : openDetail?.status === "interrupted" ? (
            <WalkthroughDraft
              key={openDetail.id} detail={openDetail} previews={previews} autoMode={autoMode}
              writeupStyle={aiWriteupOn ? writeupStyle : undefined}
              onBusy={setFinishing}
              onClose={closeStoryboard}
              onDelete={() => void deleteDraft(openDetail.id)}
              onChanged={(updated) => {
                if (updated.status === "capturing") {
                  setCapturingId(updated.id);
                  setLiveDetail(updated);
                  setElapsedSec(updated.durationSec);
                } else {
                  setOpenDetail(updated);
                }
                onNotify("success", updated.status === "capturing" ? "Recording resumed" :
                  updated.status === "ready" ? "Walkthrough recovered" : "Recording attached");
                void loadSessions();
                onWalkthroughsChanged?.();
              }}
            />
          ) : openDetail ? (
            <WalkthroughReview key={openDetail.id} writing={writing} openDetail={openDetail} setOpenDetail={setOpenDetail}
              exportFormat={exportFormat} aiWriteupOn={aiWriteupOn} instructions={instructions}
              styles={styles} onSaved={applyPrompt} onStatus={setReview}
              onNotify={onNotify} onOpenLibrary={onOpenLibrary} onCloseStoryboard={closeStoryboard}
              onWalkthroughsChanged={() => { void loadSessions(); onWalkthroughsChanged?.(); }}/>
          ) : (
            /* PANE 1: EMPTY STAGE (exact match to walkthrough_tab/empty PNG) */
            <div className="ow-stage-empty">
              <div>
                <h2 className="ow-stage-heading">No walkthrough open</h2>
                <p className="ow-stage-subtitle">
                  Start one on the left, or open a recent one below.
                </p>
              </div>

              <div className="ow-step-list">
                <div className="ow-step-item">
                  <span className="ow-step-circle">1</span>
                  <div>
                    <div className="ow-step-title">Talk it through</div>
                    <div className="ow-step-desc">Press Start and explain what's on screen.</div>
                  </div>
                </div>

                <div className="ow-step-item">
                  <span className="ow-step-circle">2</span>
                  <div>
                    <div className="ow-step-title">Snap as you go</div>
                    <div className="ow-step-desc">
                      Each screenshot lands beside what you were saying.
                    </div>
                  </div>
                </div>

                <div className="ow-step-item">
                  <span className="ow-step-circle">3</span>
                  <div>
                    <div className="ow-step-title">Review and export</div>
                    <div className="ow-step-desc">The finished guide is copied automatically. Edit the steps and copy it again anytime.</div>
                  </div>
                </div>
              </div>

              {recentWalkthroughs.length > 0 && (
                <div className="ow-recent-section">
                  <div className="ow-row ow-row--between">
                    <span className="ow-studio-overline">RECENT</span>
                    <button
                      type="button"
                      className="ow-studio-link"
                      onClick={() => onOpenLibrary()}
                    >
                      Open library →
                    </button>
                  </div>

                  {recentWalkthroughs.map((item) => {
                    const thumb = recentThumbs[item.id];
                    return (
                      <button
                        key={item.id}
                        type="button"
                        className="ow-recent-row"
                        onClick={() => void handleOpenWalkthrough(item.id)}
                      >
                        <div
                          className="ow-recent-thumb"
                          style={
                            thumb?.imageDataUrl
                              ? { background: `url(${thumb.imageDataUrl}) center/cover no-repeat` }
                              : thumb?.aspectColor
                                ? { background: thumb.aspectColor }
                                : undefined
                          }
                        >
                          {!thumb?.imageDataUrl && !thumb?.aspectColor && <Camera size={16} />}
                        </div>
                        <div className="ow-recent-body">
                          <span className="ow-recent-title">{item.title}</span>
                          <span className="ow-recent-meta">
                            {item.ref ? `${item.ref} · ` : ""}
                            {formatRelativeTime(item.createdAt)} · {item.shotCount} screenshot
                            {item.shotCount === 1 ? "" : "s"} · {formatDurationSec(item.durationSec)}
                          </span>
                        </div>
                        <span
                          className={`ow-pill ${
                            item.status === "ready" ? "ow-pill--accent" : "ow-pill--warning"
                          }`}
                        >
                          {item.status === "ready" ? (item.writtenUp ? "AI write-up" : "As spoken") : "Interrupted"}
                        </span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </main>
      </div>

      {promptMode && <WalkthroughPrompt mode={promptMode} instructions={instructions} styles={styles}
        onSaved={applyPrompt} onClose={() => setPromptMode(null)}/>}
    </div>
  );
}
