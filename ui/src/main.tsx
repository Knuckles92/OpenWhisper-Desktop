import { lazy, StrictMode, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { useWalkthroughWriting } from "./components/useWalkthroughWriting";
import "./pages/pages.css";
import "./components/SnapPicker.css";
import { ThemeProvider, useTheme } from "./theme";
import "./App.css";
import {
  WaveformOverlay,
  PREVIEW_TEXT_STATES,
  formatLanguageLabel,
  normalizeOverlayLook,
  type OverlayLookId,
  type OverlayState,
  type StreamingTranscript,
} from "./overlays";
import { shortcutLabel } from "./lib/format";
import {
  alignDesktopViewport,
  DEFAULT_OVERLAY_LABEL_PARTS,
  DEFAULT_SETTINGS,
  cancelDictation,
  cancelWalkthrough,
  requestWalkthroughSnap,
  dragFloatingWindow,
  editWalkthroughBoard,
  getCoreSettings,
  DEFAULT_CORE_SETTINGS,
  getActiveWalkthrough,
  getWalkthroughDetail,
  getOverlayState,
  overlayPainted,
  isTauriRuntime,
  resizeOverlay,
  type OverlayStateEvent,
  getSettings,
  hideWindow,
  pauseWalkthrough,
  stopDictation,
  stopWalkthrough,
  subscribeEvent,
  updateSettings,
  type AppSettings,
  type WalkthroughDetail,
} from "./lib/ipc";

// The waveform can be requested before the main window finishes loading.
// Avoid evaluating the settings pages, studio and editors in each overlay.
const WalkthroughColumn = lazy(() => import("./components/WalkthroughColumn").then(m => ({ default: m.WalkthroughColumn })));
const ScratchpadView = lazy(async () => ({ default: (await import("./pages/ScratchpadView")).ScratchpadView }));
const SnapPicker = lazy(async () => ({ default: (await import("./components/SnapPicker")).SnapPicker }));
const LiveDrawingWindow = lazy(async () => ({ default: (await import("./components/LiveDrawingWindow")).LiveDrawingWindow }));
const CallCardWindow = lazy(async () => ({ default: (await import("./components/CallCardWindow")).CallCardWindow }));
const ReaderWindow = lazy(() => import("./components/ReaderWindow"));
const StatsWindow = lazy(() => import("./components/StatsWindow"));

const WalkthroughReadyWindow = lazy(async () => ({
  default: (await import("./components/WalkthroughReadyWindow")).WalkthroughReadyWindow,
}));

type WindowMode = "walkthrough-ready" | "ink" | "main" | "overlay" | "scratchpad" | "snap" | "walkthrough-column" | "call-card" | "reader" | "stats";

function resolveWindowMode(): WindowMode {
  if (typeof window === "undefined") return "main";
  const params = new URLSearchParams(window.location.search);
  const mode = (params.get("window") ?? "").trim().toLowerCase();
  if (
    mode === "overlay" ||
    mode === "reader" ||
    mode === "stats" ||
    mode === "scratchpad" ||
    mode === "ink" ||
    mode === "snap" ||
    mode === "call-card" ||
    mode === "walkthrough-ready" ||
    mode === "walkthrough-column"
  ) {
    return mode;
  }
  return "main";
}

function ThemedWaveformOverlay(props: React.ComponentProps<typeof WaveformOverlay>) {
  const { resolvedTheme } = useTheme();
  return <WaveformOverlay {...props} isDark={resolvedTheme === "dark"} />;
}

export function StandaloneOverlayWindow() {
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const [overlayState, setOverlayState] = useState<OverlayState>(isTauriRuntime() ? "Hidden" : "Recording");
  const [look, setLook] = useState<OverlayLookId>();
  const [recording, setRecording] = useState<Pick<OverlayStateEvent, "recordingGeneration" | "startup">>();
  const [presentation, setPresentation] = useState<OverlayStateEvent>();
  const [noticeText, setNoticeText] = useState("");
  const [noticeDone, setNoticeDone] = useState(false);
  const [errorMessage, setErrorMessage] = useState("");
  const [handsFree, setHandsFree] = useState(false);
  const [destination, setDestination] = useState("");
  const [languageCode, setLanguageCode] = useState<string>(DEFAULT_SETTINGS.language);
  const [languageName, setLanguageName] = useState<string>(
    formatLanguageLabel(DEFAULT_SETTINGS.language)
  );
  const [activeWalkthroughId, setActiveWalkthroughId] = useState<string | null>(null);
  const overlayRoot = useRef<HTMLDivElement>(null);
  const [transcript, setTranscript] = useState<StreamingTranscript>({
    stable: "",
    tail: "",
  });
  const [completedTranscript, setCompletedTranscript] = useState("");
  const audioLevelRef = useRef(0);

  const languageChoices = useMemo(
    () => settings.dictationLanguages.filter((code) => settings.languageOptions.includes(code)),
    [settings.dictationLanguages, settings.languageOptions]
  );

  const settingsRef = useRef(DEFAULT_SETTINGS);
  const applyLoadedSettings = useCallback((s: AppSettings, initial = false) => {
    settingsRef.current = s;
    setSettings(s);
    // A slow startup read must not restart an animation already resumed
    // from the native window. Subsequent settings edits still take effect.
    setLook(current => initial && current ? current : normalizeOverlayLook(s.overlayLook));
    const lang = (s.language || "en").trim().toLowerCase();
    setLanguageCode(lang);
    setLanguageName(formatLanguageLabel(lang));
  }, []);

  useEffect(() => {
    document.documentElement.classList.add("ow-window-transparent");
    document.body.classList.add("ow-window-transparent");
    void getSettings().then(s => {
      if (settingsRef.current === DEFAULT_SETTINGS) applyLoadedSettings(s, true);
    });
    void getActiveWalkthrough().then((wt) => {
      if (wt && (wt.status === "capturing" || wt.status === "paused")) {
        setActiveWalkthroughId(wt.id);
      }
    });
    return () => {
      document.documentElement.classList.remove("ow-window-transparent");
      document.body.classList.remove("ow-window-transparent");
    };
  }, [applyLoadedSettings]);

  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];
    let receivedState = false;
    let receivedLevel = false;
    let receivedPreview = false;
    // Accept events that beat the initial state query, then keep previews
    // strictly within the current listening session.
    let acceptsPreview = true;
    let generation: number | undefined;
    const applyOverlay = (ev: OverlayStateEvent) => {
      if (!active) return;
      acceptsPreview = ev.state !== "Idle" && ev.look !== "hidden" && PREVIEW_TEXT_STATES.has(ev.state);
      if (!acceptsPreview || (receivedState && generation !== ev.recordingGeneration)) {
        receivedPreview = false;
        receivedLevel = false;
        setTranscript({ stable: "", tail: "" });
      }
      if (receivedState && generation !== ev.recordingGeneration && ev.recordingGeneration != null) {
        setCompletedTranscript("");
      }
      generation = ev.recordingGeneration;
      receivedState = true;
      setPresentation(ev);
      if (ev.state === "Hidden" || ev.state === "Idle" || ev.look === "hidden") {
        setOverlayState("Hidden");
        setRecording(undefined);
        setHandsFree(false);
        setDestination("");
        setErrorMessage("");
        audioLevelRef.current = 0;
        return;
      }
      setOverlayState(ev.state);
      if (ev.recordingGeneration != null) {
        const { recordingGeneration, startup } = ev;
        setRecording(prev => prev?.recordingGeneration === recordingGeneration ? prev : { recordingGeneration, startup });
        if (startup && !receivedLevel) audioLevelRef.current = startup.level;
        if (startup?.preview && !receivedPreview) {
          const { stable, tail, text } = startup.preview;
          setTranscript({ stable: stable || (!tail && text ? text : ""), tail: tail || "" });
        }
      } else {
        setRecording(undefined);
      }
      if (ev.look) setLook(normalizeOverlayLook(ev.look));
      setNoticeText(ev.noticeText ?? "");
      setNoticeDone(ev.noticeDone ?? false);
      setErrorMessage(ev.errorMessage ?? "");
      setHandsFree(ev.handsFree ?? false);
      if (ev.state !== "Processing" && ev.state !== "CleaningUp") {
        setDestination(ev.recordingDestination ?? "");
      }
      if (ev.languageCode !== undefined) {
        setLanguageCode(ev.languageCode);
        setLanguageName(ev.languageName ?? formatLanguageLabel(ev.languageCode));
      } else if (ev.languageName !== undefined) {
        setLanguageName(ev.languageName);
      }
    };
    void Promise.all([
      subscribeEvent("overlay:state", applyOverlay),
      subscribeEvent("openwhisper://history-added", (entry) => {
        if (active && entry?.text?.trim()) {
          setCompletedTranscript(entry.text.trim());
        }
      }),
      subscribeEvent("openwhisper://settings-updated", (updated) => {
        if (active && updated) applyLoadedSettings({ ...settingsRef.current, ...updated });
      }),
      subscribeEvent("walkthrough:updated", (ev) => {
        if (!active) return;
        if (ev.status === "capturing") {
          setActiveWalkthroughId(ev.walkthroughId);
          setOverlayState("Walkthrough");
        } else if (ev.status === "paused") {
          setActiveWalkthroughId(ev.walkthroughId);
          setOverlayState("WalkthroughPaused");
        } else if (ev.walkthroughId === activeWalkthroughId && (ev.status === "ready" || ev.status === "interrupted")) {
          setActiveWalkthroughId(null);
        }
      }),
      subscribeEvent("audio:level", ({ level, source }) => {
        if (!active || (source && source !== "mic")) return;
        receivedLevel = true;
        audioLevelRef.current = Math.max(0, Math.min(1, level));
      }),
      subscribeEvent("dictation:preview", ({ stable, tail, text }) => {
        if (!active || !acceptsPreview) return;
        receivedPreview = true;
        setTranscript({
          stable: stable || (!tail && text ? text : ""),
          tail: tail || "",
        });
      }),
    ]).then((fns) => {
      if (!active) fns.forEach((f) => f());
      else {
        unlisteners.push(...fns);
        // Subscribe first. A live event always supersedes a slower initial snapshot.
        void getOverlayState().then((snapshot) => {
          if (snapshot && !receivedState) applyOverlay(snapshot);
        });
      }
    });
    return () => {
      active = false;
      unlisteners.forEach((f) => f());
    };
  }, [activeWalkthroughId, applyLoadedSettings]);

  const handleSelectLanguage = useCallback(async (code: string) => {
    try {
      applyLoadedSettings(await updateSettings({ activeLanguage: code }));
    } catch (error) {
      console.warn("Could not switch dictation languages", error);
    }
  }, [applyLoadedSettings]);

  const handleCycleLanguage = useCallback(() => {
    if (languageChoices.length < 2) return;
    const cur = (languageCode || settings.language || "en").toLowerCase();
    const idx = languageChoices.findIndex((c) => c.toLowerCase() === cur);
    const nextCode = languageChoices[(idx + 1) % languageChoices.length];
    void handleSelectLanguage(nextCode);
  }, [handleSelectLanguage, languageChoices, languageCode, settings.language]);

  const handleStopDictation = useCallback(async () => {
    try {
      const res = await stopDictation();
      if (res.entry?.text?.trim()) {
        setCompletedTranscript(res.entry.text.trim());
      }
    } catch (err) {
      console.warn("Could not stop dictation from overlay", err);
    }
  }, []);

  const handleCancelDictation = useCallback(async () => {
    try {
      await cancelDictation();
    } catch (err) {
      console.warn("Could not cancel dictation from overlay", err);
    }
  }, []);

  const handleCopyOverlay = useCallback(async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
    } catch (err) {
      console.warn("Could not copy overlay text", err);
    }
  }, []);

  const handleWalkthroughSnap = useCallback(async () => {
    try {
      if (activeWalkthroughId) await requestWalkthroughSnap(activeWalkthroughId);
    } catch (err) {
      setErrorMessage(String(err));
    }
  }, [activeWalkthroughId]);

  const handleWalkthroughFinish = useCallback(async () => {
    if (!activeWalkthroughId) {
      setOverlayState("Hidden");
      return;
    }
    await stopWalkthrough(activeWalkthroughId);
    setActiveWalkthroughId(null);
    setOverlayState("MomentNotice");
    setNoticeText("Walkthrough saved");
    setNoticeDone(true);
  }, [activeWalkthroughId]);

  const handleWalkthroughTogglePause = useCallback(async () => {
    if (!activeWalkthroughId) return;
    const willPause = overlayState !== "WalkthroughPaused";
    await pauseWalkthrough(activeWalkthroughId, willPause);
    setOverlayState(willPause ? "WalkthroughPaused" : "Walkthrough");
  }, [activeWalkthroughId, overlayState]);

  useEffect(() => {
    const root = overlayRoot.current;
    if (!root || !isTauriRuntime()) return;
    const observer = new ResizeObserver(([entry]) => {
      void resizeOverlay(Math.ceil(entry.contentRect.height));
    });
    observer.observe(root);
    return () => observer.disconnect();
  }, []);

  const resolvedParts = settings.overlayLabelParts ?? DEFAULT_OVERLAY_LABEL_PARTS;
  const labelParts = useMemo(
    () => ({
      dot: settings.overlayShowLabels && resolvedParts.dot,
      text: settings.overlayShowLabels && resolvedParts.status,
      clock: settings.overlayShowLabels && resolvedParts.timer,
    }),
    [resolvedParts.dot, resolvedParts.status, resolvedParts.timer, settings.overlayShowLabels]
  );

  const controlHotkeys = useMemo(
    () => ({
      stop: settings.globalHotkeysEnabled ? shortcutLabel(settings.recordToggleHotkey) : "",
      cancel: settings.globalHotkeysEnabled ? shortcutLabel(settings.cancelHotkey) : "",
    }),
    [settings.globalHotkeysEnabled, settings.recordToggleHotkey, settings.cancelHotkey]
  );

  return (
    <ThemeProvider
      initialThemeMode={settings.themeMode}
      initialAccent={settings.accentColor}
      initialAccentPinned={settings.accentPinned}
      initialFontScale={settings.fontScale}
    >
      <div
        ref={overlayRoot}
        className="ow-standalone-overlay-root"
        style={presentation?.fadeOutMs ? { animation: `ow-overlay-fade ${presentation.fadeOutMs}ms linear forwards` } : undefined}
      >
        <ThemedWaveformOverlay
          state={overlayState}
          paintGeneration={recording?.recordingGeneration ?? presentation?.paintGeneration}
          startup={recording?.startup ?? presentation?.startup}
          onPainted={overlayPainted}
          look={look ?? normalizeOverlayLook(settings.overlayLook)}
          audioLevelRef={audioLevelRef}
          normalizedAudio
          accentPreset={settings.accentColor}
          previewLayout={settings.previewLayout === "bottom_bar" ? "footer" : "header"}
          previewFontSizePt={settings.previewFontSizePt}
          transcript={transcript}
          completedTranscript={completedTranscript}
          processingStage={presentation?.processingStage}
          processingLabel={presentation?.processingLabel}
          cleaningLabel={presentation?.cleaningLabel}
          largeFileSizeMb={presentation?.largeFileSizeMb}
          momentId={presentation?.momentId}
          caption={presentation?.caption}
          noticeText={noticeText}
          noticeDone={noticeDone}
          errorMessage={errorMessage}
          handsFree={handsFree}
          recordingDestination={destination}
          languageCode={languageCode}
          languageName={languageName}
          languageChoices={languageChoices}
          onCycleLanguage={handleCycleLanguage}
          onSelectLanguage={(code) => void handleSelectLanguage(code)}
          labelParts={labelParts}
          showWalkthroughControls={Boolean(activeWalkthroughId)}
          walkthroughHotkeys={{ snap: settings.screenshotHotkey, finish: settings.walkthroughHotkey }}
          controlHotkeys={controlHotkeys}
          onStop={() => void handleStopDictation()}
          onCancel={() => void handleCancelDictation()}
          onCopy={(text) => void handleCopyOverlay(text)}
          onWalkthroughSnap={() => void handleWalkthroughSnap()}
          onWalkthroughFinish={() => void handleWalkthroughFinish()}
          onWalkthroughTogglePause={() => void handleWalkthroughTogglePause()}
          draggable
          onNativeDrag={isTauriRuntime() ? dragFloatingWindow : undefined}
          mode="standalone"
        />
      </div>
    </ThemeProvider>
  );
}

