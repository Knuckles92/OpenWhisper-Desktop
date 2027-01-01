import { monitorMicrophone } from "../../lib/micMonitor";
import { microphoneName, MicrophoneOptions } from "../../components/RecordingInputs";
import { PairedEngineControls } from "../../components/PairedEngineControls";
import { CloudSpeechFields } from "../../components/CloudSpeechFields";
import { formatLanguageLabel } from "../../lib/dictationLanguages";
import { useEffect, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  Bell,
  Check,
  CheckCircle2,
  Clock,
  Cpu,
  Info,
  FileText,
  HardDrive,
  KeyRound,
  Mic,
  Plus,
  X,
  Network,
  RefreshCw,
  Shield,
  ShieldCheck,
  Sparkles,
  Terminal,
  Trash2,
  Wifi,
} from "lucide-react";
import {
  AudioLevelMeter,
  Badge,
  HotkeyCaptureInput,
  Modal,
  SegmentedControl,
  SettingTile,
  StatusBanner,
  useConfirm,
} from "../../components";
import {
  DEFAULT_SETTINGS,
  applyCleanupRunner,
  getRemoteStatus,
  getRemoteTailnetStatus,
  openTailscaleDownload,
  type RemoteTailnetStatus,
  grantRemoteSession,
  listAudioDevices,
  listInstalledAgents,
  listApiKeyStatus,
  listCleanupProviders,
  listCleanupModels,
  listPeerHistory,
  revokeRemoteSession,
  subscribeEvent,
  type AudioDevice,
  type CleanupLevel,
  type HistoryEntry,
  type InstalledAgentInfo,
  type RecordingRetentionMode,
  type SpeechBackendId,
  type SpeechComputeDevice,
  type WalkthroughCopyFormat,
} from "../../lib/ipc";
import { LOCAL_ENGINES, previewUnavailableReason, usesTranscribeCpp } from "../../lib/speechEngines";
import { useKept } from "../../lib/useKept";
import { CleanupThinkingSelect } from "./ThinkingSelect";
import { ModelSort, TextEndpoints } from "./TextEndpoints";
import type { SettingsSharedContext } from "./destinations";
import { UseInviteTile } from "./RemoteSharing";
import { RemoteHostPanel } from "./RemoteHostPanel";
import { ClientHostCard } from "./ClientHostCard";
import { RemoteRoutes } from "./RemoteRoutes";
import { PairingProgress, PairingRecovery, useRemotePairing } from "../../components/RemotePairing";
import { useNearbyHosts } from "../../components/useNearbyHosts";
import "./remoteEngine.css";

// ---------------------------------------------------------------------------
// 1. Recording Page (`recording`)
// ---------------------------------------------------------------------------

