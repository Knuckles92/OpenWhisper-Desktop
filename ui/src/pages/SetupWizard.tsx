import { shortcutLabel } from "../lib/format";
import { SpeechSetup } from "../components/SpeechSetup";
import { useEffect, useState } from "react";
import {
  Check,
  FolderInput,
  Laptop,
  Mic,
  Monitor,
  Server,
  Sparkles,
  Zap,
} from "lucide-react";
import {
  AudioLevelMeter,
  HotkeyCaptureInput,
  SegmentedControl,
  StatusBanner,
  Switch,
} from "../components";
import {
  DEFAULT_SETTINGS,
  importOpenWhisperData,
  isTauriRuntime,
  listAudioDevices,
  listSpeechModels,
  setRemoteHostMode,
  startMicTest,
  stopMicTest,
  subscribeEvent,
  type AppSettings,
  type AudioDevice,
  type CleanupLevel,
  type RecordingTriggerMode,
  type SpeechModelInfo,
} from "../lib/ipc";
import { isLocalBackend } from "../lib/speechEngines";
import "./settings/settingsDialog.css";

import { SETUP_COMPLETED_STORAGE_KEY } from "../lib/storageKeys";
export { SETUP_COMPLETED_STORAGE_KEY };

export type SetupWizardNotify =
  | ((message: string) => void)
  | ((kind: "info" | "success" | "warning" | "error", message: string) => void);

export interface SetupWizardProps {
  open: boolean;
  speechReady: boolean;
  settings: AppSettings;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onClose: () => void;
  onComplete?: () => void;
  onOpenAllSettings?: (destination?: string) => void;
  onNotify?: SetupWizardNotify;
}

type GuidedStep = "welcome" | "record" | "cleanup" | "output" | "ready";
type SetupRole = "local" | "client" | "host";

function emitNotify(
  onNotify: SetupWizardNotify | undefined,
  kind: "info" | "success" | "warning" | "error",
  message: string
): void {
  if (!onNotify) return;
  if (onNotify.length >= 2) {
    (onNotify as (k: "info" | "success" | "warning" | "error", m: string) => void)(kind, message);
  } else {
    (onNotify as (m: string) => void)(message);
  }
}

const CLEANUP_EXAMPLES: Record<"light" | "medium" | "high", { said: string; got: string }> = {
  light: {
    said: "um meet at two, actually three",
    got: "Meet at two, actually three.",
  },
  medium: {
    said: "Meet at two, actually three.",
    got: "Meet at 3.",
  },
  high: {
    said: "hey could you maybe send over the Q3 deck when you get a chance today",
    got: "Could you send the Q3 deck today?",
  },
};

