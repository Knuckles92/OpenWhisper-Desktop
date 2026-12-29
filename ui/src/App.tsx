import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
// Keep optional dialogs and editors out of the main entry, including in Vite dev mode.
import "./components/components.css";
import { AppUpdateModal } from "./components/AppUpdateModal";
import { CompactRecordView } from "./components/CompactRecordView";
import { ConsentPromptModal } from "./components/ConsentPromptModal";
import { CustomTitleBar, type ActiveMainTab } from "./components/CustomTitleBar";
import { FooterBar } from "./components/FooterBar";
import { HistoryCalendarModal } from "./components/HistoryCalendarModal";
import { HistorySidebar, type SidebarTab } from "./components/HistorySidebar";
import { HostDashboard, type HostViewMode } from "./components/HostDashboard";
import { Modal } from "./components/Modal";
import { MeetingRecoveryBanner, MeetingRecoveryDialog, useMeetingRecovery } from "./components/MeetingRecovery";
import { SidebarEdgeTab } from "./components/SidebarEdgeTab";
import { StatsModal, type StatsScope } from "./components/StatsModal";
import { StatusBanner } from "./components/StatusBanner";
import { TabbedContent } from "./components/TabbedContent";
import { TranscriptViewerModal } from "./components/TranscriptViewerModal";
import { recordKey } from "./lib/pairedRecords";
import {
  DEFAULT_SETTINGS,
  dismissGpuCrashOffer,
  getDesktopState,
  notifyMainInterfaceReady,
  getRuntimeStatus,
  getSettings,
  isTauriRuntime,
  openLogsFolder,
  openMeetingDashboard,
  queryHistory,
  resetSettings,
  subscribeEvent,
  waitForInvite,
  updateSettings,
  windowClose,
  windowHideToTray,
  windowMinimize,
  windowSetLayoutMode,
  type MeetingDetail,
  type AppInfo,
  type AppSettings,
  type DictationState,
  type GpuCrashOfferEvent,
  type RuntimeStatus,
  type UpdateCheckResult,
} from "./lib/ipc";
import { QuickRecordTab } from "./pages/QuickRecordTab";
import type { ReviewStatus } from "./components/WalkthroughReview";
import { HOST_VIEW_STORAGE_KEY, SCRATCHPAD_STORAGE_KEY, SETUP_COMPLETED_STORAGE_KEY } from "./lib/storageKeys";
import { ThemeProvider } from "./theme";
import "./App.css";

type ToastKind = "info" | "success" | "warning" | "error";

interface ViewerPayload {
  meeting?: MeetingDetail;
  title: string;
  text: string;
  rawText?: string | null;
}

const WalkthroughTab = lazy(() => import("./pages/WalkthroughTab").then(m => ({ default: m.WalkthroughTab })));
const MeetingModeTab = lazy(() => import("./pages/MeetingModeTab").then(m => ({ default: m.MeetingModeTab })));
const WalkthroughLibraryModal = lazy(() => import("./components/WalkthroughLibraryModal").then(m => ({ default: m.WalkthroughLibraryModal })));
const ScratchpadModal = lazy(() => import("./components/ScratchpadModal").then(m => ({ default: m.ScratchpadModal })));
type SettingsDialogType = typeof import("./pages/SettingsDialog").SettingsDialog;
let readySettingsDialog: SettingsDialogType | undefined;
const loadSettingsDialog = () => import("./pages/SettingsDialog").then(m => (readySettingsDialog = m.SettingsDialog));
const LazySettingsDialog = lazy(() => loadSettingsDialog().then(dialog => ({ default: dialog })));
const InviteConfirm = lazy(() => import("./pages/settings/RemoteSharing").then(m => ({ default: m.InviteConfirm })));
const SetupWizard = lazy(() => import("./pages/SetupWizard").then(m => ({ default: m.SetupWizard })));
const LogsModal = lazy(() => import("./components/LogsModal").then(m => ({ default: m.LogsModal })));

function loadSavedHostView(): HostViewMode {
  if (typeof window === "undefined") return "flow";
  try {
    const raw = window.localStorage.getItem(HOST_VIEW_STORAGE_KEY);
    if (raw === "flow" || raw === "deck" || raw === "map") return raw;
  } catch {
    // Ignore storage access errors.
  }
  return "flow";
}

function engineSelection(settings: AppSettings) {
  return JSON.stringify([settings.selectedBackend, settings.selectedModelId, settings.computeDevice]);
}

const savedMode = { quick_record: 0, meeting: 2, walkthrough: 3 } as const;

function restoredMode(settings: AppSettings): ActiveMainTab {
  if (settings.lastTabIndex === 3) return "walkthrough";
  if (settings.lastTabIndex === 2 && !settings.meetingModeNotice) return "meeting";
  return "quick_record";
}