export function RecordingPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings, onNavigate, onNotify } = ctx;
  const previewReason = previewUnavailableReason(settings, ctx.models, ctx.runtime);
  const [micTesting, setMicTesting] = useState(false);
  const [micLevel, setMicLevel] = useState(0);
  const [addFallbackDevice, setAddFallbackDevice] = useState("");
  const [devices, setDevices] = useState<AudioDevice[] | null>(null);
  const [refreshInputs, setRefreshInputs] = useState(0);
  const [discovering, setDiscovering] = useState(false);

  useEffect(() => {
    let current = true;
    setDiscovering(true);
    void listAudioDevices().then(next => {
      if (!current) return;
      setDevices(next);
      if (refreshInputs) onNotify("info", "Audio devices refreshed");
    }).catch(err => {
      if (current) onNotify("error", "Could not list microphones. " + String(err));
    }).finally(() => {
      if (current) setDiscovering(false);
    });
    return () => { current = false; };
  }, [refreshInputs, onNotify]);

  useEffect(() => {
    if (!micTesting) {
      setMicLevel(0);
      return;
    }
    return monitorMicrophone({
      deviceId: settings.audioInputDeviceId,
      started: () => {},
      level: value => setMicLevel(Math.max(0, Math.min(1, value))),
      failed: err => {
        onNotify("error", `Could not start microphone test: ${String(err)}`);
        setMicTesting(false);
      },
    });
  }, [micTesting, settings.audioInputDeviceId, onNotify]);

  const movePriority = (idx: number, delta: -1 | 1) => {
    const next = [...settings.audioInputPriority];
    const target = idx + delta;
    if (target < 0 || target >= next.length) return;
    [next[idx], next[target]] = [next[target], next[idx]];
    void onUpdateSettings({ audioInputPriority: next });
  };

  const removePriority = (name: string) => {
    void onUpdateSettings({
      audioInputPriority: settings.audioInputPriority.filter((n) => n !== name),
    });
  };

  const addPriority = (name: string) => {
    if (!name || settings.audioInputDeviceId === name || settings.audioInputPriority.includes(name)) return;
    void onUpdateSettings({
      audioInputPriority: [...settings.audioInputPriority, name],
    });
    setAddFallbackDevice("");
  };

  return (
    <>
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Microphone</h3>
        <SettingTile
          icon={<Mic size={17} className="ow-ic-blue" />}
          title="Preferred microphone"
          description={settings.audioInputDeviceId ? "Used for dictation and meetings."
            : "Choose a microphone to set backups for dictation and meetings."}
          trailing={
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              disabled={discovering}
              onClick={() => setRefreshInputs(value => value + 1)}
            >
              <RefreshCw size={13} />
              Refresh
            </button>
          }
        >
          <select
            className="ow-select"
            aria-label="Preferred microphone"
            value={settings.audioInputDeviceId ?? ""}
            onChange={(e) =>
              void onUpdateSettings({ audioInputDeviceId: e.target.value || null })
            }
          >
            <MicrophoneOptions devices={devices} settings={settings} showHost />
          </select>
        </SettingTile>

        {settings.audioInputDeviceId && (
          <SettingTile
            icon={<Mic size={17} className="ow-ic-slate" />}
            title="If it's unplugged, use"
            description="When your preferred microphone isn't connected, RustyWhisper tries these in order."
          >
            <div className="ow-list">
              {settings.audioInputPriority.map((id, idx) => {
                const name = microphoneName(id, devices ?? []);
                const connected = devices?.some(device => device.id === id && device.isConnected);
                return <div
                  key={id}
                  className="ow-row ow-row--between ow-sd-subcard"
                  style={{ padding: "6px 10px" }}
                >
                  <span style={{ fontSize: "13px" }}>
                    <strong style={{ color: "var(--ow-text-secondary)", marginRight: "6px" }}>
                      #{idx + 1}
                    </strong>
                    {name}{connected === false ? " · Not connected" : ""}
                  </span>
                  <div className="ow-row" style={{ gap: "4px" }}>
                    <button
                      type="button"
                      className="ow-btn ow-btn--ghost ow-btn--icon"
                      disabled={idx === 0}
                      onClick={() => movePriority(idx, -1)}
                      aria-label={`Move ${name} up`}
                    >
                      <ArrowUp size={13} />
                    </button>
                    <button
                      type="button"
                      className="ow-btn ow-btn--ghost ow-btn--icon"
                      disabled={idx === settings.audioInputPriority.length - 1}
                      onClick={() => movePriority(idx, 1)}
                      aria-label={`Move ${name} down`}
                    >
                      <ArrowDown size={13} />
                    </button>
                    <button
                      type="button"
                      className="ow-btn ow-btn--ghost ow-btn--icon"
                      onClick={() => removePriority(id)}
                      aria-label={`Remove ${name}`}
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                </div>;
              })}
              <div
                className="ow-muted"
                style={{ fontSize: "12px", padding: "4px 6px" }}
              >
                System default · Always last
              </div>
              <div className="ow-row">
                <select
                  className="ow-select"
                  aria-label="Add a backup microphone"
                  value={addFallbackDevice}
                  onChange={(e) => addPriority(e.target.value)}
                >
                  <option value="">Add a microphone…</option>
                  {devices?.filter(d => d.isConnected && settings.audioInputDeviceId !== d.id
                      && !settings.audioInputPriority.includes(d.id))
                    .map((d) => (
                      <option key={d.id} value={d.id}>
                        {d.name}
                      </option>
                    ))}
                </select>
              </div>
            </div>
          </SettingTile>
        )}

        <SettingTile
          icon={<Mic size={17} className="ow-ic-green" />}
          title="Live input check"
          description="Speak a test sentence to verify microphone gain and input routing."
          trailing={
            <button
              type="button"
              className={`ow-btn ow-btn--sm ${micTesting ? "ow-btn--danger" : "ow-btn--neutral"}`}
              onClick={() => setMicTesting((v) => !v)}
            >
              {micTesting ? "Stop test" : "Test mic"}
            </button>
          }
        >
          <AudioLevelMeter level={micLevel} active={micTesting} label="Microphone signal" />
        </SettingTile>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">During recording</h3>
        <div className="ow-sd-grid-2">
          <SettingTile
            icon={<Sparkles size={17} className="ow-ic-blue" />}
            title="Real-time transcription preview"
            description={previewReason || "Show interim words while you speak."}
            disabled={!!previewReason}
            checked={!previewReason && settings.streamingEnabled}
            onCheckedChange={(v) => void onUpdateSettings({ streamingEnabled: v })}
          />
          <SettingTile
            icon={<Shield size={17} className="ow-ic-green" />}
            title="Voice Activity Detection (VAD)"
            description="Trim leading and trailing silence automatically for faster decoding."
            checked={settings.vadEnabled}
            onCheckedChange={(v) => void onUpdateSettings({ vadEnabled: v })}
          />
          <SettingTile
            icon={<Mic size={17} className="ow-ic-blue" />}
            title="Echo cancellation"
            description="Remove speaker bleed from the recording after you stop. This uses system audio in memory and pauses live preview."
            checked={settings.echoCancellation}
            onCheckedChange={(v) => void onUpdateSettings({ echoCancellation: v })}
          />
          <SettingTile
            icon={<Mic size={17} className="ow-ic-blue" />}
            title="Microphone DC filter"
            description="Remove a constant offset from the microphone signal before recognition."
            checked={settings.noiseSuppression}
            onCheckedChange={(v) => void onUpdateSettings({ noiseSuppression: v })}
          />
          <SettingTile
            icon={<Bell size={17} className="ow-ic-amber" />}
            title="Recording sounds"
            description="Hear when recording starts, stops, or is canceled. A separate sound confirms a paste or copy. Silent during meetings."
            checked={ctx.core.recording_sounds}
            onCheckedChange={(v) => void ctx.onPatchCore({ recording_sounds: v })}
          />
        </div>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Saved recordings</h3>
        <SettingTile title="Confirm History deletion"
          description="Ask before deleting a local entry. Without confirmation, saved recordings stay on disk."
          checked={ctx.core.confirm_history_entry_delete}
          onCheckedChange={v => void ctx.onPatchCore({confirm_history_entry_delete: v})} />
        <SettingTile
          icon={<HardDrive size={17} className="ow-ic-slate" />}
          title="Keep recordings"
          description="Control how many local dictation audio recordings are retained on disk."
        >
          <div className="ow-sd-grid-2">
            <label className="ow-field">
              <span className="ow-field__label">Retention policy</span>
              <select
                className="ow-select"
                value={settings.retentionMode}
                onChange={(e) =>
                  void onUpdateSettings({
                    retentionMode: e.target.value as RecordingRetentionMode,
                  })
                }
              >
                <option value="unlimited">Keep all</option>
                <option value="count">By count (latest N recordings)</option>
                <option value="size">By folder size (MB)</option>
              </select>
            </label>
            {settings.retentionMode === "count" && (
              <label className="ow-field">
                <span className="ow-field__label">Number to keep (1–1000)</span>
                <input
                  type="number"
                  min={1}
                  max={1000}
                  className="ow-input"
                  value={settings.retentionMaxCount}
                  onChange={(e) =>
                    void onUpdateSettings({
                      retentionMaxCount: Math.max(1, Math.min(1000, Number(e.target.value) || 1)),
                    })
                  }
                />
              </label>
            )}
            {settings.retentionMode === "size" && (
              <label className="ow-field">
                <span className="ow-field__label">Folder size limit (MB)</span>
                <input
                  type="number"
                  min={10}
                  max={1048576}
                  step={100}
                  className="ow-input"
                  value={settings.retentionMaxMb}
                  onChange={(e) =>
                    void onUpdateSettings({
                      retentionMaxMb: Math.max(10, Number(e.target.value) || 100),
                    })
                  }
                />
              </label>
            )}
          </div>
          <div className="ow-row ow-row--between ow-row--wrap" style={{ marginTop: "4px" }}>
            <span className="ow-mono ow-muted" style={{ fontSize: "12px" }}>
              {ctx.diagnostics?.dataRoot
                ? `${ctx.diagnostics.dataRoot}\\recordings`
                : "%LOCALAPPDATA%\\OpenWhisper\\recordings"}
            </span>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => onNavigate("storage")}
            >
              All save folders…
            </button>
          </div>
        </SettingTile>
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 2. Voice Model Page (`voice_model`)
// ---------------------------------------------------------------------------

function DictationLanguagesField({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings } = ctx;
  const { languageOptions: accepted, dictationLanguages: chosen, activeLanguage, language } = settings;
  const choices = chosen.filter((code) => accepted.includes(code));
  const remaining = accepted.filter((code) => !chosen.includes(code));
  const engine = LOCAL_ENGINES.find((e) => e.id === settings.selectedBackend)?.label ?? "This engine";
  const name = formatLanguageLabel(language);
  const uses = language === "auto" ? "detects the language" : `uses ${name}`;
  let caption = `Dictation ${uses}. Add languages to switch between them from the overlay, the tray or a shortcut.`;
  if (accepted.length < 2) {
    if (settings.selectedBackend === "remote") caption = "The other computer's engine uses one language.";
    else if (settings.selectedBackend === "local_whisper") caption = "This Whisper model understands English only. Choose a multilingual model to add languages.";
    else caption = `${engine} understands English only. Choose a multilingual model to add languages.`;
  } else if (chosen.length && !choices.length) {
    caption = `${engine} can't use these languages, so dictation ${uses}.`;
  } else if (choices.length === 1) {
    caption = `Dictation ${uses}. Add another to switch between them.`;
  } else if (choices.length > 1) {
    const current = language === "auto" ? "Dictation detects the language." : `Now dictating in ${name}.`;
    caption = `${current} Switch from the overlay, the tray or a shortcut.`;
  }
  return (
    <div className="ow-field ow-dictation-languages" role="group" aria-label="Languages I dictate in">
      <span className="ow-field__label">Languages I dictate in</span>
      {accepted.length > 1 && (
        <div className="ow-language-list">
          {chosen.map((code) => {
            const label = formatLanguageLabel(code);
            const available = accepted.includes(code);
            return (
              <span key={code} className="ow-language-chip" data-available={available}
                data-active={choices.length > 1 && code === activeLanguage}
                title={available ? undefined : `${engine} can't use this language.`}>
                <button type="button" disabled={!available} aria-pressed={code === activeLanguage}
                  aria-label={`Dictate in ${label}`} onClick={() => void onUpdateSettings({ activeLanguage: code })}>
                  {label}
                </button>
                <button type="button" aria-label={`Remove ${label}`} title={`Remove ${label}`}
                  onClick={() => void onUpdateSettings({ dictationLanguages: chosen.filter((value) => value !== code) })}>
                  <X size={13} />
                </button>
              </span>
            );
          })}
          <label className="ow-language-add ow-btn ow-btn--neutral ow-btn--sm">
            <Plus size={14} /> Add
            <select aria-label="Add a language" disabled={!remaining.length} value=""
              onChange={(e) => void onUpdateSettings({ addDictationLanguage: e.target.value })}>
              <option value="" disabled>Add a language</option>
              {remaining.map((code) => <option key={code} value={code}>{formatLanguageLabel(code)}</option>)}
            </select>
          </label>
        </div>
      )}
      <span role="status">{caption}</span>
    </div>
  );
}