export function SetupWizard({
  open,
  speechReady,
  settings,
  onUpdateSettings,
  onClose,
  onComplete,
  onOpenAllSettings,
  onNotify,
}: SetupWizardProps) {
  const [step, setStep] = useState<GuidedStep>("welcome");
  const [role, setRole] = useState<SetupRole>("local");
  const [devices, setDevices] = useState<AudioDevice[]>([]);
  const [models, setModels] = useState<SpeechModelInfo[]>([]);
  const [micTesting, setMicTesting] = useState(false);
  const [micLevel, setMicLevel] = useState(0);
  const [tryText, setTryText] = useState("");

  // Optional import disclosure on Welcome
  const [showImport, setShowImport] = useState(false);
  const [importPath, setImportPath] = useState("%LOCALAPPDATA%\\OpenWhisper");
  const [importBusy, setImportBusy] = useState(false);
  const [importSummary, setImportSummary] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setStep("welcome");
    setMicTesting(false);
    setTryText("");
    setRole(settings.selectedBackend === "remote" ? "client" : "local");
    void Promise.all([listAudioDevices(), listSpeechModels()])
      .then(([d, m]) => {
        setDevices(d);
        setModels(m);
      })
      .catch((err) => emitNotify(onNotify, "error", `Could not load setup options: ${String(err)}`));
  }, [open, onNotify]);

  // Real startMicTest / stopMicTest + audio:level listener
  useEffect(() => {
    if (!open || !micTesting) {
      setMicLevel(0);
      return;
    }
    let active = true;
    let receivedReal = false;
    let startedBackend = false;
    let unlisten: (() => void) | null = null;

    void startMicTest(settings.audioInputDeviceId)
      .then((res) => {
        if (!active) {
          void stopMicTest();
          return;
        }
        startedBackend = res.active;
      })
      .catch((err) => {
        if (active) {
          emitNotify(onNotify, "error", `Could not start mic test: ${String(err)}`);
          setMicTesting(false);
        }
      });

    void subscribeEvent("audio:level", ({ level }) => {
      if (!active) return;
      receivedReal = true;
      setMicLevel(Math.max(0, Math.min(1, level)));
    }).then((fn) => {
      if (!active) fn();
      else unlisten = fn;
    });

    const timer = !isTauriRuntime()
      ? window.setInterval(() => {
          if (!receivedReal) {
            setMicLevel(0.2 + Math.abs(Math.sin(Date.now() / 185)) * 0.48 + Math.random() * 0.2);
          }
        }, 90)
      : null;

    return () => {
      active = false;
      unlisten?.();
      if (timer !== null) window.clearInterval(timer);
      if (startedBackend || isTauriRuntime()) {
        void stopMicTest().catch(() => {});
      }
    };
  }, [open, micTesting, settings.audioInputDeviceId, onNotify]);

  // Escape closes wizard cleanly
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setMicTesting(false);
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  const recordShortcut = settings.globalHotkeysEnabled ? shortcutLabel(settings.recordToggleHotkey) : "";
  const activeModel = models.find((m) => m.id === settings.selectedModelId);
  const local = isLocalBackend(settings.selectedBackend);
  const activeCleanupLevel: "light" | "medium" | "high" =
    settings.cleanupLevel === "light" || settings.cleanupLevel === "high"
      ? settings.cleanupLevel
      : "medium";

  const handleSelectRole = async (next: SetupRole) => {
    setRole(next);
    if (next === "local") {
      if (!local) await onUpdateSettings({ selectedBackend: DEFAULT_SETTINGS.selectedBackend });
    } else if (next === "client") {
      await onUpdateSettings({ selectedBackend: "remote" });
    } else if (next === "host") {
      if (!local) await onUpdateSettings({ selectedBackend: DEFAULT_SETTINGS.selectedBackend });
      try {
        await setRemoteHostMode(true);
      } catch {
        // Ignore if host server cannot bind in browser preview
      }
    }
  };

  const handleFinish = () => {
    try {
      window.localStorage.setItem(SETUP_COMPLETED_STORAGE_KEY, "1");
    } catch {
      // Ignore storage errors
    }
    setMicTesting(false);
    if (speechReady && onComplete) {
      onComplete();
    } else {
      onClose();
    }
  };

  const openSettingsDest = (dest?: string) => {
    setMicTesting(false);
    if (onOpenAllSettings) {
      onOpenAllSettings(dest);
    } else {
      onClose();
    }
  };

  const stepIndex =
    step === "record" ? 1 : step === "cleanup" ? 2 : step === "output" ? 3 : step === "ready" ? 4 : 0;

  return (
    <div
      className="ow-sd-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Set up OpenWhisper"
      onClick={() => {
        setMicTesting(false);
        onClose();
      }}
    >
      <div className="ow-gs-window" onClick={(e) => e.stopPropagation()}>
        {/* Header: Icon + "Set up OpenWhisper" + "All settings" link */}
        <header className="ow-gs-header">
          <div className="ow-row" style={{ gap: "10px" }}>
            <span className="ow-sd-header__icon" aria-hidden="true">
              <Mic size={16} />
            </span>
            <strong style={{ fontSize: "15px", color: "var(--ow-text-heading)" }}>
              Set up OpenWhisper
            </strong>
          </div>
          <button
            type="button"
            className="ow-sd-link"
            style={{ padding: 0, margin: 0, fontSize: "13px" }}
            onClick={() => openSettingsDest("overview")}
          >
            All settings
          </button>
        </header>

        {/* 3-Step Progress Bar (shown on Record, Clean up, Output, Ready) */}
        {step !== "welcome" && (
          <div className="ow-gs-steps" role="tablist" aria-label="Guided setup steps">
            {(
              [
                { id: "record", num: 1, label: "Record" },
                { id: "cleanup", num: 2, label: "Clean up" },
                { id: "output", num: 3, label: "Output" },
              ] as const
            ).map((s) => {
              const done = stepIndex > s.num;
              const active = stepIndex === s.num;
              return (
                <button
                  key={s.id}
                  type="button"
                  className={[
                    "ow-gs-step",
                    active ? "ow-gs-step--active" : "",
                    done ? "ow-gs-step--done" : "",
                  ]
                    .filter(Boolean)
                    .join(" ")}
                  onClick={() => {
                    setMicTesting(false);
                    setStep(s.id);
                  }}
                >
                  {done ? <Check size={13} /> : <span>{s.num}</span>}
                  <span>{s.label}</span>
                </button>
              );
            })}
          </div>
        )}

        {/* Step Body */}
        <div className="ow-gs-body">
          {/* ── Step 0: Welcome ── */}
          {step === "welcome" && (
            <>
              <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
                <span
                  className="ow-sd-header__icon"
                  style={{ width: 54, height: 54, borderRadius: 14 }}
                >
                  <Mic size={28} />
                </span>
                <div>
                  <h2 style={{ fontSize: "24px", fontWeight: 700, margin: 0, color: "var(--ow-text-heading)" }}>
                    Welcome to OpenWhisper
                  </h2>
                  <p className="ow-muted" style={{ fontSize: "13.5px", marginTop: "4px" }}>
                    Speak, and your words appear wherever you&apos;re typing. Three quick choices
                    and you&apos;re ready.
                  </p>
                </div>
              </div>

              {/* Role Cards: Local | Client | Host */}
              <div className="ow-gs-roles">
                {(
                  [
                    {
                      id: "local" as const,
                      title: "Local",
                      desc: "Transcribe speech privately on this computer with Parakeet.",
                      icon: <Monitor size={16} className="ow-ic-blue" />,
                    },
                    {
                      id: "client" as const,
                      title: "Client",
                      desc: "Send audio to a faster paired OpenWhisper Host on LAN/Tailscale.",
                      icon: <Laptop size={16} className="ow-ic-purple" />,
                    },
                    {
                      id: "host" as const,
                      title: "Host",
                      desc: "Use locally and share this computer's GPU with your other devices.",
                      icon: <Server size={16} className="ow-ic-green" />,
                    },
                  ] as const
                ).map((r) => (
                  <button
                    key={r.id}
                    type="button"
                    className={`ow-gs-role-card ${role === r.id ? "ow-gs-role-card--active" : ""}`}
                    onClick={() => void handleSelectRole(r.id)}
                  >
                    <div className="ow-row" style={{ gap: "7px" }}>
                      {r.icon}
                      <strong style={{ fontSize: "13.5px" }}>{r.title}</strong>
                    </div>
                    <span className="ow-muted" style={{ fontSize: "11.5px", lineHeight: 1.4 }}>
                      {r.desc}
                    </span>
                  </button>
                ))}
              </div>

              {/* 3-Step Overview Card */}
              <div className="ow-gs-card" style={{ gap: "12px" }}>
                <div className="ow-row" style={{ gap: "12px", alignItems: "flex-start" }}>
                  <Mic size={17} className="ow-ic-blue" style={{ marginTop: "2px" }} />
                  <div>
                    <strong style={{ fontSize: "13.5px" }}>Record</strong>
                    <div className="ow-muted" style={{ fontSize: "12.5px" }}>
                      Your microphone and the shortcut that starts dictation.
                    </div>
                  </div>
                </div>
                <div className="ow-row" style={{ gap: "12px", alignItems: "flex-start" }}>
                  <Sparkles size={17} className="ow-ic-purple" style={{ marginTop: "2px" }} />
                  <div>
                    <strong style={{ fontSize: "13.5px" }}>Clean up</strong>
                    <div className="ow-muted" style={{ fontSize: "12.5px" }}>
                      Optional AI tidying for punctuation and filler words.
                    </div>
                  </div>
                </div>
                <div className="ow-row" style={{ gap: "12px", alignItems: "flex-start" }}>
                  <Zap size={17} className="ow-ic-green" style={{ marginTop: "2px" }} />
                  <div>
                    <strong style={{ fontSize: "13.5px" }}>Output</strong>
                    <div className="ow-muted" style={{ fontSize: "12.5px" }}>
                      Paste into the app you&apos;re using, copy it, or both.
                    </div>
                  </div>
                </div>
              </div>

              {/* Optional Bring Over Existing Data */}
              <div>
                <button
                  type="button"
                  className="ow-sd-link"
                  style={{ padding: 0, margin: 0, fontSize: "12.5px" }}
                  onClick={() => setShowImport((v) => !v)}
                >
                  <FolderInput size={13} />
                  <span>{showImport ? "Hide data import" : "Bring over existing OpenWhisper data…"}</span>
                </button>
                {showImport && (
                  <div className="ow-sd-subcard" style={{ marginTop: "8px", display: "flex", flexDirection: "column", gap: "8px" }}>
                    <div className="ow-row" style={{ gap: "8px" }}>
                      <input
                        className="ow-input ow-mono"
                        value={importPath}
                        onChange={(e) => setImportPath(e.target.value)}
                        placeholder="%LOCALAPPDATA%\OpenWhisper"
                      />
                      <button
                        type="button"
                        className="ow-btn ow-btn--neutral ow-btn--sm"
                        disabled={importBusy || !importPath.trim()}
                        onClick={async () => {
                          setImportBusy(true);
                          try {
                            const res = await importOpenWhisperData(importPath);
                            const msg = `Imported ${res.importedEntries} transcripts & ${res.importedDictionary} dictionary words`;
                            setImportSummary(msg);
                            emitNotify(onNotify, "success", msg);
                          } catch (err) {
                            emitNotify(onNotify, "error", `Import failed: ${String(err)}`);
                          } finally {
                            setImportBusy(false);
                          }
                        }}
                      >
                        {importBusy ? "Importing…" : "Import"}
                      </button>
                    </div>
                    {importSummary && (
                      <div style={{ fontSize: "12px", color: "var(--ow-success-text)" }}>
                        {importSummary}
                      </div>
                    )}
                  </div>
                )}
              </div>

              <div className="ow-muted" style={{ fontSize: "12px" }}>
                Takes about a minute. Every choice saves as you go, and you can come back any time
                from File &rarr; Guided setup.
              </div>
            </>
          )}

          {/* ── Step 1: Record ── */}
          {step === "record" && (
            <>
              <div>
                <h2 style={{ fontSize: "21px", fontWeight: 700, margin: 0, color: "var(--ow-text-heading)" }}>
                  How will you record?
                </h2>
                <p className="ow-muted" style={{ fontSize: "13px", marginTop: "4px" }}>
                  Pick a microphone and the shortcut that starts dictation.
                </p>
              </div>

              <div className="ow-gs-card">
                {/* Microphone + Test */}
                <div className="ow-row ow-row--between ow-row--wrap" style={{ gap: "10px" }}>
                  <div style={{ flex: "1 1 200px" }}>
                    <strong style={{ fontSize: "13.5px" }}>Microphone</strong>
                    <div className="ow-muted" style={{ fontSize: "12px" }}>
                      The one OpenWhisper listens to. Test it to see that it hears you.
                    </div>
                  </div>
                  <div className="ow-row" style={{ gap: "6px" }}>
                    <select
                      className="ow-select"
                      style={{ width: "210px" }}
                      value={settings.audioInputDeviceId ?? ""}
                      onChange={(e) =>
                        void onUpdateSettings({ audioInputDeviceId: e.target.value || null })
                      }
                    >
                      <option value="">System default</option>
                      {devices.map((d) => (
                        <option key={d.id} value={d.id}>
                          {d.name}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className={`ow-btn ow-btn--sm ${micTesting ? "ow-btn--danger" : "ow-btn--neutral"}`}
                      onClick={() => setMicTesting((v) => !v)}
                    >
                      {micTesting ? "Stop" : "Test"}
                    </button>
                  </div>
                </div>

                {micTesting && (
                  <AudioLevelMeter
                    level={micLevel}
                    active={micTesting}
                    label={
                      devices.find((d) => d.id === settings.audioInputDeviceId)?.name ??
                      "System default microphone"
                    }
                  />
                )}

                {/* Shortcut */}
                <div style={{ borderTop: "1px solid var(--ow-border-subtle)", paddingTop: "12px" }}>
                  <HotkeyCaptureInput
                    bindingId="recordToggleHotkey"
                    label="Shortcut"
                    value={settings.recordToggleHotkey}
                    defaultValue={DEFAULT_SETTINGS.recordToggleHotkey}
                    onChange={(next) => {
                      void onUpdateSettings({ recordToggleHotkey: next });
                      emitNotify(onNotify, "success", `Record shortcut set to ${next}`);
                    }}
                  />
                  <div className="ow-muted" style={{ fontSize: "12px", marginTop: "3px" }}>
                    Press it to start dictating, and again to stop.
                  </div>
                </div>

                {/* Press or hold */}
                <div
                  className="ow-row ow-row--between ow-row--wrap"
                  style={{ borderTop: "1px solid var(--ow-border-subtle)", paddingTop: "12px", gap: "10px" }}
                >
                  <div style={{ flex: "1 1 200px" }}>
                    <strong style={{ fontSize: "13.5px" }}>Press or hold</strong>
                    <div className="ow-muted" style={{ fontSize: "12px" }}>
                      Press once and talk as long as you like, or hold like a walkie-talkie.
                    </div>
                  </div>
                  <select
                    className="ow-select"
                    style={{ width: "225px" }}
                    value={settings.recordMode}
                    onChange={(e) =>
                      void onUpdateSettings({ recordMode: e.target.value as RecordingTriggerMode })
                    }
                  >
                    <option value="toggle">Press to start and stop</option>
                    <option value="hold">Hold while speaking</option>
                  </select>
                </div>

                {/* Speech engine summary */}
                <div
                  className="ow-row ow-row--between ow-row--wrap"
                  style={{ borderTop: "1px solid var(--ow-border-subtle)", paddingTop: "12px" }}
                >
                  <div>
                    <strong style={{ fontSize: "13.5px" }}>Speech engine</strong>
                    <div style={{ fontSize: "12px", color: "var(--ow-success-text)", marginTop: "2px" }}>
                      {settings.selectedBackend === "remote"
                        ? `Remote Host · ${settings.remotePairedHost || "Configure in Remote engine"}`
                        : `${activeModel?.name ?? settings.selectedModelId} · ${
                            speechReady ? "Ready" : "Setup needed"
                          }`}
                    </div>
                  </div>
                  <button
                    type="button"
                    className="ow-sd-link"
                    style={{ padding: 0, margin: 0 }}
                    onClick={() => openSettingsDest("voice_model")}
                  >
                    Change
                  </button>
                </div>
              </div>

              <button
                type="button"
                className="ow-sd-link"
                style={{ alignSelf: "flex-start" }}
                onClick={() => openSettingsDest("recording")}
              >
                More recording options
              </button>
            </>
          )}

          {/* ── Step 2: Clean up ── */}
          {step === "cleanup" && (
            <>
              <div>
                <h2 style={{ fontSize: "21px", fontWeight: 700, margin: 0, color: "var(--ow-text-heading)" }}>
                  Tidy up what you say?
                </h2>
                <p className="ow-muted" style={{ fontSize: "13px", marginTop: "4px" }}>
                  Optional. After each dictation, an AI model fixes punctuation and drops filler
                  words.
                </p>
              </div>

              <div className="ow-gs-card">
                <div className="ow-row ow-row--between">
                  <div>
                    <strong style={{ fontSize: "13.5px" }}>Use AI cleanup</strong>
                    <div className="ow-muted" style={{ fontSize: "12px" }}>
                      Fixes punctuation and formatting after transcription.
                    </div>
                  </div>
                  <Switch
                    checked={settings.cleanupEnabled}
                    onChange={(v) => void onUpdateSettings({ cleanupEnabled: v })}
                    label="Use AI cleanup"
                  />
                </div>

                {settings.cleanupEnabled && (
                  <>
                    <StatusBanner
                      tone={settings.cleanupProvider === "local-llm" ? "info" : "warning"}
                      message={
                        settings.cleanupProvider === "local-llm"
                          ? "Transcript text is cleaned locally on this computer. No audio is sent."
                          : `Transcript text is sent to ${settings.cleanupProvider} when cleanup is on. No audio is sent for cleanup.`
                      }
                    />

                    <div className="ow-row ow-row--between">
                      <div>
                        <strong style={{ fontSize: "13px" }}>Cleanup provider</strong>
                        <div className="ow-muted" style={{ fontSize: "12px" }}>
                          {settings.cleanupProvider} · {settings.cleanupModel}
                        </div>
                      </div>
                      <button
                        type="button"
                        className="ow-sd-link"
                        style={{ padding: 0, margin: 0 }}
                        onClick={() => openSettingsDest("cleanup")}
                      >
                        Change
                      </button>
                    </div>

                    <SegmentedControl<"light" | "medium" | "high">
                      fullWidth
                      value={activeCleanupLevel}
                      onChange={(level: CleanupLevel) => void onUpdateSettings({ cleanupLevel: level })}
                      options={[
                        { value: "light", label: "Light", detail: "Punctuation & fillers" },
                        { value: "medium", label: "Medium", detail: "+ corrections & lists" },
                        { value: "high", label: "High", detail: "+ tighter wording" },
                      ]}
                    />

                    <div className="ow-sd-subcard ow-sd-grid-2">
                      <div>
                        <div className="ow-muted" style={{ fontSize: "11.5px" }}>
                          What you say
                        </div>
                        <div style={{ fontSize: "14px", marginTop: "4px" }}>
                          {CLEANUP_EXAMPLES[activeCleanupLevel].said}
                        </div>
                      </div>
                      <div>
                        <div className="ow-muted" style={{ fontSize: "11.5px" }}>
                          What you get
                        </div>
                        <div style={{ fontSize: "14px", fontWeight: 600, marginTop: "4px" }}>
                          {CLEANUP_EXAMPLES[activeCleanupLevel].got}
                        </div>
                      </div>
                    </div>

                    <div className="ow-muted" style={{ fontSize: "11.5px" }}>
                      An illustration. Real results depend on your model and instructions.
                    </div>
                  </>
                )}
              </div>
            </>
          )}

          {/* ── Step 3: Output ── */}
          {step === "output" && (
            <>
              <div>
                <h2 style={{ fontSize: "21px", fontWeight: 700, margin: 0, color: "var(--ow-text-heading)" }}>
                  Where should your words go?
                </h2>
                <p className="ow-muted" style={{ fontSize: "13px", marginTop: "4px" }}>
                  Choose what happens when you finish speaking.
                </p>
              </div>

              <div className="ow-gs-card" style={{ gap: "16px" }}>
                <div className="ow-row ow-row--between">
                  <div>
                    <strong style={{ fontSize: "13.5px" }}>Paste automatically</strong>
                    <div className="ow-muted" style={{ fontSize: "12px" }}>
                      Insert the text into the app you&apos;re typing in.
                    </div>
                  </div>
                  <Switch
                    checked={settings.autoPaste}
                    onChange={(v) => void onUpdateSettings({ autoPaste: v })}
                    label="Paste automatically"
                  />
                </div>

                <div className="ow-row ow-row--between">
                  <div>
                    <strong style={{ fontSize: "13.5px" }}>Copy to clipboard</strong>
                    <div className="ow-muted" style={{ fontSize: "12px" }}>
                      Keep it ready to paste yourself when auto-paste is off or can&apos;t reach an
                      app.
                    </div>
                  </div>
                  <Switch
                    checked={settings.copyToClipboard}
                    onChange={(v) => void onUpdateSettings({ copyToClipboard: v })}
                    label="Copy to clipboard"
                  />
                </div>

                <div className="ow-row ow-row--between">
                  <div>
                    <strong style={{ fontSize: "13.5px" }}>Show live transcript</strong>
                    <div className="ow-muted" style={{ fontSize: "12px" }}>
                      Watch words appear while you speak. Not every speech engine supports it.
                    </div>
                  </div>
                  <Switch
                    checked={settings.streamingEnabled}
                    onChange={(v) => void onUpdateSettings({ streamingEnabled: v })}
                    label="Show live transcript"
                  />
                </div>
              </div>

              <button
                type="button"
                className="ow-sd-link"
                style={{ alignSelf: "flex-start" }}
                onClick={() => openSettingsDest("general")}
              >
                More output options
              </button>
            </>
          )}

          {/* ── Step 4: Ready ── */}
          {step === "ready" && (
            <>
              <div>
                <h2 style={{ fontSize: "21px", fontWeight: 700, margin: 0, color: "var(--ow-text-heading)" }}>
                  {speechReady ? "You’re ready" : "Set up your speech engine"}
                </h2>
                <p className="ow-muted" style={{ fontSize: "13px", marginTop: "4px" }}>
                  {speechReady ? "Give it a try before you go." : "Finish setup to start dictating."}
                </p>
              </div>

              {!speechReady ? local ? (
                <SpeechSetup settings={settings} onSettings={() => openSettingsDest("downloads")} />
              ) : (
                <button className="ow-btn ow-btn--primary" onClick={() => openSettingsDest(settings.selectedBackend === "remote" ? "remote" : "voice_model")}>Configure speech provider</button>
              ) : (
              <div className="ow-gs-card">
                <div className="ow-row" style={{ gap: "14px" }}>
                  {recordShortcut && <span className="ow-gs-keycap-lg">{recordShortcut}</span>}
                  <span style={{ fontSize: "13px", color: "var(--ow-text-body)" }}>
                    {!recordShortcut ? "Use Start Recording in Quick Record." : settings.recordMode === "hold"
                      ? "Hold it while speaking, then release to transcribe."
                      : "Press it to start dictating, and again to stop."}
                  </span>
                </div>

                {recordShortcut && <textarea
                  className="ow-gs-trybox"
                  placeholder={`Try it here: press ${recordShortcut} and say something.`}
                  value={tryText}
                  onChange={(e) => setTryText(e.target.value)}
                />}

                <div className="ow-muted" style={{ fontSize: "12px" }}>
                  {recordShortcut && settings.autoPaste ? "Click in the box before using your shortcut." : "Your transcript will appear in History."}
                </div>
              </div>
              )}

              <div className="ow-muted" style={{ fontSize: "12px" }}>
                Change any of this later in Settings, or run setup again from File &rarr; Guided
                setup.
              </div>
            </>
          )}
        </div>

        {/* Footer */}
        <footer className="ow-gs-footer">
          {step === "welcome" ? (
            <>
              <button
                type="button"
                className="ow-sd-link"
                style={{ padding: 0, margin: 0 }}
                onClick={() => {
                  setMicTesting(false);
                  onClose();
                }}
              >
                Not now
              </button>
              <button
                type="button"
                className="ow-btn ow-btn--primary"
                onClick={() => setStep("record")}
              >
                Get started
              </button>
            </>
          ) : step === "ready" ? (
            <>
              <span />
              <div className="ow-row" style={{ gap: "8px" }}>
                <button
                  type="button"
                  className="ow-btn ow-btn--neutral"
                  onClick={() => setStep("output")}
                >
                  Back
                </button>
                <button
                  type="button"
                  className="ow-btn ow-btn--primary"
                  onClick={handleFinish}
                >
                  {speechReady ? "Done" : "Finish later"}
                </button>
              </div>
            </>
          ) : (
            <>
              <button
                type="button"
                className="ow-sd-link"
                style={{ padding: 0, margin: 0 }}
                onClick={() => {
                  setMicTesting(false);
                  onClose();
                }}
              >
                Skip setup
              </button>
              <div className="ow-row" style={{ gap: "8px" }}>
                <button
                  type="button"
                  className="ow-btn ow-btn--neutral"
                  onClick={() => {
                    setMicTesting(false);
                    if (step === "record") setStep("welcome");
                    else if (step === "cleanup") setStep("record");
                    else if (step === "output") setStep("cleanup");
                  }}
                >
                  Back
                </button>
                <button
                  type="button"
                  className="ow-btn ow-btn--primary"
                  onClick={() => {
                    setMicTesting(false);
                    if (step === "record") setStep("cleanup");
                    else if (step === "cleanup") setStep("output");
                    else if (step === "output") setStep("ready");
                  }}
                >
                  {step === "output" ? "Finish" : "Continue"}
                </button>
              </div>
            </>
          )}
        </footer>
      </div>
    </div>
  );
}
