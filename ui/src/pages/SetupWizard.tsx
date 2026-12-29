import { checkMicrophone, type MicVerdict } from "../lib/micMonitor";
import { shortcutLabel } from "../lib/format";
import { MicrophoneOptions } from "../components/RecordingInputs";
import { IS_MAC } from "../lib/platform";
import { SpeechSetup } from "../components/SpeechSetup";
import { lazy, Suspense, useEffect, useRef, useState } from "react";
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
  macAccess,
  listAudioDevices,
  listSpeechModels,
  subscribeEvent,
  type AppSettings,
  type AudioDevice,
  type CleanupLevel,
  type RecordingTriggerMode,
  type SpeechModelInfo,
} from "../lib/ipc";
import { isLocalBackend } from "../lib/speechEngines";
import { ProfileImport } from "../components/ProfileImport";
import "./settings/settingsDialog.css";

const GuidedRemoteStep = lazy(() => import("./GuidedRemoteStep"));

export type SetupWizardNotify =
  | ((message: string) => void)
  | ((kind: "info" | "success" | "warning" | "error", message: string) => void);

export interface SetupWizardProps {
  open: boolean;
  clientOnly?: boolean;
  wayland?: boolean;
  speechReady: boolean;
  settings: AppSettings;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onClose: () => void;
  onProgress: (state: "started" | "completed" | "skipped") => Promise<boolean>;
  onComplete?: () => void;
  onOpenAllSettings?: (destination?: string) => void;
  onNotify?: SetupWizardNotify;
}

type SetupRole = "local" | "client" | "host";
const steps = {
  connect: {label: "Connect", icon: Laptop, detail: "Pair with a host over your network or Tailscale."},
  hostAI: {label: "Host AI", icon: Server, detail: "Choose which jobs to send to the paired computer."},
  share: {label: "Host setup", icon: Server, detail: "Turn on sharing, choose services and invite a computer."},
  record: {label: "Record", icon: Mic, detail: "Your microphone and the shortcut that starts dictation."},
  cleanup: {label: "Clean up", icon: Sparkles, detail: "Optional AI tidying for punctuation and filler words."},
  output: {label: "Output", icon: Zap, detail: "Paste into the app you’re using, copy it, or both."},
};
type SetupPage = keyof typeof steps;
type GuidedStep = "welcome" | SetupPage | "ready";
const paths: Record<SetupRole, SetupPage[]> = {
  local: ["record", "cleanup", "output"],
  host: ["share", "record", "cleanup", "output"],
  client: ["connect", "hostAI", "record", "output"],
};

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

function TryDictation({shortcut, autoPaste}: {shortcut: string; autoPaste: boolean}) {
  const [text, setText] = useState("");
  const [status, setStatus] = useState("");
  useEffect(() => {
    let active = true;
    let timer: number | undefined;
    const stops = [
      subscribeEvent("openwhisper://history-added", entry => {
        if (!active || entry.source !== "dictation" || entry.originDeviceId || !entry.text?.trim()) return;
        setStatus("That worked. Your speech was transcribed.");
        window.clearTimeout(timer);
        // Give the operating system time to deliver its paste first. Never
        // duplicate the transcript or replace something the user typed.
        timer = window.setTimeout(() => {
          if (active) setText(current => current.trim() ? current : entry.text);
        }, autoPaste ? 1500 : 300);
      }),
      subscribeEvent("overlay:state", event => {
        if (!active || event.state !== "Error") return;
        window.clearTimeout(timer);
        setStatus(event.errorMessage || "That recording didn't come through. Try again.");
      }),
    ];
    return () => {
      active = false;
      window.clearTimeout(timer);
      stops.forEach(stop => void stop.then(unsubscribe => unsubscribe()));
    };
  }, [autoPaste]);
  return <>
    <textarea autoFocus className="ow-gs-trybox" aria-label="Try dictation"
      placeholder={shortcut ? `Press ${shortcut} and say something.` : "Try dictation here."}
      value={text} onChange={event => setText(event.target.value)} />
    <div role="status" className="ow-muted" style={{fontSize: "12px"}}>
      {status || (autoPaste && shortcut ? "Keep the box focused while using your shortcut." : "Your transcript will appear here and in History.")}
    </div>
  </>;
}