export function VoiceModelPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings, onNavigate } = ctx;
  const host = ctx.remoteStatus ? ctx.remoteStatus.pairedHostName : settings.remotePairedHost;
  const backend = settings.selectedBackend;
  const engine = !ctx.clientOnly && LOCAL_ENGINES.find((e) => e.id === backend);
  const models = ctx.models.filter((m) => m.backend === backend);
  const installedCount = models.filter((m) => m.installed).length;
  const runtime = ctx.runtime?.backend === backend ? ctx.runtime : null;
  const showLanguage = engine && !settings.activeLanguage && settings.languageOptions.length > 1 &&
    backend !== "local_whisper";
  const unavailable = previewUnavailableReason(settings, ctx.models, runtime);

  return (
    <>
      {ctx.clientOnly && <ClientHostCard ctx={ctx} page="voice" />}
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Engine</h3>
        <div className="ow-voice-card">
          <label className="ow-field">
            <span className="ow-field__label">Recording engine</span>
            <select className="ow-select" value={backend}
              onChange={(e) => void onUpdateSettings({ selectedBackend: e.target.value as SpeechBackendId })}>
              {!ctx.clientOnly && LOCAL_ENGINES.map((e) => (
                <option key={e.id} value={e.id}>{e.label}</option>
              ))}
              <option value="remote">Remote computer</option>
              <option value="openai_api">Speech API</option>
            </select>
          </label>
          <span className="ow-voice-caption">
            {engine ? "Runs on this computer." : backend === "remote"
              ? "Sends recordings to the paired computer for transcription."
              : "Sends recordings to the configured speech service."}
            {runtime?.ready && engine && ` Using ${runtime.deviceActive}.`}
          </span>

          {backend === "openai_api" && (
            <CloudSpeechFields settings={settings} disabled={false} save={onUpdateSettings}
              openKeys={() => onNavigate("api_keys")} />
          )}

          {engine && (
            <div className="ow-voice-fields">
              <label className="ow-field">
                <span className="ow-field__label">Model</span>
                <select className="ow-select" value={settings.selectedModelId}
                  onChange={(e) => void onUpdateSettings({ selectedModelId: e.target.value })}>
                  {models.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.name}{m.installed ? "" : ` (${m.sizeMb} MB)`}
                    </option>
                  ))}
                </select>
              </label>
              {engine && (
                <label className="ow-field">
                  <span className="ow-field__label">Device</span>
                  <select className="ow-select" value={settings.computeDevice}
                    onChange={(e) => void onUpdateSettings({ computeDevice: e.target.value as SpeechComputeDevice })}>
                    <option value="auto">Auto</option>
                    {!usesTranscribeCpp(backend) && <option value="cuda">NVIDIA CUDA</option>}
                    <option value="vulkan">Vulkan GPU</option>
                    <option value="cpu">CPU</option>
                  </select>
                </label>
              )}
              {showLanguage && (
                <label className="ow-field">
                  <span className="ow-field__label">Language</span>
                  <select className="ow-select" value={settings.engineLanguage}
                    onChange={(e) => void onUpdateSettings({ language: e.target.value })}>
                    {settings.languageOptions.map((code) => (
                      <option key={code} value={code}>{formatLanguageLabel(code)}</option>
                    ))}
                    <option value="auto">Auto-detect</option>
                  </select>
                </label>
              )}
            </div>
          )}

          {backend === "remote" && host && (
            <PairedEngineControls key={ctx.remoteStatus?.pairedFingerprint ?? host}
              runtime={ctx.runtime} connected={ctx.remoteStatus?.connected}
              hideManageButton={ctx.clientOnly} onManage={() => onNavigate("downloads","Manage host models")}/>
          )}

          {!ctx.clientOnly && <DictationLanguagesField ctx={ctx} />}

          {settings.selectedBackend === "cohere_transcribe" && (
            <label className="ow-field" style={{ marginTop: "6px" }}>
              <span className="ow-field__label">Transcript</span>
              <select
                className="ow-select"
                value={ctx.core.transcript_style}
                onChange={(e) =>
                  void ctx.onPatchCore({
                    transcript_style: e.target.value as "clean" | "verbatim",
                  })
                }
              >
                <option value="clean">Clean: leaves out filler words</option>
                <option value="verbatim">Verbatim: every word as spoken</option>
              </select>
            </label>
          )}

          {settings.selectedBackend === "remote" && (
            <div className="ow-row ow-row--between ow-row--wrap ow-sd-subcard" style={{ marginTop: "6px" }}>
              <span style={{ fontSize: "12.5px" }}>
                Paired host:{" "}
                <strong>{host || "None paired yet"}</strong>
              </span>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => onNavigate("remote_engine")}
              >
                Configure remote engine
              </button>
            </div>
          )}

        </div>
      </div>

      {runtime && !runtime.ready && (
        <StatusBanner tone="warning" title={runtime.runtimeName} message={runtime.message} />
      )}
      {engine && (
        <div className="ow-sd-group">
          <h3 className="ow-sd-group__title">On this computer</h3>
          <div className="ow-voice-inventory">
            <span>{installedCount} of {models.length} {engine.label} models installed.</span>
            <button type="button" className="ow-btn ow-btn--neutral" onClick={() => onNavigate("downloads", `engine:${backend}`)}>
              Get models and engines
            </button>
          </div>
        </div>
      )}
      <div className="ow-voice-card ow-voice-caption ow-voice-preview">
        <Info size={15} className="ow-ic-blue" />
        {unavailable || (!settings.selectedModelId.startsWith("custom-") && (backend === "nemotron" || backend === "parakeet_unified")
          ? "Live preview streams words as you speak. The last few words may change as the model hears more."
          : "Live preview transcribes short sections while you speak. The final transcript uses the selected model.")}
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 3. AI Cleanup Page (`cleanup`) — Preserves a13-cleanup-agent-apply-and-consent
// ---------------------------------------------------------------------------

function parseSavedRunner(provider: string, agentId: string | null): {
  baseProvider: string;
  agentId: string | null;
} {
  if (provider.startsWith("installed-agent:")) {
    return {
      baseProvider: "installed-agent",
      agentId: provider.slice("installed-agent:".length) || null,
    };
  }
  if (provider === "installed-agent" || provider === "installed_agent") {
    return { baseProvider: "installed-agent", agentId };
  }
  return { baseProvider: provider, agentId: null };
}

const CLEANUP_LEVEL_NOTES: Record<CleanupLevel, string> = {
  light: "Fixes punctuation, capitalization, and hesitation fillers while preserving your exact phrasing.",
  medium: "Cleans up filler words, self-corrections, and numbered lists naturally.",
  high: "Tightens wording into concise, ready-to-send prose without adding facts you didn't say.",
  custom: "Your custom prompt below replaces the presets. Pick a level to go back to one.",
};