function StandaloneTheme({ zoomWindow, children }: { zoomWindow?: boolean; children: React.ReactNode }) {
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  useEffect(() => {
    void getSettings().then(setSettings);
    let active = true;
    let unlisten: (() => void) | null = null;
    void subscribeEvent("openwhisper://settings-updated", (updated) => {
      if (active && updated) {
        setSettings((prev) => ({ ...prev, ...(updated as Partial<AppSettings>) }));
      }
    }).then((fn) => {
      if (!active) fn();
      else unlisten = fn;
    });
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);
  return (
    <ThemeProvider
      zoomWindow={zoomWindow}
      initialThemeMode={settings.themeMode}
      initialAccent={settings.accentColor}
      initialAccentPinned={settings.accentPinned}
      initialFontScale={settings.fontScale}
    >
      {children}
    </ThemeProvider>
  );
}

export function StandaloneScratchpadWindow() {
  return <StandaloneTheme zoomWindow><ScratchpadView standalone /></StandaloneTheme>;
}

export function StandaloneSnapWindow() {
  return <StandaloneTheme><SnapPicker/></StandaloneTheme>;
}

export function StandaloneWalkthroughColumnWindow() {
  const [settings, setSettings] = useState(DEFAULT_SETTINGS);
  const [core, setCore] = useState(DEFAULT_CORE_SETTINGS);
  const [walkthrough, setWalkthrough] = useState<WalkthroughDetail | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const revision = useRef(0);
  const writing = useWalkthroughWriting();
  const writingId = writing.job?.automatic ? writing.job.id : undefined;
  const sync = useCallback(async () => {
    const token = ++revision.current;
    const active = writingId ? await getWalkthroughDetail(writingId) : await getActiveWalkthrough();
    if (revision.current !== token) return;
    setWalkthrough(writingId || active?.status === "capturing" || active?.status === "paused" ? active : null);
  }, [writingId]);
  useEffect(() => {
    const prefs = () => {
      void getSettings().then(setSettings);
      void getCoreSettings().then(setCore);
    };
    prefs();
    const updates = subscribeEvent("walkthrough:updated", () => void sync());
    const preferences = subscribeEvent("openwhisper://settings-updated", prefs);
    const errors = subscribeEvent("snap:error", ({ message }) => setError(message));
    void updates.then(sync);
    return () => {
      ++revision.current;
      void updates.then((stop) => stop());
      void preferences.then((stop) => stop());
      void errors.then((stop) => stop());
    };
  }, [sync]);

  const run = async (action: (id: string) => Promise<unknown>) => {
    if (!walkthrough || pending.current) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      await action(walkthrough.id);
      await sync();
    } catch (err) {
      setError(String(err));
    } finally {
      pending.current = false;
      setBusy(false);
    }
  };

  return <ThemeProvider initialThemeMode={settings.themeMode} initialAccent={settings.accentColor}
    initialAccentPinned={settings.accentPinned} initialFontScale={settings.fontScale}>
    <div className="ow-standalone-column-root">
      {walkthrough ? <WalkthroughColumn key={walkthrough.id} detail={walkthrough}
        writing={writingId === walkthrough.id ? writing : undefined}
        busy={busy} error={error} snapMode={core.walkthrough_snap_mode} autoMode={Boolean(walkthrough.autoMode)}
        snapKey={settings.globalHotkeysEnabled ? settings.screenshotHotkey : ""}
        finishKey={settings.globalHotkeysEnabled ? settings.walkthroughHotkey : ""}
        onSnap={(mode) => void run((id) => requestWalkthroughSnap(id, mode))}
        onEdit={(edit) => void run((id) => editWalkthroughBoard(id, edit))}
        onTogglePause={() => void run((id) => pauseWalkthrough(id, walkthrough.status !== "paused"))}
        onFinish={() => void run(stopWalkthrough)}
        onCancel={() => void run(cancelWalkthrough)}
      /> : <button className="ow-btn ow-btn--neutral" onClick={() => void hideWindow("walkthrough")}>Close walkthrough panel</button>}
    </div>
  </ThemeProvider>;
}