export function SetupWizard({
  open,
  clientOnly = false,
  wayland = false,
  speechReady,
  settings,
  onUpdateSettings,
  onClose: close,
  onProgress,
  onComplete,
  onOpenAllSettings,
  onNotify,
}: SetupWizardProps) {
  const [step, setStep] = useState<GuidedStep>(clientOnly ? "connect" : "welcome");
  const [role, setRole] = useState<SetupRole>(clientOnly ? "client" : "local");
  const [devices, setDevices] = useState<AudioDevice[]>([]);
  const [models, setModels] = useState<SpeechModelInfo[]>([]);
  const [micTesting, setMicTesting] = useState(false);
  const [micLevel, setMicLevel] = useState(0);
  const [verdict, setVerdict] = useState<MicVerdict | "failed">();
  const [micError, setMicError] = useState("");
  const releaseCheck = useRef<() => Promise<void>>(undefined);
  const panel = useRef<HTMLDivElement>(null);
  const onClose = async () => {
    if (await onProgress("skipped")) close();
  };

  // Optional import disclosure on Welcome
  const [showImport, setShowImport] = useState(false);

  useEffect(() => {
    if (!open) return;
    setStep(clientOnly ? "connect" : "welcome");
    setMicTesting(false);
    setRole(clientOnly || settings.selectedBackend === "remote" ? "client" : "local");
    void Promise.all([listAudioDevices(), listSpeechModels()])
      .then(([d, m]) => {
        setDevices(d);
        setModels(m);
      })
      .catch((err) => emitNotify(onNotify, "error", `Could not load setup options: ${String(err)}`));
  }, [open, onNotify, clientOnly]);

  useEffect(() => {
    setVerdict(undefined);
    setMicError("");
  }, [open, step, settings.audioInputDeviceId]);

  useEffect(() => {
    if (!open || !micTesting) return;
    setMicLevel(0);
    setMicError("");
    const release = checkMicrophone(settings.audioInputDeviceId, setMicLevel, setVerdict,
      () => setMicTesting(false), error => {
        setMicError(String(error));
        setVerdict("failed");
        setMicTesting(false);
      });
    releaseCheck.current = release;
    return () => { void release(); };
  }, [open, micTesting, settings.audioInputDeviceId]);

  function stopCheck() {
    setMicTesting(false);
    if (verdict !== "heard") setVerdict("silent");
  }

  async function openMicrophoneSettings() {
    if (micTesting) stopCheck();
    await releaseCheck.current?.();
    try { await macAccess("open_microphone"); }
    catch (err) { emitNotify(onNotify, "error", String(err)); }
  }

  // Escape closes wizard cleanly
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented && !panel.current?.querySelector('[role="dialog"]')
          && !document.querySelector(".ow-modal-backdrop")) {
        e.preventDefault();
        setMicTesting(false);
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  useEffect(() => {
    if (panel.current) panel.current.scrollTop = 0;
  }, [step]);

  if (!open) return null;

  const recordShortcut = settings.globalHotkeysEnabled ? shortcutLabel(settings.recordToggleHotkey) : "";
  const pasteBlocked = IS_MAC && settings.autoPaste && settings.macosAccessibilityGranted === false;
  const access = pasteBlocked && (
    <div className="ow-row ow-row--wrap">
      <span>Auto-paste needs Accessibility access. For now, paste with ⌘V.</span>
      <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
        onClick={() => window.dispatchEvent(new Event("openwhisper:mac-access"))}>
        Set up auto-paste
      </button>
    </div>
  );
  const activeModel = models.find((m) => m.id === settings.selectedModelId);
  const local = role !== "client" && isLocalBackend(settings.selectedBackend);
  const multilingual = local && activeModel?.englishOnly
    ? ["parakeet", "local_whisper", "qwen_asr", "cohere_transcribe"].flatMap(backend => {
        const model = models.find(m => m.backend === backend && !m.englishOnly);
        return model ? [model] : [];
      })
    : [];
  const activeCleanupLevel: "light" | "medium" | "high" =
    settings.cleanupLevel === "light" || settings.cleanupLevel === "high"
      ? settings.cleanupLevel
      : "medium";

  const path = paths[role];
  const stepIndex = step === "ready" ? path.length : step === "welcome" ? -1 : path.indexOf(step);
  const begin = async () => {
    if (!await onProgress("started")) return;
    if (role !== "client" && settings.selectedBackend === "remote") {
      await onUpdateSettings({selectedBackend: DEFAULT_SETTINGS.selectedBackend});
    }
    setStep(path[0]);
  };

  const handleFinish = () => {
    setMicTesting(false);
    if (speechReady && onComplete) {
      onComplete();
    } else {
      close();
    }
  };

  const openSettingsDest = async (dest?: string) => {
    setMicTesting(false);
    if (!await onProgress("skipped")) return;
    if (onOpenAllSettings) {
      onOpenAllSettings(dest);
    } else {
      close();
    }
  };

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

        {step !== "welcome" && (
          <div className="ow-gs-steps" role="group" aria-label="Guided setup steps"
            style={{gridTemplateColumns: "repeat(" + path.length + ", minmax(0, 1fr))"}}>
            {path.map((id, index) => {
              const done = stepIndex > index;
              const active = stepIndex === index;
              return (
                <button
                  key={id}
                  aria-current={active ? "step" : undefined}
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
                    setStep(id);
                  }}
                >
                  {done ? <Check size={13} /> : <span>{index + 1}</span>}
                  <span>{steps[id].label}</span>
                </button>
              );
            })}
          </div>
        )}

        {/* Step Body */}
        <div className="ow-gs-body" ref={panel}>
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
                    Choose how you want to use OpenWhisper on this computer.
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
                    aria-pressed={role === r.id}
                    onClick={() => setRole(r.id)}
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

              <div className="ow-gs-card" style={{ gap: "12px" }}>
                {path.map(id => {
                  const {label, icon: Icon, detail} = steps[id];
                  return <div key={id} className="ow-row" style={{ gap: "12px", alignItems: "flex-start" }}>
                    <Icon size={17} className={id === "output" ? "ow-ic-green" : id === "cleanup" || id === "hostAI" ? "ow-ic-purple" : "ow-ic-blue"} />
                    <div>
                      <strong style={{fontSize: "13.5px"}}>{label}</strong>
                      <div className="ow-muted" style={{fontSize: "12.5px"}}>{detail}</div>
                    </div>
                  </div>;
                })}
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
                    <ProfileImport notify={(kind, text) => emitNotify(onNotify, kind, text)} />
                  </div>
                )}
              </div>

              <div className="ow-muted" style={{ fontSize: "12px" }}>
                Takes about a minute. Every choice saves as you go, and you can come back any time
                from File &rarr; Guided setup.
              </div>
            </>
          )}

          {(step === "connect" || step === "hostAI" || step === "share") && (
            <Suspense fallback={<div role="status">Loading connection settings…</div>}>
              <GuidedRemoteStep step={step} settings={settings} models={models} clientOnly={clientOnly}
                onNotify={(kind, text) => emitNotify(onNotify, kind, text)}
                onNavigate={dest => void openSettingsDest(dest)} />
            </Suspense>
          )}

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
                      <MicrophoneOptions devices={devices} settings={settings} />
                    </select>
                    <button
                      type="button"
                      className={`ow-btn ow-btn--sm ${micTesting ? "ow-btn--danger" : "ow-btn--neutral"}`}
                      onClick={() => micTesting ? stopCheck() : setMicTesting(true)}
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

                {verdict && <div role="status" className="ow-muted" style={{ fontSize: 13 }}>
                  {verdict === "listening" ? "Listening for 15 seconds. Speak to test the meter. No audio is saved."
                    : verdict === "heard" ? "Hearing you. This microphone works."
                    : verdict === "failed" ? "Could not open this microphone. " + micError
                    : (verdict === "quiet" ? "No sound yet." : "No sound detected.") + " Check the mute switch or pick another microphone."}
                  {IS_MAC && verdict !== "listening" && verdict !== "heard" && <>
                    <p>Check System Settings → Privacy &amp; Security → Microphone, then test again.</p>
                    <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                      onClick={() => void openMicrophoneSettings()}>Open Microphone Settings</button>
                  </>}
                </div>}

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
                      {role === "client" || settings.selectedBackend === "remote"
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
                {multilingual.length > 0 && (
                  <label className="ow-field">
                    <span className="ow-field__label">This model only understands English.</span>
                    <select aria-label="Other languages" className="ow-select" value="" onChange={e => {
                      if (e.target.value === "more") void openSettingsDest("voice_model");
                      const model = multilingual.find(m => m.id === e.target.value);
                      if (model) void onUpdateSettings({selectedBackend:model.backend, selectedModelId:model.id});
                    }}>
                      <option value="" disabled>Other languages</option>
                      {multilingual.map(m => <option key={m.id} value={m.id}>{m.name} · {m.languages}</option>)}
                      <option value="more">More speech engines…</option>
                    </select>
                  </label>
                )}
                {local && !speechReady && <SpeechSetup key={settings.selectedModelId} settings={settings} onUpdateSettings={onUpdateSettings}
                  onSettings={() => void openSettingsDest("downloads")} />}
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
                      {wayland ? "Hyprland uses the desktop paste shortcut. On other Wayland desktops, paste manually."
                        : "Insert the text into the app you’re typing in."}
                    </div>
                  </div>
                  <Switch
                    checked={settings.autoPaste}
                    onChange={(v) => void onUpdateSettings({ autoPaste: v })}
                    label="Paste automatically"
                  />
                </div>
                {access}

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

              {access}
              {!speechReady ? local ? (
                <SpeechSetup settings={settings} onUpdateSettings={onUpdateSettings} onSettings={() => openSettingsDest("downloads")} />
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

                <TryDictation shortcut={recordShortcut} autoPaste={settings.autoPaste && !pasteBlocked} />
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
                onClick={() => void begin()}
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
                    setStep(path[stepIndex - 1] ?? (clientOnly ? "connect" : "welcome"));
                  }}
                  disabled={clientOnly && stepIndex === 0}
                >
                  Back
                </button>
                <button
                  type="button"
                  className="ow-btn ow-btn--primary"
                  onClick={() => {
                    setMicTesting(false);
                    if (step !== "output") setStep(path[stepIndex + 1]);
                    else void onProgress("completed").then(saved => {
                      if (saved) setStep("ready");
                    });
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