export function App() {
  const [initialized, setInitialized] = useState(false);
  const runtimeSelection = useRef<string | undefined>(undefined);
  const [appInfo, setAppInfo] = useState<AppInfo | null>(null);
  const [dictationState, setDictationState] = useState<DictationState>("idle");
  const [handsFree, setHandsFree] = useState(false);
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const [runtimeStatus, setRuntimeStatus] = useState<RuntimeStatus | null>(null);

  // Primary window layout states
  const [reviewWalkthroughId, setReviewWalkthroughId] = useState<string>();
  const [meetingSetupRequested, setMeetingSetupRequested] = useState(false);
  // Keep explicit background choices when changing tabs or entering Compact Mode.
  const backgroundMeetings = useRef(new Set<string>());
  const [selectedTab, setActiveTab] = useState<ActiveMainTab | null>(null);
  const activeTab = selectedTab ?? "quick_record";
  const [showMeetingNotice, setShowMeetingNotice] = useState(false);
  const savedTab = useRef<ActiveMainTab>("quick_record");
  const pendingTab = useRef<ActiveMainTab | null>(null);
  const tabWrite = useRef(Promise.resolve());
  const [sidebarOpen, setSidebarOpen] = useState<boolean>(false);
  const [compactMode, setCompactMode] = useState<boolean>(false);
  const [hostMode, setHostMode] = useState<boolean>(false);
  const recovery = useMeetingRecovery(initialized, !compactMode && !hostMode && activeTab === "meeting");
  const showRecovery = !compactMode && !hostMode && Boolean(recovery.meetings.length || recovery.failure);
  const [hostView, setHostView] = useState<HostViewMode>(loadSavedHostView);
  const [sidebarRefreshToken, setSidebarRefreshToken] = useState<number>(0);

  // Secondary modal states
  const [settingsOpen, setSettingsOpen] = useState<boolean>(false);
  // Chosen when it opens, so a load that finishes later can't remount an open dialog.
  const SettingsDialog = useMemo(() => readySettingsDialog ?? LazySettingsDialog, [settingsOpen]);
  const [settingsDestination, setSettingsDestination] = useState<string | undefined>(undefined);
  const [setupWizardOpen, setSetupWizardOpen] = useState<boolean>(false);
  const [statsOpen, setStatsOpen] = useState<boolean>(false);
  // An invite link or file this app was opened with.
  const [invite, setInvite] = useState<string | null>(null);
  const [statsScope, setStatsScope] = useState<StatsScope>("local");
  const [pendingMeeting, setPendingMeeting] = useState<MeetingDetail | null>(null);
  const [calendarOpen, setCalendarOpen] = useState<boolean>(false);
  const [scratchpadOpen, setScratchpadOpen] = useState<boolean>(false);
  const [updateModalOpen, setUpdateModalOpen] = useState<boolean>(false);
  const [updateResult, setUpdateResult] = useState<UpdateCheckResult | null>(null);
  const currentUpdate = updateResult?.channel === (settings.betaChannel ? "beta" : "stable")
    ? updateResult : null;
  const [reviewState, setReviewState] = useState<ReviewStatus>();
  const [libraryOpen, setLibraryOpen] = useState<boolean>(false);
  const [libraryInitialId, setLibraryInitialId] = useState<string | null>(null);
  const [unsavedPreview, setUnsavedPreview] = useState("");
  const [viewerPayload, setViewerPayload] = useState<ViewerPayload | null>(null);
  const [aboutOpen, setAboutOpen] = useState<boolean>(false);
  const [logsOpen, setLogsOpen] = useState<"view" | "export" | null>(null);

  // Recovery / alert banners & transient toast
  const [gpuCrashOffer, setGpuCrashOffer] = useState<GpuCrashOfferEvent | null>(null);
  const [gpuCrashBusy, setGpuCrashBusy] = useState<boolean>(false);
  const [pendingUpdateError, setPendingUpdateError] = useState<string | null>(null);
  const [toast, setToast] = useState<{ kind: ToastKind; message: string } | null>(null);
  const toastTimerRef = useRef<number | null>(null);

  const notify = useCallback(
    (kindOrMsg: ToastKind | string, maybeMsg?: string) => {
      const hasKind =
        maybeMsg !== undefined &&
        (kindOrMsg === "info" ||
          kindOrMsg === "success" ||
          kindOrMsg === "warning" ||
          kindOrMsg === "error");
      const kind: ToastKind = hasKind ? (kindOrMsg as ToastKind) : "info";
      const message = hasKind ? maybeMsg : String(kindOrMsg);

      setToast({ kind, message });
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current);
      }
      toastTimerRef.current = window.setTimeout(() => {
        setToast(null);
        toastTimerRef.current = null;
      }, 2400);
    },
    []
  );

  useEffect(() => {
    return () => {
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current);
      }
    };
  }, []);

  // Apply the saved layout, shortcuts and engine state together on first render.
  useEffect(() => {
    let active = true;
    void getDesktopState().then(({ info, state, settings, runtime, pendingUpdateError }) => {
      if (!active) return;
      const restored = restoredMode(settings);
      savedTab.current = restored;
      // An invitation, shortcut or menu command can arrive before this snapshot.
      setActiveTab((explicit) => explicit ?? restored);
      runtimeSelection.current = engineSelection(settings);
      setAppInfo(info);
      setDictationState(state);
      setSettings(settings);
      setRuntimeStatus(runtime);
      setPendingUpdateError(pendingUpdateError);
      setInitialized(true);
    }).catch((err) => {
      if (active) {
        notify("error", `Initialization error: ${String(err)}`);
        setInitialized(true);
      }
    });
    return () => { active = false; };
  }, [notify]);

  useEffect(() => {
    if (!initialized || !isTauriRuntime()) return;
    let active = true;
    let timer: number | undefined;
    const needsSetup = () => {
      try {
        return !window.localStorage.getItem(SETUP_COMPLETED_STORAGE_KEY);
      } catch {
        return false;
      }
    };
    if (needsSetup()) {
      void queryHistory({ localOnly: true, limit: 1 }).then((history) => {
        if (!active || history.length) return;
        timer = window.setTimeout(() => {
          if (active && needsSetup()) setSetupWizardOpen(true);
        }, 750);
      }).catch(() => {}); // A failed lookup does not imply an empty profile.
    }
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [initialized]);

  // Load Settings once startup has settled. Rendering it directly matters too: React holds back
  // a lazy component for 300 ms once its fallback has shown, even if the code is already here.
  useEffect(() => {
    if (!initialized) return;
    const timer = window.setTimeout(() => void loadSettingsDialog().catch(() => {}), 1000);
    return () => window.clearTimeout(timer);
  }, [initialized]);

  // Refresh runtime readiness whenever engine selection changes
  useEffect(() => {
    const selection = engineSelection(settings);
    if (!initialized || selection === runtimeSelection.current) return;
    runtimeSelection.current = selection;
    let active = true;
    void getRuntimeStatus()
      .then((rt) => {
        if (active) setRuntimeStatus(rt);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [initialized, settings.selectedBackend, settings.selectedModelId, settings.computeDevice]);

  // Sync Tauri desktop window geometry with layout mode & sidebar expansion
  useEffect(() => {
    if (!initialized) return;
    const mode = compactMode ? "compact" : hostMode ? "host" : "normal";
    void windowSetLayoutMode(mode, !compactMode && !hostMode && sidebarOpen, settings.fontScale)
      .catch((error) => notify("error", String(error)));
  }, [initialized, compactMode, hostMode, sidebarOpen, settings.fontScale, notify]);

  useEffect(() => {
    if (initialized) {
      void notifyMainInterfaceReady(appInfo !== null).catch((error) => console.warn("Could not report studio startup", error));
    }
  }, [initialized, appInfo]);

  const flushTab = useCallback(() => {
    const tab = pendingTab.current;
    if (tab === null) return tabWrite.current;
    pendingTab.current = null;
    savedTab.current = tab;
    // Keep disk writes in selection order even if an earlier write is still in flight.
    tabWrite.current = tabWrite.current.then(async () => {
      try {
        await updateSettings({ lastTabIndex: savedMode[tab] });
      } catch (err) {
        notify("error", "Could not remember the selected tab. " + String(err));
      }
    });
    return tabWrite.current;
  }, [notify]);

  useEffect(() => {
    if (!initialized || selectedTab === null) return;
    pendingTab.current = selectedTab === savedTab.current ? null : selectedTab;
    if (pendingTab.current === null) return;
    const timer = window.setTimeout(flushTab, 250);
    window.addEventListener("pagehide", flushTab);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("pagehide", flushTab);
    };
  }, [initialized, selectedTab, flushTab]);

  const handleOpenSettings = useCallback((destination?: string) => {
    setCompactMode(false);
    setSettingsDestination(destination);
    setSettingsOpen(true);
  }, []);

  const handleOpenMeetingReader = useCallback((meeting: MeetingDetail) => {
    setViewerPayload({ meeting, title: meeting.title, text: "" });
  }, []);

  const showMeetingReview = useCallback((detail: MeetingDetail) => {
    setViewerPayload(null);
    setCalendarOpen(false);
    setSidebarOpen(false);
    setActiveTab("meeting");
    setPendingMeeting(detail);
  }, []);

  const handleOpenTranscriptViewer = useCallback(
    (title: string, text: string, rawText?: string | null) => {
      setViewerPayload({ title, text, rawText });
    },
    []
  );

  const handleOpenLibrary = useCallback((walkthroughId?: string) => {
    if (reviewState?.dirty || reviewState?.busy || reviewState?.modal) {
      notify("info", reviewState?.dirty ? "Save or discard your storyboard changes before opening the library." :
        "Finish the current walkthrough edit before opening the library.");
      return;
    }
    setLibraryInitialId(walkthroughId ?? null);
    setLibraryOpen(true);
  }, [reviewState, notify]);

  const handleUpdateSettings = useCallback(
    async (patch: Partial<AppSettings>) => {
      try {
        const next = await updateSettings(patch);
        setSettings(next);
      } catch (err) {
        notify("error", `Could not save setting: ${String(err)}`);
      }
    },
    [notify]
  );

  const handleResetSettings = useCallback(async () => {
    try {
      const fresh = await resetSettings();
      setSettings(fresh);
      notify("info", "Settings reset to defaults");
    } catch (err) {
      notify("error", `Could not reset settings: ${String(err)}`);
    }
  }, [notify]);

  const handleToggleCompactMode = useCallback(() => {
    setCompactMode((prev) => {
      const next = !prev;
      if (next) {
        setHostMode(false);
        setSidebarOpen(false);
      }
      return next;
    });
  }, []);

  const handleToggleHostMode = useCallback(() => {
    setHostMode((prev) => {
      const next = !prev;
      if (next) {
        setCompactMode(false);
        setSidebarOpen(false);
      }
      return next;
    });
  }, []);

  const handleSelectHostView = useCallback((view: HostViewMode) => {
    setHostView(view);
    try {
      window.localStorage.setItem(HOST_VIEW_STORAGE_KEY, view);
    } catch {
      // Ignore storage errors.
    }
  }, []);

  const handleMinimizeToTray = useCallback(() => {
    if (isTauriRuntime()) {
      void windowHideToTray().catch(() => {
        void windowMinimize().catch(() => {});
      });
    } else {
      notify("info", "Minimized to system tray");
    }
  }, [notify]);

  const handleQuit = useCallback(() => {
    if (isTauriRuntime()) {
      void flushTab().then(() => windowClose(true)).catch((err) => {
        notify("error", `Could not quit OpenWhisper. ${String(err)}`);
      });
    } else {
      notify("info", "Quit requested (Ctrl+Q)");
    }
  }, [notify, flushTab]);

  const handleOpenMeetingDashboard = useCallback(() => {
    void openMeetingDashboard("live")
      .then((links) => {
        notify("success", "Meeting dashboard opened");
        if (!isTauriRuntime() && links.hostUrl) {
          window.open(links.hostUrl, "_blank", "noopener,noreferrer");
        }
      })
      .catch((err) => {
        notify("error", `Could not open Meeting Dashboard: ${String(err)}`);
      });
  }, [notify]);

  const handleViewLogs = useCallback(() => setLogsOpen("view"), []);
  const handleExportLogs = useCallback(() => setLogsOpen("export"), []);

  const handleOpenLogsFolder = useCallback(() => {
    openLogsFolder().catch((err) => notify("error", `Could not open the folder: ${String(err)}`));
  }, [notify]);

  const navigateTo = useCallback(
    (target: string, category?: string) => {
      const normalized = target.trim().toLowerCase();
      if (normalized === "stats") {
        setStatsScope("local");
        setStatsOpen(true);
        return;
      }
      if (normalized === "settings") {
        handleOpenSettings(category);
        return;
      }
      if (normalized === "scratchpad") {
        setScratchpadOpen(true);
        return;
      }
      if (normalized === "history") {
        setCompactMode(false);
        setHostMode(false);
        setActiveTab("quick_record");
        setSidebarOpen(true);
        return;
      }
      if (normalized === "walkthroughs" || normalized === "walkthrough") {
        setCompactMode(false);
        setHostMode(false);
        setActiveTab("walkthrough");
        return;
      }
      if (normalized === "meetings" || normalized === "meeting" || normalized === "meeting_setup") {
        if (normalized === "meeting_setup") setMeetingSetupRequested(true);
        setCompactMode(false);
        setHostMode(false);
        setActiveTab("meeting");
        return;
      }
      if (normalized === "home" || normalized === "quick_record" || normalized === "upload") {
        setCompactMode(false);
        setHostMode(false);
        setActiveTab("quick_record");
        return;
      }
      if (normalized === "personalize") {
        handleOpenSettings("dictionary");
      }
    },
    [handleOpenSettings]
  );

  useEffect(() => {
    if (!invite) return waitForInvite(setInvite);
  }, [invite]);

  // Subscribe to Tauri & mock backend events
  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];
    void Promise.all([
      subscribeEvent("dictation:state", ({ state }) => {
        if (!active) return;
        // Stopping with the mouse, tray or Cancel also ends a latched hold.
        setHandsFree(false);
        if (state === "recording") setUnsavedPreview("");
        setDictationState(state);
      }),
      subscribeEvent("dictation:hands-free", event => {
        if (active) setHandsFree(event.handsFree);
      }),
      subscribeEvent("dictation:unsaved-preview", ({ text }) => {
        if (active) setUnsavedPreview(text);
      }),
      subscribeEvent("remote:status_changed", status => {
        if (active && !status.pairedHostName) setViewerPayload(prev => prev?.meeting?.storedOn ? null : prev);
      }),
      subscribeEvent("speech:status", (status) => {
        if (active) setRuntimeStatus(status);
      }),
      subscribeEvent("updates:checked", (result) => {
        if (active) setUpdateResult(result);
      }),
      subscribeEvent("updates:failed", () => {
        if (active && toastTimerRef.current === null) notify("info", "Could not check for updates.");
      }),
      subscribeEvent("toast", ({ message, tone }) => {
        if (active && message) notify(tone === "danger" ? "error" : tone ?? "info", message);
      }),
      subscribeEvent("gpu:crash_offer", (offer) => {
        if (active && offer?.message) {
          setGpuCrashOffer(offer);
        }
      }),
      subscribeEvent("window:control", ({ action, text }) => {
        if (!active) return;
        if (action === "set_compact_mode") setCompactMode(true);
        if (action === "set_normal_mode") setCompactMode(false);
        // The Scratchpad window may only be opening now, so leave the text where it looks first.
        if (action.includes("scratchpad") && text) {
          window.localStorage.setItem(SCRATCHPAD_STORAGE_KEY, text);
        }
      }),
      subscribeEvent("openwhisper://navigate", ({ destination, category, walkthroughId }) => {
        if (!active || !destination) return;
        if (destination === "walkthrough") setReviewWalkthroughId(walkthroughId);
        navigateTo(destination, category);
      }),
      subscribeEvent("openwhisper://settings-updated", (updated) => {
        if (active && updated) setSettings((prev) => ({ ...prev, ...updated }));
      }),
    ]).then((fns) => {
      if (!active) {
        fns.forEach((fn) => fn());
      } else {
        unlisteners.push(...fns);
      }
    });
    return () => {
      active = false;
      unlisteners.forEach((fn) => fn());
    };
  }, [notify, navigateTo]);

  // Exact upstream desktop keyboard shortcuts (Ctrl+H, Ctrl+Shift+D/C/H, Ctrl+Q, Ctrl+,)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      if (!mod) return;
      const key = e.key.toLowerCase();

      if (key === "," && !e.shiftKey) {
        e.preventDefault();
        handleOpenSettings();
        return;
      }
      if (key === "q" && !e.shiftKey) {
        e.preventDefault();
        if (!e.repeat) handleQuit();
        return;
      }
      if (key === "h" && !e.shiftKey) {
        e.preventDefault();
        if (!compactMode && !hostMode) {
          setSidebarOpen((v) => !v);
        }
        return;
      }
      if (key === "h" && e.shiftKey) {
        e.preventDefault();
        handleToggleHostMode();
        return;
      }
      if (key === "c" && e.shiftKey) {
        e.preventDefault();
        handleToggleCompactMode();
        return;
      }
      if (key === "d" && e.shiftKey) {
        e.preventDefault();
        setCalendarOpen((v) => !v);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [compactMode, hostMode, handleOpenSettings, handleQuit, handleToggleCompactMode, handleToggleHostMode]);

  if (!initialized && isTauriRuntime()) return null;

  const isRecording = dictationState === "recording";

  const sidebarMode: SidebarTab =
    activeTab === "walkthrough"
      ? "walkthroughs"
      : activeTab === "meeting"
        ? "meetings"
        : "history";

  const sidebarEdgeLabel =
    sidebarMode === "walkthroughs"
      ? "Walkthroughs"
      : sidebarMode === "meetings"
        ? "Past Meetings"
        : "History";

  return (
    <ThemeProvider
      initialThemeMode={settings.themeMode}
      initialAccent={settings.accentColor}
      initialFontScale={settings.fontScale}
      onThemeChange={(patch) => void handleUpdateSettings(patch)}
    >
      <div className={`ow-shell ${compactMode ? "ow-shell--compact" : ""}`}>
        {/* Top 32px CustomTitleBar */}
        <CustomTitleBar
          activeTab={activeTab}
          compactMode={compactMode}
          hostMode={hostMode}
          hostView={hostView}
          sidebarOpen={sidebarOpen}
          availableUpdateVersion={
            settings.checkForUpdates && settings.notifyUpdates && currentUpdate?.updateAvailable
              ? currentUpdate.latestVersion : null
          }
          onOpenSettings={handleOpenSettings}
          onOpenGuidedSetup={() => setSetupWizardOpen(true)}
          onMinimizeToTray={handleMinimizeToTray}
          onQuit={handleQuit}
          onToggleSidebar={() => {
            if (!compactMode && !hostMode) setSidebarOpen((v) => !v);
          }}
          onOpenCalendar={() => setCalendarOpen(true)}
          onToggleCompactMode={handleToggleCompactMode}
          onToggleHostMode={handleToggleHostMode}
          onSelectHostView={handleSelectHostView}
          onOpenScratchpad={() => setScratchpadOpen(true)}
          onOpenStats={() => {
            setStatsScope(hostMode ? "host" : "local");
            setStatsOpen(true);
          }}
          onOpenMeetingDashboard={handleOpenMeetingDashboard}
          onViewLogs={handleViewLogs}
          onExportLogs={handleExportLogs}
          onOpenLogsFolder={handleOpenLogsFolder}
          onCheckForUpdates={() => setUpdateModalOpen(true)}
          onOpenAbout={() => setAboutOpen(true)}
          onNotify={notify}
        />

        {/* Body */}
        <div className="ow-shell__body">
          <div className="ow-shell__main">
            {/* Global recovery banners (only in non-compact mode) */}
            {!compactMode && (pendingUpdateError || gpuCrashOffer || showRecovery) && (
              <div className="ow-shell__banners">
                {showRecovery && <MeetingRecoveryBanner recovery={recovery} />}
                {pendingUpdateError && (
                  <StatusBanner
                    tone="danger"
                    title="Previous update failed and was rolled back"
                    message={pendingUpdateError}
                    actions={
                      <button
                        type="button"
                        className="ow-btn ow-btn--neutral ow-btn--sm"
                        onClick={() => setPendingUpdateError(null)}
                      >
                        Dismiss
                      </button>
                    }
                  />
                )}
                {gpuCrashOffer && (
                  <StatusBanner
                    tone="warning"
                    title={`GPU runtime crash detected (${gpuCrashOffer.crashModule})`}
                    message={`${gpuCrashOffer.message}${gpuCrashOffer.crashTime ? ` · ${gpuCrashOffer.crashTime}` : ""}`}
                    actions={
                      <div className="ow-row">
                        <button
                          type="button"
                          className="ow-btn ow-btn--primary ow-btn--sm"
                          disabled={gpuCrashBusy}
                          onClick={async () => {
                            setGpuCrashBusy(true);
                            try {
                              const res = await dismissGpuCrashOffer(true);
                              setGpuCrashOffer(null);
                              const refreshed = await getSettings();
                              setSettings(refreshed);
                              notify(
                                "success",
                                res.switched
                                  ? `Switched speech runtime to ${res.runtime}`
                                  : "Updated GPU recovery preference"
                              );
                            } catch (err) {
                              notify("error", `Could not switch runtime: ${String(err)}`);
                            } finally {
                              setGpuCrashBusy(false);
                            }
                          }}
                        >
                          Switch to CPU
                        </button>
                        <button
                          type="button"
                          className="ow-btn ow-btn--neutral ow-btn--sm"
                          disabled={gpuCrashBusy}
                          onClick={async () => {
                            setGpuCrashBusy(true);
                            try {
                              await dismissGpuCrashOffer(false);
                              setGpuCrashOffer(null);
                              notify("info", "Dismissed GPU crash recovery notice");
                            } catch (err) {
                              notify("error", `Could not dismiss crash offer: ${String(err)}`);
                            } finally {
                              setGpuCrashBusy(false);
                            }
                          }}
                        >
                          Keep GPU
                        </button>
                      </div>
                    }
                  />
                )}
              </div>
            )}

            {/* Mode-specific main viewport */}
            {compactMode ? (
              <CompactRecordView
                settings={settings}
                dictationState={dictationState}
                handsFree={handsFree}
                onDictationStateChange={setDictationState}
                onNotify={notify}
              />
            ) : hostMode ? (
              <HostDashboard
                settings={settings}
                settingsOpen={settingsOpen}
                runtimeStatus={runtimeStatus}
                hostView={hostView}
                onChangeHostView={handleSelectHostView}
                onUpdateSettings={handleUpdateSettings}
                onOpenSettings={handleOpenSettings}
                onOpenHostStats={() => {
                  setStatsScope("host");
                  setStatsOpen(true);
                }}
                onNotify={notify}
              />
            ) : (
              <TabbedContent
                activeTab={activeTab}
                onSelectTab={(next) => {
                  if (activeTab === "walkthrough" && next !== activeTab && (reviewState?.dirty || reviewState?.busy)) {
                    notify("info", reviewState?.dirty ? "Save or discard your storyboard changes before leaving Walkthrough." :
                      "Finish the current walkthrough edit before switching tabs.");
                    return;
                  }
                  if (next === "meeting" && settings.meetingModeNotice) {
                    setShowMeetingNotice(true);
                    return;
                  }
                  setActiveTab(next);
                }}
                isRecording={isRecording}
                onOpenSettings={() => handleOpenSettings()}
                onOpenStats={() => { setStatsScope("local"); setStatsOpen(true); }}
                onMinimizeToTray={handleMinimizeToTray}
              >
                {activeTab === "quick_record" && (
                  <QuickRecordTab
                    settingsOpen={settingsOpen}
                    handsFree={handsFree}
                    unsavedPreview={unsavedPreview}
                    onDismissPreview={() => setUnsavedPreview("")}
                    settings={settings}
                    dictationState={dictationState}
                    runtimeStatus={runtimeStatus}
                    onUpdateSettings={handleUpdateSettings}
                    onDictationStateChange={setDictationState}
                    onOpenSettings={handleOpenSettings}
                    onOpenTranscriptViewer={handleOpenTranscriptViewer}
                    onNotify={notify}
                  />
                )}
                <Suspense fallback={<span role="status">Loading…</span>}>
                  {activeTab === "walkthrough" && (
                    <WalkthroughTab
                      requestedReview={reviewWalkthroughId}
                      onReviewOpened={setReviewWalkthroughId}
                      settings={settings}
                      onOpenSettings={handleOpenSettings}
                      onOpenLibrary={handleOpenLibrary}
                      onReviewChange={setReviewState}
                      onNotify={notify}
                      onWalkthroughsChanged={() => setSidebarRefreshToken((n) => n + 1)}
                    />
                  )}
                  {activeTab === "meeting" && (
                    <MeetingModeTab
                      backgroundMeetings={backgroundMeetings.current}
                      recovery={recovery}
                      pendingMeeting={pendingMeeting}
                      setupRequested={meetingSetupRequested}
                      onSetupShown={() => setMeetingSetupRequested(false)}
                      onMeetingShown={() => setPendingMeeting(null)}
                      settings={settings}
                      onUpdateSettings={handleUpdateSettings}
                      onOpenSettings={handleOpenSettings}
                      onOpenMeetingReader={handleOpenMeetingReader}
                      onNotify={notify}
                      onMeetingsChanged={() => setSidebarRefreshToken((n) => n + 1)}
                    />
                  )}
                </Suspense>
              </TabbedContent>
            )}
          </div>

          {/* Right edge tab + collapsible contextual sidebar (Normal Mode only) */}
          {!compactMode && !hostMode && (
            <>
              <SidebarEdgeTab
                open={sidebarOpen}
                label={sidebarEdgeLabel}
                onToggle={() => setSidebarOpen((v) => !v)}
              />
              <HistorySidebar
                onOpenMeetingReader={handleOpenMeetingReader}
                open={sidebarOpen}
                mode={sidebarMode}
                refreshToken={sidebarRefreshToken}
                onClose={() => setSidebarOpen(false)}
                onOpenCalendar={() => setCalendarOpen(true)}
                onOpenWalkthroughLibrary={handleOpenLibrary}
                onOpenTranscriptViewer={handleOpenTranscriptViewer}
                onNotify={notify}
              />
            </>
          )}
        </div>

        {(hostMode || compactMode) && <FooterBar
          compactMode={compactMode}
          onMinimizeToTray={handleMinimizeToTray}
          onOpenStats={() => {
            setStatsScope(hostMode ? "host" : "local");
            setStatsOpen(true);
          }}
          onOpenSettings={() => handleOpenSettings()}
          onQuit={handleQuit}
        />}

        {showRecovery && recovery.open && recovery.meetings.length > 0 && (
          <MeetingRecoveryDialog recovery={recovery} notify={notify} onChanged={detail => {
            setSidebarRefreshToken(n => n + 1);
            if (detail && activeTab === "meeting") setPendingMeeting(detail);
          }} />
        )}

        {/* SettingsDialog modal (30 destinations) */}
        {settingsOpen && (
          <Suspense fallback={null}>
            <SettingsDialog
              open
              initialDestination={settingsDestination}
              settings={settings}
              updateInfo={currentUpdate}
              setUpdateInfo={setUpdateResult}
              onClose={() => setSettingsOpen(false)}
              onUpdateSettings={handleUpdateSettings}
              onResetSettings={handleResetSettings}
              onOpenGuidedSetup={() => {
                setSettingsOpen(false);
                setSetupWizardOpen(true);
              }}
              onOpenStats={() => {
                setSettingsOpen(false);
                setStatsScope(hostMode ? "host" : "local");
                setStatsOpen(true);
              }}
              onNotify={notify}
            />
          </Suspense>
        )}

        {/* Guided Setup Wizard */}
        {setupWizardOpen && (
          <Suspense fallback={null}>
            <SetupWizard
              open
              speechReady={runtimeStatus?.ready ?? false}
              settings={settings}
              onUpdateSettings={handleUpdateSettings}
              onClose={() => {
                try {
                  if (!window.localStorage.getItem(SETUP_COMPLETED_STORAGE_KEY)) {
                    window.localStorage.setItem(SETUP_COMPLETED_STORAGE_KEY, "skipped");
                  }
                } catch {
                  // Ignore storage errors.
                }
                setSetupWizardOpen(false);
              }}
              onComplete={() => {
                setSetupWizardOpen(false);
                setActiveTab("quick_record");
                notify("success", "Guided Setup complete — ready to dictate!");
              }}
              onOpenAllSettings={(dest) => {
                setSetupWizardOpen(false);
                handleOpenSettings(dest);
              }}
              onNotify={notify}
            />
          </Suspense>
        )}

        {settings.meetingModeNotice && showMeetingNotice && (
          <Modal
            open
            title={settings.meetingModeNotice === "linux_preview" ? "Meeting Mode on Linux" : "Try Meeting Mode on this computer?"}
            onClose={() => setShowMeetingNotice(false)}
            footer={<>
              <button className="ow-btn ow-btn--neutral" onClick={() => setShowMeetingNotice(false)}>Cancel</button>
              <button className="ow-btn ow-btn--primary" onClick={() => {
                const notice = settings.meetingModeNotice;
                if (!notice) return;
                void updateSettings({ acknowledgeMeetingMode: notice }).then((next) => {
                  setSettings(next);
                  setShowMeetingNotice(false);
                  setActiveTab("meeting");
                }).catch((err) => notify("error", "Could not save the acknowledgement. " + String(err)));
              }}>Continue</button>
            </>}
          >
            <p>{settings.meetingModeNotice === "linux_preview"
              ? "Meeting Mode is in preview on Linux. System audio requires PulseAudio or PipeWire with PulseAudio support."
              : "Meeting Mode is experimental on this system. Audio from other participants may be missing."}</p>
            <p>Make a short test recording and check both sides of the conversation before relying on it.</p>
          </Modal>
        )}

        {invite && (
          <Suspense fallback={null}>
            <InviteConfirm
              invite={invite}
              onClose={() => setInvite(null)}
              onNotify={notify}
              onPaired={(status) =>
                void handleUpdateSettings({
                  remotePairedHost: status.pairedHostName,
                  remoteHostAddress: status.pairedHostAddress ?? "",
                  remoteConnected: status.connected,
                })
              }
            />
          </Suspense>
        )}

        {/* Secondary Modals */}
        <StatsModal
          open={statsOpen}
          initialScope={statsScope}
          onClose={() => setStatsOpen(false)}
          onNotify={notify}
        />

        <HistoryCalendarModal
          onOpenMeetingReader={handleOpenMeetingReader}
          open={calendarOpen}
          onClose={() => setCalendarOpen(false)}
          onOpenTranscriptViewer={handleOpenTranscriptViewer}
        />

        <TranscriptViewerModal
          key={viewerPayload?.meeting && recordKey(viewerPayload.meeting)}
          open={viewerPayload !== null}
          title={viewerPayload?.title ?? ""}
          text={viewerPayload?.text ?? ""}
          rawText={viewerPayload?.rawText}
          meeting={viewerPayload?.meeting}
          onMeetingUpdated={(previous, updated) => setViewerPayload(current =>
            current?.meeting === previous ? { ...current, meeting: updated, title: updated.title } : current)}
          onReviewMeeting={showMeetingReview}
          onClose={() => setViewerPayload(null)}
          onNotify={notify}
        />

        {libraryOpen && (
          <Suspense fallback={null}>
            <WalkthroughLibraryModal
              settings={settings}
              open
              initialWalkthroughId={libraryInitialId}
              onResume={() => { setLibraryOpen(false); setActiveTab("walkthrough"); }}
              onClose={() => setLibraryOpen(false)}
              onNotify={notify}
            />
          </Suspense>
        )}

        <AppUpdateModal
          open={updateModalOpen}
          settings={settings}
          initialResult={currentUpdate}
          onUpdateSettings={handleUpdateSettings}
          onResultChange={setUpdateResult}
          onClose={() => setUpdateModalOpen(false)}
          onNotify={notify}
        />

        {scratchpadOpen && (
          <Suspense fallback={null}>
            <ScratchpadModal
              open
              onClose={() => setScratchpadOpen(false)}
              onNotify={notify}
            />
          </Suspense>
        )}

        {/* Help -> View Logs modal */}
        {logsOpen && <Suspense fallback={null}>
          <LogsModal focusExport={logsOpen === "export"} onClose={() => setLogsOpen(null)} onNotify={notify} />
        </Suspense>}

        {/* Help -> About modal */}
        <Modal
          open={aboutOpen}
          title="About OpenWhisper"
          onClose={() => setAboutOpen(false)}
          footer={
            <button type="button" className="ow-btn ow-btn--primary" onClick={() => setAboutOpen(false)}>
              Close
            </button>
          }
        >
          <div className="ow-about-box">
            <div className="ow-about-box__hero">
              <div className="ow-about-box__badge">OW</div>
              <div>
                <strong style={{ fontSize: "16px", color: "var(--ow-text-heading)" }}>
                  {appInfo?.name ?? "OpenWhisper"}
                </strong>
                <div className="ow-muted">
                  Version {appInfo?.version ?? "0.2.0"} &middot; {appInfo?.platform ?? "Desktop"}
                </div>
              </div>
            </div>
            <p>
              Local-first voice dictation, narrated walkthroughs, and Meeting Mode powered by
              Rust, Tauri v2, and dynamic local speech engines.
            </p>
            <p className="ow-muted" style={{ fontSize: "12px" }}>
              Runtime: {runtimeStatus?.runtimeName ?? "NeMo-Speech.cpp"} (
              {runtimeStatus?.deviceActive ?? settings.computeDevice})
            </p>
          </div>
        </Modal>

        {/* Global Ephemeral Desktop Consent Prompt */}
        <ConsentPromptModal onNotify={(msg) => notify("info", msg)} />

        {/* Transient status toast */}
        {toast && (
          <div className={`ow-toast ow-toast--${toast.kind}`} role="status">
            <span className="ow-toast__dot" />
            <span>{toast.message}</span>
          </div>
        )}
      </div>
    </ThemeProvider>
  );
}