const windowMode = resolveWindowMode();
if (windowMode === "walkthrough-ready" || windowMode === "walkthrough-column" || windowMode === "ink") {
  document.documentElement.classList.add("ow-window-transparent");
  document.body.classList.add("ow-window-transparent");
}

async function mount() {
  if (typeof document === "undefined" || !document.getElementById("root")) return;
  // Start the main chunk while Windows reports its scale. Floating windows
  // never request it, even when they start before the studio.
  const studio = windowMode === "main" ? import("./App") : null;
  await alignDesktopViewport().catch((error) => console.warn("Could not align window scale", error));
  const App = studio && (await studio).App;
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <Suspense fallback={null}>
      {windowMode === "overlay" ? (
        <StandaloneOverlayWindow />
      ) : windowMode === "scratchpad" ? (
        <StandaloneScratchpadWindow />
      ) : windowMode === "ink" ? (
        <LiveDrawingWindow />
      ) : windowMode === "snap" ? (
        <StandaloneSnapWindow />
      ) : windowMode === "reader" ? (
        <StandaloneTheme zoomWindow><ReaderWindow /></StandaloneTheme>
      ) : windowMode === "stats" ? (
        <StandaloneTheme zoomWindow><StatsWindow /></StandaloneTheme>
      ) : windowMode === "call-card" ? (
        <StandaloneTheme>
          <CallCardWindow />
        </StandaloneTheme>
      ) : windowMode === "walkthrough-ready" ? (
        <WalkthroughReadyWindow />
      ) : windowMode === "walkthrough-column" ? (
        <StandaloneWalkthroughColumnWindow />
      ) : (
        App && <App />
      )}
      </Suspense>
    </StrictMode>
  );
}

void mount();