export function CleanupPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings, onNavigate, onNotify } = ctx;
  const [installedAgents, setInstalledAgents, agentsKnown] = useKept<InstalledAgentInfo[]>("installed_agents", []);
  const [providers, setProviders] = useState<Record<string, string>>({});
  const [models, setModels] = useState<string[]>([]);
  const [lookup, setLookup] = useState(false);
  const [fetchingModels, setFetchingModels] = useState(false);
  const [modelHint, setModelHint] = useState("");

  const savedRunner = parseSavedRunner(settings.cleanupProvider, settings.cleanupInstalledAgentId);
  const [stagedProvider, setStagedProvider] = useState<string>(savedRunner.baseProvider);
  const [stagedAgentId, setStagedAgentId] = useState<string | null>(savedRunner.agentId);
  const [stagedModel, setStagedModel] = useState<string>(settings.cleanupModel);
  const thinkingLevel = ctx.core.transcript_cleanup_reasoning;
  const [applyingRunner, setApplyingRunner] = useState(false);

  const [agentConsentPrompt, setAgentConsentPrompt] = useState<{
    destinationLabel: string;
    provider: string;
    model: string;
    agentId: string | null;
  } | null>(null);

  const [promptDraft, setPromptDraft] = useState(settings.cleanupCustomPrompt);
  const [promptModalOpen, setPromptModalOpen] = useState(false);
  const [removeFor, setRemoveFor] = useState<Exclude<CleanupLevel, "custom"> | null>(null);
  const chooseLevel = (level: CleanupLevel) => {
    if (level === "custom") setPromptModalOpen(true);
    else if (settings.cleanupCustomPrompt || promptDraft.trim()) setRemoveFor(level);
    else void onUpdateSettings({ cleanupLevel: level });
  };
  const savePrompt = () => {
    setPromptModalOpen(false);
    if (!promptDraft.trim() && settings.cleanupCustomPrompt) setRemoveFor(settings.cleanupPreset);
    else void onUpdateSettings({ cleanupCustomPrompt: promptDraft.trim() });
  };

  useEffect(() => {
    setPromptDraft(settings.cleanupCustomPrompt);
  }, [settings.cleanupCustomPrompt]);

  useEffect(() => {
    const parsed = parseSavedRunner(settings.cleanupProvider, settings.cleanupInstalledAgentId);
    setStagedProvider(parsed.baseProvider);
    setStagedAgentId(parsed.agentId);
    setStagedModel(settings.cleanupModel);
  }, [settings.cleanupProvider, settings.cleanupInstalledAgentId, settings.cleanupModel]);

  const [endpointRevision, setEndpointRevision] = useState(0);
  useEffect(() => {
    let active = true;
    void listCleanupProviders()
      .then(items => { if (active) setProviders(items); })
      .catch(error => { if (active) setModelHint(String(error)); });
    void listInstalledAgents()
      .then((agents) => {
        if (active) setInstalledAgents(agents);
      })
      .catch(() => { if (active) setInstalledAgents([]); });
    return () => {
      active = false;
    };
  }, [endpointRevision]);

  const selectedStagedAgent = installedAgents.find((a) => a.id === stagedAgentId) ?? null;
  const sort = stagedProvider === "openrouter" ? settings.cleanupModelSort : "alphabetical";
  useEffect(() => {
    let active = true;
    if (!lookup || stagedProvider === "installed-agent") {
      setFetchingModels(false);
      return;
    }
    setModels([]);
    setModelHint("");
    setFetchingModels(true);
    void listCleanupModels(stagedProvider, sort)
      .then(result => {
        if (!active) return;
        setModels(result);
        if (!result.length) setModelHint("No models returned. Enter a model ID manually.");
      })
      .catch(error => { if (active) setModelHint(String(error)); })
      .finally(() => { if (active) { setFetchingModels(false); setLookup(false); } });
    return () => { active = false; };
  }, [stagedProvider, sort, lookup]);
  function stageRunner(provider: string, agent?: InstalledAgentInfo) {
    setLookup(false);
    setModels([]);
    setModelHint("");
    const key = agent?.id ?? provider;
    const saved = (savedRunner.agentId ?? savedRunner.baseProvider) === key
      ? settings.cleanupModel
      : settings.cleanupModelMemory[key];
    setStagedProvider(provider);
    setStagedAgentId(agent?.id ?? null);
    setStagedModel(agent?.models.length && !agent.models.includes(saved) ? agent.models[0] : saved ?? "");
  }
  const runnerDirty =
    stagedProvider !== savedRunner.baseProvider ||
    stagedAgentId !== savedRunner.agentId ||
    stagedModel !== settings.cleanupModel;

  const keyForProvider = ctx.apiKeyStatuses.find(
    (k) => k.provider.toLowerCase() === stagedProvider.toLowerCase()
  );

  const handleApplyRunner = async (consentApproved: boolean) => {
    if (applyingRunner) return;
    const isAgent = stagedProvider === "installed-agent";
    const resolvedAgentId = isAgent
      ? stagedAgentId ?? installedAgents.find((a) => a.available)?.id ?? null
      : null;
    if (isAgent && !resolvedAgentId) {
      onNotify("warning", "Select an installed CLI agent before applying.");
      return;
    }
    setApplyingRunner(true);
    try {
      const res = await applyCleanupRunner(
        stagedProvider,
        stagedModel.trim(),
        resolvedAgentId,
        consentApproved
      );
      if (res.requiresConsent && !consentApproved) {
        setAgentConsentPrompt({
          destinationLabel: res.destinationLabel,
          provider: stagedProvider,
          model: stagedModel.trim(),
          agentId: resolvedAgentId,
        });
        return;
      }
      setAgentConsentPrompt(null);
      if (res.applied) {
        await onUpdateSettings({
          cleanupProvider: res.settings.cleanupProvider,
          cleanupModel: res.settings.cleanupModel,
        });
        onNotify("success", `Applied cleanup runner: ${res.destinationLabel}`);
      }
    } catch (err) {
      onNotify("error", `Failed to apply cleanup runner: ${String(err)}`);
    } finally {
      setApplyingRunner(false);
    }
  };

  return (
    <>
      <SettingTile
        icon={<Sparkles size={17} className="ow-ic-purple" />}
        title="Clean up transcripts with AI"
        description="Runs the selected language model on each dictated transcript after transcription, together with your learned rules. Provider keys live under API keys."
        checked={settings.cleanupEnabled}
        onCheckedChange={(v) => void onUpdateSettings({ cleanupEnabled: v })}
      />

      <SettingTile
        icon={<Sparkles size={17} className="ow-ic-purple" />}
        title="Cleanup level"
        description="How much the AI changes your words. Every level keeps the language you spoke and never adds anything you didn't say."
      >
        <SegmentedControl<CleanupLevel>
          fullWidth
          value={settings.cleanupLevel}
          onChange={chooseLevel}
          options={[
            { value: "light", label: "Light", detail: "Punctuation & fillers" },
            { value: "medium", label: "Medium", detail: "+ corrections & lists" },
            { value: "high", label: "High", detail: "+ tighter wording" },
            { value: "custom", label: "Custom", detail: "Your own prompt" },
          ]}
        />
        <div className="ow-muted" style={{ fontSize: "12px", marginTop: "4px" }}>
          {CLEANUP_LEVEL_NOTES[settings.cleanupLevel]}
        </div>
      </SettingTile>

      {settings.cleanupProvider === "remote_host" && (
        <div className="ow-sd-notice-tile">
          <span>
            {settings.remotePairedHost ?? "The paired computer"} does AI cleanup with its own model.
            Applying a runner below brings the job back here.
          </span>
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            onClick={() => onNavigate("remote_engine")}
          >
            Remote engine
          </button>
        </div>
      )}

      {/* Staged Installed-Agent Picker (a13-cleanup-agent-apply-and-consent) */}
      <SettingTile
        icon={<Terminal size={17} className="ow-ic-blue" />}
        title="Cleanup runner & installed agents"
        description="Clicking a tile stages your choice without saving. Click Apply runner below to commit (installed CLI agents require explicit named-destination consent)."
      >
        <div className="ow-sd-grid-2">
          <button
            type="button"
            className={`ow-cleanup-tile ${
              stagedProvider !== "installed-agent" ? "ow-cleanup-tile--active" : ""
            }`}
            onClick={() => {
              if (stagedProvider === "installed-agent") {
                stageRunner(settings.cleanupEndpointProvider || "local-llm");
              }
            }}
          >
            <div className="ow-row ow-row--between" style={{ width: "100%" }}>
              <strong style={{ fontSize: "13px", color: "var(--ow-text-heading)" }}>
                Built-in API / Local Model
              </strong>
              <div className="ow-row" style={{ gap: "4px" }}>
                {savedRunner.baseProvider !== "installed-agent" && (
                  <Badge size="sm" tone="success">
                    Active
                  </Badge>
                )}
                {stagedProvider !== "installed-agent" &&
                  savedRunner.baseProvider === "installed-agent" && (
                    <Badge size="sm" tone="accent">
                      Staged
                    </Badge>
                  )}
              </div>
            </div>
            <span className="ow-muted" style={{ fontSize: "11.5px" }}>
              Uses endpoint below. Applying clears installed-agent approval.
            </span>
          </button>

          {/* Same size as the real tiles, so the page doesn't shift when the check finishes. */}
          {!agentsKnown && ["Claude Code", "Codex", "OpenCode"].map((name) => (
            <button key={name} type="button" disabled className="ow-cleanup-tile">
              <span className="ow-row" style={{ gap: "6px" }}>
                <Terminal size={13} className="ow-ic-blue" />
                <strong style={{ fontSize: "13px", color: "var(--ow-text-heading)" }}>{name}</strong>
              </span>
              <span className="ow-muted" style={{ fontSize: "11.5px" }}>Checking…</span>
            </button>
          ))}
          {installedAgents.map((agent) => {
            const isStaged =
              stagedProvider === "installed-agent" && stagedAgentId === agent.id;
            const isSaved =
              savedRunner.baseProvider === "installed-agent" &&
              savedRunner.agentId === agent.id;
            return (
              <button
                key={agent.id}
                type="button"
                disabled={!agent.available}
                className={`ow-cleanup-tile ${isStaged ? "ow-cleanup-tile--active" : ""}`}
                onClick={() => stageRunner("installed-agent", agent)}
              >
                <div className="ow-row ow-row--between" style={{ width: "100%" }}>
                  <span className="ow-row" style={{ gap: "6px" }}>
                    <Terminal size={13} className="ow-ic-blue" />
                    <strong style={{ fontSize: "13px", color: "var(--ow-text-heading)" }}>
                      {agent.name}
                    </strong>
                  </span>
                  <div className="ow-row" style={{ gap: "4px" }}>
                    {isSaved && (
                      <Badge size="sm" tone="success">
                        Active
                      </Badge>
                    )}
                    {isStaged && !isSaved && (
                      <Badge size="sm" tone="accent">
                        Staged
                      </Badge>
                    )}
                    {!agent.available && (
                      <Badge size="sm" tone="neutral">
                        Not installed
                      </Badge>
                    )}
                  </div>
                </div>
                <span className="ow-muted" style={{ fontSize: "11.5px" }}>
                  {agent.available
                    ? `${agent.version ? `v${agent.version} · ` : ""}${agent.models.join(", ")}`
                    : "CLI not detected on PATH"}
                </span>
              </button>
            );
          })}
        </div>
      </SettingTile>

      {/* Cleanup model card */}
      <SettingTile
        icon={<Cpu size={17} className="ow-ic-blue" />}
        title="Cleanup model"
        description="The provider and model that rewrite each dictation. Cleanup profiles use it too."
      >
        <div className="ow-sd-grid-2">
          <label className="ow-field">
            <span className="ow-field__label">Endpoint / Provider</span>
            <select
              className="ow-select"
              value={stagedProvider}
              onChange={(e) => {
                const next = e.target.value;
                stageRunner(next, next === "installed-agent" ? installedAgents.find((a) => a.available) : undefined);
              }}
            >
              {stagedProvider !== "installed-agent" && !providers[stagedProvider] &&
                <option value={stagedProvider}>{stagedProvider}</option>}
              {Object.entries(providers).map(([id, name]) => <option value={id} key={id}>{name}</option>)}
              <option value="installed-agent">Installed CLI agent…</option>
            </select>
          </label>

          <label className="ow-field">
            <span className="ow-field__label">Model</span>
            {stagedProvider === "installed-agent" &&
            selectedStagedAgent &&
            selectedStagedAgent.models.length > 0 ? (
              <select
                className="ow-select"
                value={stagedModel}
                onChange={(e) => setStagedModel(e.target.value)}
              >
                {selectedStagedAgent.models.map((m) => (
                  <option key={m} value={m}>
                    {m}
                  </option>
                ))}
              </select>
            ) : (
              <input
                className="ow-input ow-mono"
                value={stagedModel}
                onChange={(e) => setStagedModel(e.target.value)}
                placeholder="e.g. qwen2.5-7b-instruct or gpt-4o-mini"
              />
            )}
          </label>
        </div>

        {stagedProvider !== "installed-agent" && stagedProvider !== "remote_host" && (
          <>
            <TextEndpoints provider={stagedProvider} onChange={change => {
              setEndpointRevision(value => value + 1);
              void listApiKeyStatus().then(ctx.setApiKeyStatuses).catch(error => ctx.onNotify("error", String(error)));
              if ("saved" in change) {
                if (change.added) stageRunner(change.saved.id);
                else if (change.saved.id === stagedProvider) {
                  setLookup(false);
                  setModels([]);
                  setModelHint("");
                }
                ctx.onNotify("success", "Saved " + change.saved.name);
              } else if (change.removed === stagedProvider) {
                stageRunner(savedRunner.baseProvider, installedAgents.find(agent => agent.id === savedRunner.agentId));
              }
            }} />
            <div className="ow-row ow-row--wrap">
              {stagedProvider === "openrouter" && (
                <ModelSort value={sort} onChange={async value => {
                  await onUpdateSettings({ cleanupModelSort: value });
                  setLookup(true);
                }} />
              )}
              <button type="button" className="ow-btn ow-btn--neutral" disabled={fetchingModels}
                onClick={() => setLookup(true)}>
                <RefreshCw size={13} />{fetchingModels ? "Looking up models…" : "List models"}
              </button>
            </div>
            {models.length > 0 && <select className="ow-select" aria-label="Available models"
              value={models.includes(stagedModel) ? stagedModel : ""}
              onChange={event => setStagedModel(event.target.value)}>
              <option value="" disabled>Choose a model</option>
              {models.map(model => <option key={model} value={model}>{model}</option>)}
            </select>}
            {modelHint && <small role="status" className="ow-muted">{modelHint}</small>}
          </>
        )}
        {keyForProvider && stagedProvider !== "installed-agent" && (
          <div className="ow-row ow-row--between ow-row--wrap" style={{ fontSize: "12px" }}>
            <span
              className="ow-row"
              style={{
                gap: "6px",
                color: keyForProvider?.configured
                  ? "var(--ow-success-text)"
                  : "var(--ow-warning-text)",
              }}
            >
              <KeyRound size={13} />
              {keyForProvider?.configured
                ? `${stagedProvider} API key found (${keyForProvider.source})`
                : `No ${stagedProvider} API key saved yet`}
            </span>
            <button
              type="button"
              className="ow-sd-link"
              style={{ padding: 0, margin: 0 }}
              onClick={() => onNavigate("api_keys")}
            >
              Open API keys
            </button>
          </div>
        )}

        <div className="ow-sd-grid-2" style={{ alignItems: "end" }}>
          <CleanupThinkingSelect provider={stagedProvider === "installed-agent" ? stagedAgentId || "" : stagedProvider}
            model={stagedModel} revision={endpointRevision} saved={thinkingLevel}
            onSave={value => void ctx.onPatchCore({transcript_cleanup_reasoning: value})} />
          <div className="ow-row" style={{ justifyContent: "flex-end", gap: "8px" }}>
            <span className="ow-muted" style={{ fontSize: "12px" }}>
              Active: <strong>{settings.cleanupProvider}</strong>
            </span>
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              disabled={applyingRunner || (!runnerDirty && stagedProvider !== "installed-agent")}
              onClick={() => void handleApplyRunner(false)}
            >
              <Check size={13} />
              {applyingRunner ? "Applying…" : "Apply runner"}
            </button>
          </div>
        </div>
      </SettingTile>

      {/* Custom prompt card */}
      <SettingTile
        icon={<FileText size={17} className="ow-ic-blue" />}
        title="Custom prompt (optional)"
        description="Replaces the level's instructions with your own. Learned rules still apply."
      >
        <textarea
          className="ow-textarea"
          style={{ minHeight: "96px" }}
          placeholder="Rewrite it as concise prose, keep Rust identifiers verbatim, and format enumerated steps as a bullet list."
          value={promptDraft}
          onChange={(e) => setPromptDraft(e.target.value)}
        />
        <div className="ow-row ow-row--between ow-row--wrap">
          <div className="ow-row" style={{ gap: "8px" }}>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => setPromptModalOpen(true)}
            >
              Open editor…
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              disabled={!promptDraft && !settings.cleanupCustomPrompt}
              onClick={() => setRemoveFor(settings.cleanupPreset)}
            >
              Remove custom prompt
            </button>
          </div>
          <button
            type="button"
            className="ow-btn ow-btn--primary ow-btn--sm"
            onClick={savePrompt}
          >
            Save prompt
          </button>
        </div>
      </SettingTile>

      {/* Named-Destination Consent Modal for Installed CLI Agents */}
      <Modal
        open={Boolean(agentConsentPrompt)}
        title={`Use ${agentConsentPrompt?.destinationLabel ?? "this agent"} for AI cleanup?`}
        onClose={() => setAgentConsentPrompt(null)}
        footer={
          <>
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              onClick={() => setAgentConsentPrompt(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary"
              disabled={applyingRunner}
              onClick={() => void handleApplyRunner(true)}
            >
              <ShieldCheck size={14} />
              Allow and use
            </button>
          </>
        }
      >
        {agentConsentPrompt && (
          <StatusBanner
            tone="warning"
            title={`Your dictation text goes to ${agentConsentPrompt.destinationLabel}`}
            message="This happens whenever AI cleanup is on. Your audio is never sent. To stop, switch back to a built-in service or local model."
          />
        )}
      </Modal>

      <Modal open={removeFor !== null} title="Remove your custom prompt?"
        onClose={() => setRemoveFor(null)}
        footer={<>
          <button type="button" className="ow-btn ow-btn--neutral" onClick={() => setRemoveFor(null)}>Cancel</button>
          <button type="button" className="ow-btn ow-btn--danger" onClick={() => {
            if (!removeFor) return;
            if (!settings.cleanupCustomPrompt) setPromptDraft("");
            void onUpdateSettings({ cleanupLevel: removeFor, cleanupCustomPrompt: "" });
            setRemoveFor(null);
          }}>Remove prompt</button>
        </>}>
        AI cleanup will use the {removeFor} preset. Your learned rules stay.
      </Modal>

      {/* Expanded Cleanup Prompt Editor Modal */}
      <Modal
        open={promptModalOpen}
        title="Custom cleanup prompt"
        subtitle="AI cleanup follows these instructions when its level is set to Custom."
        onClose={() => setPromptModalOpen(false)}
        wide
        footer={
          <>
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              onClick={() => setPromptModalOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary"
              onClick={savePrompt}
            >
              Save prompt
            </button>
          </>
        }
      >
        <textarea
          className="ow-textarea"
          style={{ minHeight: "240px", fontFamily: "var(--ow-font-mono)", fontSize: "13px" }}
          value={promptDraft}
          onChange={(e) => setPromptDraft(e.target.value)}
          placeholder="Write your custom cleanup instructions…"
        />
      </Modal>
    </>
  );
}

// ---------------------------------------------------------------------------
// 4. Remote Engine Page (`remote_engine`) — Preserves a18 invariants
// ---------------------------------------------------------------------------

function tailnetHint(net: RemoteTailnetStatus, getTailscale: () => void) {
  switch (net.state) {
    case "running": return net.owner ? `Signed in to Tailscale as ${net.owner}.` : "Tailscale is running.";
    case "needs_login": return "Sign in to Tailscale to find your computers on other networks.";
    case "stopped": return "Turn on Tailscale to find your computers on other networks.";
    case "starting": return "Tailscale is starting.";
    case "not_installed": return <>On a different network? <button className="ow-route-action" onClick={getTailscale}>Get Tailscale</button> on both computers and sign in with the same account.</>;
    case "unavailable": return "Tailscale didn’t answer. You can still pair on this network.";
  }
}

export function RemoteEnginePage({ ctx, target = "" }: { ctx: SettingsSharedContext; target?: string }) {
  const { settings, onUpdateSettings, onNotify, remoteStatus } = ctx;
  const { ask, confirmation } = useConfirm();
  const pairedHost = remoteStatus ? remoteStatus.pairedHostName : settings.remotePairedHost;
  const [roleChoice, setRoleChoice] = useState<"client" | "host" | null>(() => {
    if (/share this|paired computers|manage models|pairing code|add a computer|invite|port|connection|stored records|read-only mcp|tailscale/i.test(target)) return "host";
    if (/find a computer|another computer|job|paired host|send all|copy existing/i.test(target)) return "client";
    return null;
  });
  const role = ctx.clientOnly ? "client"
    : roleChoice ?? (remoteStatus?.hostModeEnabled && !pairedHost && !remoteStatus.pendingPairingSave ? "host" : "client");
  const { hosts, scanning, scan, message } = useNearbyHosts(role === "client" && !pairedHost);
  const [tailnet, setTailnet] = useState<RemoteTailnetStatus>();
  const showNetwork = role === "host" || (!pairedHost && !scanning);
  useEffect(() => {
    if (!showNetwork) return;
    let active = true;
    const update = () => void getRemoteTailnetStatus()
      .then(net => { if (active) setTailnet(net); })
      .catch(() => { if (active) setTailnet(undefined); });
    update();
    const timer = window.setInterval(update, 30000);
    return () => { active = false; window.clearInterval(timer); };
  }, [showNetwork]);
  const [manualAddr, setManualAddr] = useState(settings.remoteHostAddress || "");
  const [manualCode, setManualCode] = useState("");
  const pairing = useRemotePairing(role === "client", (status) => {
    setManualCode("");
    setManualAddr(status.pairedHostAddress || "");
    ctx.setRemoteStatus(status);
    onNotify("success", `Paired with ${status.pairedHostName}`);
  }, (error) => onNotify("error", error));
  const [peerHistory, setPeerHistory] = useState<HistoryEntry[]>([]);

  useEffect(() => {
    let active = true;
    void getRemoteStatus().then(async (st) => {
      if (!active) return;
      ctx.setRemoteStatus(st);
      const history = st.historyGrant.active ? await listPeerHistory(20) : [];
      if (active) setPeerHistory(history);
    }).catch((err) => { if (active) onNotify("error", `Could not load the paired computer. ${String(err)}`); });
    return () => { active = false; };
  }, []);

  useEffect(() => {
    let active = true;
    const stop = subscribeEvent("remote:status_changed", st => { if (active) ctx.setRemoteStatus(st); });
    return () => { active = false; void stop.then(unsubscribe => unsubscribe()); };
  }, [ctx.setRemoteStatus]);

  return (
    <div className="ow-remote-stack">
      {!ctx.clientOnly && <SegmentedControl
        fullWidth
        value={role}
        ariaLabel="Remote engine role"
        onChange={setRoleChoice}
        options={[
          {
            value: "client",
            label: "Use another computer",
            detail: pairedHost ? `Paired · ${pairedHost}` : "Not paired",
          },
          {
            value: "host",
            label: "Share this computer",
            detail: remoteStatus?.hostModeEnabled
              ? `Sharing · ${remoteStatus.connectedClients.length} paired`
              : "Off",
          },
        ]}
      />}

      {confirmation}
      {role === "client" && remoteStatus?.pendingPairingSave && <PairingRecovery
        key={remoteStatus.pendingPairingSave.id} pending={remoteStatus.pendingPairingSave}
        currentHost={pairedHost} disabled={pairing.busy} onResolved={(next, saved) => {
          setManualCode("");
          ctx.setRemoteStatus(next);
          if (saved) onNotify("success", `Paired with ${next.pairedHostName}`);
        }} />}
      {role === "client" && pairedHost && (
        <RemoteRoutes ctx={ctx} host={pairedHost} key={remoteStatus?.pairedFingerprint || pairedHost}/>
      )}
      {role === "client" && !pairedHost && (
        <>
          <UseInviteTile
            ctx={ctx}
            onPaired={(status) => {
              ctx.setRemoteStatus(status);
              void onUpdateSettings({
                remotePairedHost: status.pairedHostName,
                remoteHostAddress: status.pairedHostAddress ?? "",
                remoteConnected: status.connected,
              });
            }}
          />

          {/* Find & pair a computer */}
          <SettingTile
            icon={<Wifi size={17} className="ow-ic-blue" />}
            title="Find a computer"
            description="Look for RustyWhisper on this network and Tailscale, or enter a host address."
          >
            <div className="ow-row ow-row--wrap" style={{ gap: 6 }}>
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={scanning} onClick={() => void scan()}>
                <RefreshCw size={13} />{scanning ? "Searching…" : "Search again"}
              </button>
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={scanning} onClick={() => void scan(true)}
                title="Find RustyWhisper on private LANs that block broadcasts">
                Check every address
              </button>
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={pairing.busy} onClick={ctx.onOpenRemoteModal}>
                <Network size={13} />Full pairing dialog
              </button>
            </div>
            {message && <div role="status" className="ow-muted">{message}</div>}
            {!scanning && tailnet && <small className="ow-muted">{tailnetHint(tailnet, () => void openTailscaleDownload().catch(e => onNotify("error", String(e))))}</small>}
            {pairing.busy && <PairingProgress challenge={pairing.challenge} cancel={pairing.cancel} />}

            <div className="ow-list">
              {hosts.map((h) => (
                <div key={h.id} className="ow-row ow-row--between ow-row--wrap ow-sd-subcard">
                  <div style={{ minWidth: 0, flex: "1 1 230px", overflowWrap: "anywhere" }}>
                    <div className="ow-row ow-row--wrap" style={{ gap: "6px" }}>
                      <strong>{h.name}</strong>
                      {h.viaTailscale && <Badge size="sm" tone="accent">Tailscale</Badge>}
                      {h.canPairWithoutCode && <Badge size="sm" tone="accent">No code needed</Badge>}
                      {!h.compatible && <Badge size="sm" tone="warning">Incompatible</Badge>}
                    </div>
                    <div className="ow-muted" style={{ fontSize: "12px" }}>
                      <span className="ow-mono">{h.address}</span> · {h.engineLabel} · {h.latencyMs}ms
                    </div>
                  </div>
                  <button
                    type="button"
                    className="ow-btn ow-btn--primary ow-btn--sm"
                    disabled={!h.compatible || pairing.busy}
                    onClick={() => {
                      if (h.approval || h.canPairWithoutCode) void pairing.startPair(h.address, h.name, h.canPairWithoutCode);
                      else { setManualAddr(h.address); setManualCode(""); }
                    }}
                  >
                    {h.approval || h.canPairWithoutCode ? "Connect" : "Use a code"}
                  </button>
                </div>
              ))}
            </div>

            <div className="ow-row ow-row--wrap" style={{ marginTop: "6px", gap: "8px" }}>
              <input
                className="ow-input ow-mono"
                style={{ flex: "2 1 200px" }}
                placeholder="Host address (e.g. 192.168.1.42:47821)"
                value={manualAddr}
                onChange={(e) => setManualAddr(e.target.value)}
              />
              <input
                className="ow-input ow-mono"
                style={{ flex: "1 1 130px" }}
                placeholder="6-digit code (optional)"
                value={manualCode}
                onChange={(e) => setManualCode(e.target.value)}
              />
              <button
                type="button"
                className="ow-btn ow-btn--primary ow-btn--sm"
                disabled={!manualAddr.trim() || pairing.busy}
                onClick={() => void pairing.startPair(manualAddr, undefined, manualAddr.startsWith("100."), manualCode)}
              >
                Pair
              </button>
            </div>
          </SettingTile>

        </>
      )}

      {role === "client" && pairedHost && (
            <details className="ow-route-card ow-connection-fold">
              <summary>Read-only sessions</summary>
              <SettingTile
                icon={<Clock size={17} className="ow-ic-purple" />}
                title="15-minute read-only sessions"
                description="Look through the other computer’s history, or let assistants here read it, for 15 minutes at a time."
              >
                <div className="ow-list">
                  <div className="ow-row ow-row--between ow-row--wrap ow-sd-subcard">
                    <div>
                      <strong style={{ fontSize: "13px" }}>History session (15 min)</strong>
                      <div className="ow-muted" style={{ fontSize: "12px" }}>
                        {remoteStatus?.historyGrant.active
                          ? `Active · ${peerHistory.length} items readable`
                          : "Off by default"}
                      </div>
                    </div>
                    <div className="ow-row" style={{ gap: "6px" }}>
                      {remoteStatus?.historyGrant.active ? (
                        <button
                          type="button"
                          className="ow-btn ow-btn--neutral ow-btn--sm"
                          onClick={async () => {
                            const next = await revokeRemoteSession("history");
                            ctx.setRemoteStatus(next);
                            setPeerHistory([]);
                            onNotify("info", "History session ended");
                          }}
                        >
                          Revoke
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="ow-btn ow-btn--primary ow-btn--sm"
                          onClick={async () => {
                            const next = await grantRemoteSession("history", 15, pairedHost);
                            ctx.setRemoteStatus(next);
                            setPeerHistory(await listPeerHistory(20));
                            onNotify("success", "History is open to read for 15 minutes");
                          }}
                        >
                          Allow for 15 min
                        </button>
                      )}
                    </div>
                  </div>

                  <div className="ow-row ow-row--between ow-row--wrap ow-sd-subcard">
                    <div>
                      <strong style={{ fontSize: "13px" }}>MCP session (15 min)</strong>
                      <div className="ow-muted" style={{ fontSize: "12px" }}>
                        {remoteStatus?.mcpGrant.active
                          ? `Active on port :${remoteStatus.mcpGrant.port}`
                          : "Off by default — read-only saved content"}
                      </div>
                    </div>
                    <div className="ow-row" style={{ gap: "6px" }}>
                      {remoteStatus?.mcpGrant.active ? (
                        <button
                          type="button"
                          className="ow-btn ow-btn--neutral ow-btn--sm"
                          onClick={async () => {
                            const next = await revokeRemoteSession("mcp");
                            ctx.setRemoteStatus(next);
                            onNotify("info", "MCP session ended");
                          }}
                        >
                          Revoke
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="ow-btn ow-btn--primary ow-btn--sm"
                          onClick={async () => {
                            if (!await ask({ title: `Allow a read-only session on ${pairedHost}?`, action: "Allow for 15 minutes",
                              message: "Assistants on this computer can read what is saved there for 15 minutes. The access token stays here." })) return;
                            const next = await grantRemoteSession("mcp", 15, pairedHost);
                            ctx.setRemoteStatus(next);
                            onNotify("success", "Read-only MCP session started for 15 minutes");
                          }}
                        >
                          Allow for 15 min
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              </SettingTile>

            </details>
      )}
      {role === "host" && <RemoteHostPanel ctx={ctx} target={target} tailnet={tailnet}/>}
    </div>
  );
}

// ---------------------------------------------------------------------------
// 5. Walkthroughs Page (`walkthroughs`)
// ---------------------------------------------------------------------------

export function WalkthroughsSettingsPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings, core, onPatchCore, onNotify } = ctx;
  // Text saves when the field loses focus, not on every key.
  const [title, setTitle] = useState(core.walkthrough_title);
  const [instructions, setInstructions] = useState(core.walkthrough_write_up_instructions);
  useEffect(() => setTitle(core.walkthrough_title), [core.walkthrough_title]);
  useEffect(
    () => setInstructions(core.walkthrough_write_up_instructions),
    [core.walkthrough_write_up_instructions]
  );

  return (
    <>
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Shortcuts</h3>
        <div className="ow-sd-hotkey-card">
          <HotkeyCaptureInput
            bindingId="pasteWalkthroughHotkey"
            clearable
            label="Paste latest walkthrough"
            value={settings.pasteWalkthroughHotkey}
            defaultValue={DEFAULT_SETTINGS.pasteWalkthroughHotkey}
            otherHotkeys={[
              { label: "Start / finish walkthrough", value: settings.walkthroughHotkey },
              { label: "Screenshot", value: settings.screenshotHotkey },
              { label: "Record hotkey", value: settings.recordToggleHotkey },
            ]}
            onChange={(next) => void onUpdateSettings({ pasteWalkthroughHotkey: next })}
          />
          <p className="ow-muted" style={{ fontSize: "0.86rem" }}>Click your chat’s message box first. The shortcut pastes the newest completed PDF and its instructions. You decide when to send.</p>
          <HotkeyCaptureInput
            bindingId="walkthroughHotkey"
            clearable
            label="Start / finish walkthrough"
            value={settings.walkthroughHotkey}
            defaultValue={DEFAULT_SETTINGS.walkthroughHotkey}
            otherHotkeys={[
              { label: "Paste latest walkthrough", value: settings.pasteWalkthroughHotkey },
              { label: "Screenshot", value: settings.screenshotHotkey },
              { label: "Record hotkey", value: settings.recordToggleHotkey },
              { label: "Command Mode", value: settings.commandModeHotkey },
              { label: "Meeting Mode", value: settings.meetingToggleHotkey },
            ]}
            onChange={(next) => {
              void onUpdateSettings({ walkthroughHotkey: next });
              onNotify("success", `Walkthrough shortcut set to ${next}`);
            }}
          />
          <HotkeyCaptureInput
            bindingId="screenshotHotkey"
            clearable
            label="Screenshot"
            value={settings.screenshotHotkey}
            defaultValue={DEFAULT_SETTINGS.screenshotHotkey}
            otherHotkeys={[
              { label: "Paste latest walkthrough", value: settings.pasteWalkthroughHotkey },
              { label: "Start / finish walkthrough", value: settings.walkthroughHotkey },
              { label: "Record hotkey", value: settings.recordToggleHotkey },
              { label: "Command Mode", value: settings.commandModeHotkey },
              { label: "Meeting Mode", value: settings.meetingToggleHotkey },
            ]}
            onChange={(next) => {
              void onUpdateSettings({ screenshotHotkey: next });
              onNotify("success", `Screenshot shortcut set to ${next}`);
            }}
          />
        </div>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Copy</h3>
        <SettingTile
          icon={<FileText size={17} className="ow-ic-blue" />}
          title="Default copy"
          description={settings.walkthroughDefaultExport === "agent_task"
            ? settings.autoPaste
              ? "Auto-paste is on. Finish with your chat focused to paste the PDF and instructions without sending."
              : "Auto-paste is off. Attach the PDF separately or use Paste latest walkthrough to paste both."
            : "What goes on the clipboard when you finish a walkthrough."}
        >
          <select
            className="ow-select"
            value={settings.walkthroughDefaultExport}
            onChange={(e) =>
              void onUpdateSettings({
                walkthroughDefaultExport: e.target.value as WalkthroughCopyFormat,
              })
            }
          >
            <option value="pdf">PDF copy (.pdf)</option>
            <option value="agent_task">Instructions for an agent</option>
            <option value="both">PDF + Markdown</option>
            <option value="markdown">Markdown text</option>
            <option value="docx">Word document copy (.docx)</option>
          </select>
        </SettingTile>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Document</h3>
        <div className="ow-sd-grid-2">
          <SettingTile
            icon={<FileText size={17} className="ow-ic-slate" />}
            title="Default title"
            description="Starting title prefix for new walkthrough documents."
          >
            <input
              className="ow-input"
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              onBlur={() => void onPatchCore({ walkthrough_title: title })}
            />
          </SettingTile>
          <SettingTile
            icon={<FileText size={17} className="ow-ic-slate" />}
            title="Paper size"
            description="Page size used when generating PDF or Word exports."
          >
            <select
              className="ow-select"
              value={core.walkthrough_page_size}
              onChange={(e) =>
                void onPatchCore({
                  walkthrough_page_size: e.target.value as "auto" | "letter" | "a4",
                })
              }
            >
              <option value="auto">Automatic</option>
              <option value="letter">US Letter</option>
              <option value="a4">A4</option>
            </select>
          </SettingTile>
          <SettingTile
            icon={<CheckCircle2 size={17} className="ow-ic-green" />}
            title="Date, length and screenshot count"
            description="Include capture metadata in the document header."
            checked={core.walkthrough_show_details}
            onCheckedChange={(v) => void onPatchCore({ walkthrough_show_details: v })}
          />
          <SettingTile
            icon={<FileText size={17} className="ow-ic-blue" />}
            title="How to read it"
            description="Add a short guide explaining step numbers and callout arrows."
            checked={core.walkthrough_show_about}
            onCheckedChange={(v) => void onPatchCore({ walkthrough_show_about: v })}
          />
          <SettingTile
            icon={<FileText size={17} className="ow-ic-purple" />}
            title="Screenshot captions"
            description="Show the active window title and timestamp under each screenshot."
            checked={core.walkthrough_show_captions}
            onCheckedChange={(v) => void onPatchCore({ walkthrough_show_captions: v })}
          />
        </div>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">AI write-up</h3>
        <SettingTile
          icon={<Sparkles size={17} className="ow-ic-purple" />}
          title="Write it up with an AI agent"
          description="Automatically turn spoken walkthrough narration and captured steps into a clean guide."
          checked={settings.walkthroughAiWriteup}
          onCheckedChange={(v) => void onUpdateSettings({ walkthroughAiWriteup: v })}
        >
          <div className="ow-muted" style={{ fontSize: "12.5px" }}>
            Choose the writer on the Walkthrough tab. It receives your narration and included screenshots.
          </div>
          <label className="ow-field" style={{ marginTop: "6px" }}>
            <span className="ow-field__label">Instructions</span>
            <textarea
              className="ow-textarea"
              style={{ minHeight: "88px" }}
              disabled={!settings.walkthroughAiWriteup}
              value={instructions}
              onChange={(e) => setInstructions(e.target.value)}
              onBlur={() => void onPatchCore({ walkthrough_write_up_instructions: instructions })}
              placeholder="Optional tone or structure guidance for generated walkthrough guides…"
            />
          </label>
        </SettingTile>
      </div>
    </>
  );
}
