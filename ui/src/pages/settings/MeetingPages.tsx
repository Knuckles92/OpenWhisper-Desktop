import { useEffect, useRef, useState } from "react";
import {
  CheckCircle2,
  ExternalLink,
  FolderSearch,
  KeyRound,
  Mic,
  PhoneCall,
  Server,
  Shield,
  Sparkles,
  Users,
  Zap,
} from "lucide-react";
import {
  Badge,
  SegmentedControl,
  SettingTile,
  StatusBanner,
} from "../../components";
import {
  getServerStatuses,
  getSpeakerSetup,
  installSpeakerModel,
  subscribeEvent,
  type SpeakerSetup,
  listInstalledAgents,
  meetingAgentLevels,
  type CleanupThinking,
  pickFolder,
  listCallApps,
  openMeetingDashboard,
  setCallAppRule,
  setServerEnabled,
  verifyApiKey,
  type CallAppRule,
  type CoreSettings,
  type InstalledAgentInfo,
  type MeetingServerBind,
} from "../../lib/ipc";
import { isLocalBackend } from "../../lib/speechEngines";
import { useKept } from "../../lib/useKept";
import type { SettingsSharedContext } from "./destinations";

// ---------------------------------------------------------------------------
// 16. Meeting Voice & Speakers (`meeting_voice`)
// ---------------------------------------------------------------------------

function LocalSpeakers({ ctx }: {ctx: SettingsSharedContext}) {
  const [setup, setSetup] = useKept<SpeakerSetup | undefined>("speaker_setup", undefined);
  const [error, setError] = useState("");
  const [percent, setPercent] = useState<number | null>(null);
  const [confirm, setConfirm] = useState(false);
  const prompt = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (confirm) prompt.current?.scrollIntoView({ block: "nearest" });
  }, [confirm]);
  useEffect(() => {
    let active = true;
    setConfirm(false);
    void getSpeakerSetup().then(s => {
      if (active) setSetup(s);
    }).catch(async e => {
      if (active) setError(String(e));
      const latest = await getSpeakerSetup().catch(() => undefined);
      if (active) setSetup(latest);
    }).finally(() => { if (active) setPercent(null); });
    const stop = subscribeEvent("speaker:progress", progress => {
      if (active) setPercent(progress.installing ? 100 : Math.min(100, Math.floor(100 * progress.bytesDownloaded / Math.max(1, progress.totalBytes))));
    });
    return () => { active = false; void stop.then(unlisten => unlisten()); };
  }, [ctx.settings.hfAccessPolicy]);

  async function install() {
    if (!setup || setup.blocked || percent !== null) return;
    if (setup.requiresConsent && !confirm) {
      setConfirm(true);
      return;
    }
    setPercent(0);
    setConfirm(false);
    setError("");
    try {
      setSetup(await installSpeakerModel(confirm));
      ctx.onNotify("success", "Local speaker identification is ready.");
    } catch (err) {
      setError(String(err));
      setSetup(await getSpeakerSetup().catch(() => setup));
    } finally {
      setPercent(null);
    }
  }

  const ready = setup?.modelReady && setup.runtimeReady && !setup.blocked;
  const label = !setup ? "Checking local files…" : ready ? "Ready on this computer" :
    setup.modelReady ? "Speaker model found" : "Local model needed";
  return <SettingTile fullWidthBody
    icon={<Users size={17} className="ow-ic-blue" />}
    title="Local speaker model"
    description={ready ? "WeSpeaker and ONNX Runtime are installed. Saved audio is processed on this computer."
      : "Without the model, new voices appear as Others. You can still name them yourself."}
    badge={ready ? <Badge size="sm" tone="success">{label}</Badge> : undefined}>
    <div aria-live="polite" ref={prompt}>
      {error && <div role="alert">{error}</div>}
      {setup?.blocked && <div>{setup.blocked}</div>}
      {!ready && !setup?.blocked && (percent !== null
        ? <div className="ow-row ow-row--wrap">
            <progress aria-label="Installing speaker identification" max={100} value={percent} />
            {percent === 100 ? "Verifying installation…" : `Installing… ${percent}%`}
          </div>
        : setup ? <>
            <div className="ow-muted">
              {confirm
                ? "Allow one WeSpeaker download from Hugging Face? No meeting audio is sent."
                : [!setup.modelReady && "WeSpeaker from Hugging Face", !setup.runtimeReady && "ONNX Runtime from Microsoft"].filter(Boolean).join(" and ")}
            </div>
            <div className="ow-row ow-row--wrap" style={{ marginTop: 8, gap: 8 }}>
              <button type="button" className="ow-btn ow-btn--primary ow-btn--sm" onClick={() => void install()}>
                {confirm ? "Allow once and install" : `Install locally · ${Math.ceil(setup.downloadBytes / 1e6)} MB`}
              </button>
              {confirm && <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => setConfirm(false)}>Cancel</button>}
            </div>
          </> : !error && label)}
    </div>
  </SettingTile>;
}

export function MeetingVoicePage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, core, onPatchCore, onNavigate } = ctx;
  const meetingModels = ctx.models.filter((m) => isLocalBackend(m.backend) && m.installed);

  return (
    <>
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Speech</h3>
        <SettingTile
          icon={<Mic size={17} className="ow-ic-blue" />}
          title="Use a separate speech engine for meetings"
          description="Off, meetings use the model on this computer that dictation uses."
          checked={core.meeting_speech_separate}
          onCheckedChange={(v) => void onPatchCore({ meeting_speech_separate: v })}
        >
          {core.meeting_speech_separate && (
            <div className="ow-sd-grid-2">
              <label className="ow-field">
                <span className="ow-field__label">Runs on</span>
                <select
                  className="ow-select"
                  value={core.meeting_asr_source}
                  onChange={(e) =>
                    void onPatchCore({ meeting_asr_source: e.target.value as "local" | "remote" })
                  }
                >
                  <option value="local">This computer</option>
                  <option value="remote" disabled={!settings.remotePairedHost}>
                    {settings.remotePairedHost || "Remote computer (not paired)"}
                  </option>
                </select>
              </label>

              {core.meeting_asr_source === "local" && (
                <label className="ow-field">
                  <span className="ow-field__label">Meeting speech model</span>
                  <select
                    className="ow-select"
                    value={core.meeting_asr_model}
                    onChange={(e) => void onPatchCore({ meeting_asr_model: e.target.value })}
                  >
                    <option value="">Same as dictation</option>
                    {meetingModels.map((m) => (
                      <option key={m.id} value={m.id}>
                        {m.name}
                      </option>
                    ))}
                  </select>
                </label>
              )}
            </div>
          )}
          {core.meeting_speech_separate && core.meeting_asr_source === "remote" && (
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => onNavigate("remote_engine")}
            >
              Configure remote engine
            </button>
          )}
        </SettingTile>
        <SettingTile
          icon={<Shield size={17} className="ow-ic-green" />}
          title="Dictating during a meeting"
          description="Mute yourself in the call separately; OpenWhisper only controls its own recording."
        >
          <SegmentedControl
            compact
            value={core.meeting_quick_record}
            onChange={(meeting_quick_record) => void onPatchCore({ meeting_quick_record })}
            options={[
              { value: "private", label: "Leave out of the meeting" },
              { value: "shared", label: "Keep in the meeting" },
            ]}
          />
        </SettingTile>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Speakers</h3>
        <SettingTile
          icon={<Users size={17} className="ow-ic-amber" />}
          title="Speaker identification"
          description="Your microphone is always “Me”. This tells the other people apart."
          trailing={
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => onNavigate("downloads")}
            >
              Manage models
            </button>
          }
        >
          <select
            className="ow-select"
            aria-label="Speaker identification"
            value={core.meeting_speaker_id_backend === "openai" ? "local" : core.meeting_speaker_id_backend}
            onChange={(e) =>
              void onPatchCore({
                meeting_speaker_id_backend: e.target
                  .value as CoreSettings["meeting_speaker_id_backend"],
              })
            }
          >
            <option value="off">Off (Me and Others)</option>
            <option value="local">On this computer</option>
            {core.meeting_speaker_id_backend === "remote_host" && (
              <option value="remote_host">On the paired computer</option>
            )}
          </select>
        </SettingTile>
        {core.meeting_speaker_id_backend !== "off" && <LocalSpeakers ctx={ctx} />}
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 17. Call Detection (`meeting_calls`)
// ---------------------------------------------------------------------------

const CALL_POLICIES = [
  { value: "ask", label: "Ask each time" },
  { value: "always_record", label: "Record automatically" },
  { value: "dont_offer", label: "Don't offer" },
] as const;

const CHECK_IN_MINUTES = [0, 30, 60, 90, 120, 180, 240, 360, 480, 720];

function checkInLabel(minutes: number): string {
  if (minutes === 0) return "Off";
  if (minutes < 60) return `Every ${minutes} minutes`;
  return minutes === 60 ? "Every hour" : `Every ${minutes / 60} hours`;
}

export function MeetingCallsPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { core, onPatchCore, onNotify } = ctx;
  const [apps, setApps] = useKept<CallAppRule[]>("call_apps", []);

  // A call seen while this page is open adds its app to the list.
  useEffect(() => {
    listCallApps()
      .then(setApps)
      .catch((err) => onNotify("error", `Could not load call apps: ${String(err)}`));
  }, [ctx.settings, onNotify]);

  const setRule = async (key: string, policy: string) => {
    try {
      setApps(await setCallAppRule(key, policy));
    } catch (err) {
      onNotify("error", String(err));
    }
  };

  return (
    <>
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Automatic call detection</h3>
        <SettingTile
          icon={<PhoneCall size={17} className="ow-ic-blue" />}
          title="When a call is detected"
          description="Checks which app is using the microphone. No audio is read until you record."
        >
          <select
            className="ow-select"
            value={core.meeting_call_detection_policy}
            onChange={(e) =>
              void onPatchCore({
                meeting_call_detection_policy: e.target
                  .value as (typeof CALL_POLICIES)[number]["value"],
              })
            }
          >
            {CALL_POLICIES.map((p) => (
              <option key={p.value} value={p.value}>
                {p.label}
              </option>
            ))}
          </select>
        </SettingTile>
        <SettingTile
          icon={<PhoneCall size={17} className="ow-ic-green" />}
          title="Stop recording automatically after calls"
          description="Shows a 30-second countdown when the call ends, so you can keep recording."
          checked={core.meeting_call_auto_stop}
          onCheckedChange={(v) => void onPatchCore({ meeting_call_auto_stop: v })}
        />
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">All meetings</h3>
        <SettingTile
          icon={<Users size={17} className="ow-ic-amber" />}
          title="Meeting check-in"
          description="Remind you that a long meeting is still recording."
        >
          <select
            className="ow-select"
            style={{ maxWidth: "240px" }}
            value={core.meeting_check_in_minutes}
            onChange={(e) =>
              void onPatchCore({ meeting_check_in_minutes: Number(e.target.value) })
            }
          >
            {CHECK_IN_MINUTES.map((m) => (
              <option key={m} value={m}>
                {checkInLabel(m)}
              </option>
            ))}
          </select>
        </SettingTile>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Apps &amp; call sites</h3>
        <div className="ow-list">
          {apps.map((app) => (
            <div key={app.key} className="ow-row ow-row--between ow-sd-subcard">
              <strong style={{ fontSize: "13px" }}>{app.label}</strong>
              <select
                className="ow-select"
                aria-label={`Rule for ${app.label}`}
                style={{ width: "185px", minHeight: "34px", fontSize: "12.5px" }}
                value={app.policy}
                onChange={(e) => void setRule(app.key, e.target.value)}
              >
                <option value="default">Use default</option>
                {CALL_POLICIES.map((p) => (
                  <option key={p.value} value={p.value}>
                    {p.label}
                  </option>
                ))}
              </select>
            </div>
          ))}
        </div>
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 18. Meeting Intelligence (`meeting_intelligence`)
// ---------------------------------------------------------------------------

const NOTE_AGENTS = ["claude_code", "codex", "opencode_cli"];

export function MeetingIntelligencePage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, core, onPatchCore, onUpdateSettings, onNavigate } = ctx;
  const taker = core.meeting_agent_core;
  const notesMode =
    taker === "none" || taker === "external_mcp"
      ? "off"
      : taker === "remote_host"
        ? "host"
        : NOTE_AGENTS.includes(taker)
          ? "cli"
          : "api";
  const [agents, setAgents] = useKept<InstalledAgentInfo[]>("note_agents", []);
  useEffect(() => {
    listInstalledAgents().then((all) => setAgents(all.filter((a) => NOTE_AGENTS.includes(a.id)))).catch(() => {});
  }, []);
  const agent = agents.find((a) => a.id === taker);
  const backup = core.meeting_backup_agent === taker ? "" : core.meeting_backup_agent;
  const chooseTaker = (id: string) => void onPatchCore({
    meeting_agent_core: id,
    ...(id === backup ? { meeting_backup_agent: "" } : {}),
  });
  const thinkingAgent = notesMode === "cli" ? taker : backup;
  const thinkingModel = core.meeting_agent_models[thinkingAgent] ?? "";
  const [levels, setLevels] = useKept<CleanupThinking[]>("agent_levels", []);
  useEffect(() => {
    let active = true;
    if (!thinkingAgent) setLevels([]);
    else {
      void meetingAgentLevels(thinkingAgent, thinkingModel)
        .then((values) => { if (active) setLevels(values); })
        .catch(() => { if (active) setLevels([]); });
    }
    return () => { active = false; };
  }, [thinkingAgent, thinkingModel]);
  const chooseFolder = async () => {
    const path = await pickFolder().catch(() => null);
    if (path) {
      void onPatchCore({
        meeting_context_folder_enabled: true,
        meeting_context_folder_path: path,
      });
    }
  };

  return (
    <>
      <SettingTile
        icon={<Sparkles size={17} className="ow-ic-purple" />}
        title="Who takes the notes"
        description="You approve AI insights for each meeting before anything is sent."
      >
        <SegmentedControl
          fullWidth
          value={notesMode}
          onChange={(next) => {
            if (next === "host") return;
            const first = agents.find((a) => a.available)?.id ?? "claude_code";
            chooseTaker(next === "off" ? "none" : next === "cli" ? first : "pi");
          }}
          options={[
            { value: "api", label: "OpenWhisper", detail: settings.meetingLlmProvider },
            { value: "cli", label: "A coding agent", detail: "Claude Code, Codex or OpenCode" },
            { value: "off", label: "My own assistant", detail: "Connects over MCP" },
            ...(notesMode === "host"
              ? [{ value: "host" as const, label: "Paired computer", detail: "Set in Remote engine" }]
              : []),
          ]}
        />
      </SettingTile>

      {notesMode === "cli" && (
        <SettingTile
          icon={<Sparkles size={17} className="ow-ic-blue" />}
          title="Coding agent"
          description="Uses the agent's own sign-in on this computer."
        >
          <div className="ow-sd-grid-2">
            <label className="ow-field">
              <span className="ow-field__label">Agent</span>
              <select
                className="ow-select"
                value={taker}
                onChange={(e) => chooseTaker(e.target.value)}
              >
                {agents.map((a) => (
                  <option key={a.id} value={a.id} disabled={!a.available}>
                    {a.name}
                    {a.available ? "" : " (not installed)"}
                  </option>
                ))}
              </select>
            </label>
            <label className="ow-field">
              <span className="ow-field__label">Model</span>
              <input
                className="ow-input ow-mono"
                list="meeting-agent-models"
                placeholder="The agent's default"
                value={core.meeting_agent_models[taker] ?? ""}
                onChange={(e) =>
                  void onPatchCore({
                    meeting_agent_models: { ...core.meeting_agent_models, [taker]: e.target.value },
                  })
                }
              />
              <datalist id="meeting-agent-models">
                {agent?.models.map((m) => (
                  <option key={m} value={m} />
                ))}
              </datalist>
            </label>
          </div>
        </SettingTile>
      )}

      {notesMode === "api" && (
        <SettingTile
          icon={<Sparkles size={17} className="ow-ic-blue" />}
          title="Insights model"
          description="Provider and model used for meeting notes, live Q&A, and custom reports."
          trailing={
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => onNavigate("api_keys")}
            >
              <KeyRound size={13} />
              API keys
            </button>
          }
        >
          <div className="ow-sd-grid-2">
            <label className="ow-field">
              <span className="ow-field__label">Provider</span>
              <select
                className="ow-select"
                value={({ "local-llm": "ollama", local: "ollama", lmstudio: "lm_studio" } as Record<string, string>)[settings.meetingLlmProvider] ?? settings.meetingLlmProvider}
                onChange={(e) => void onUpdateSettings({ meetingLlmProvider: e.target.value })}
              >
                <option value="ollama">Ollama</option>
                <option value="lm_studio">LM Studio</option>
                <option value="vllm">vLLM</option>
                <option value="llama_cpp">llama.cpp</option>
                <option value="localai">LocalAI</option>
                <option value="openai">OpenAI</option>
                <option value="openrouter">OpenRouter</option>
                <option value="anthropic">Anthropic</option>
                <option value="google">Google Gemini</option>
                <option value="groq">Groq</option>
              </select>
            </label>
            <label className="ow-field">
              <span className="ow-field__label">Model ID</span>
              <input
                className="ow-input ow-mono"
                value={settings.meetingLlmModel}
                placeholder="e.g. qwen2.5-7b-instruct or gpt-4o-mini"
                onChange={(e) => void onUpdateSettings({ meetingLlmModel: e.target.value })}
              />
            </label>
          </div>
        </SettingTile>
      )}

      {notesMode !== "off" && (
        <SettingTile
          icon={<Shield size={17} className="ow-ic-green" />}
          title="If notes stop"
          description="If the note taker cannot start or fails repeatedly, OpenWhisper asks before switching. Recording continues either way."
        >
          <div className="ow-sd-grid-2">
            <label className="ow-field">
              <span className="ow-field__label">Backup agent</span>
              <select
                className="ow-select"
                value={backup}
                onChange={(e) => void onPatchCore({ meeting_backup_agent: e.target.value })}
              >
                <option value="">No backup</option>
                {agents.filter((a) => a.id !== taker).map((a) => (
                  <option key={a.id} value={a.id} disabled={!a.available}>
                    {a.name}{a.available ? "" : " (not installed)"}
                  </option>
                ))}
              </select>
            </label>
            {backup && (
              <label className="ow-field">
                <span className="ow-field__label">Backup model</span>
                <input
                  className="ow-input ow-mono"
                  list="meeting-backup-models"
                  placeholder="The agent's default"
                  value={core.meeting_agent_models[backup] ?? ""}
                  onChange={(e) => void onPatchCore({
                    meeting_agent_models: { ...core.meeting_agent_models, [backup]: e.target.value },
                  })}
                />
                <datalist id="meeting-backup-models">
                  {agents.find((a) => a.id === backup)?.models.map((m) => (
                    <option key={m} value={m} />
                  ))}
                </datalist>
              </label>
            )}
          </div>
        </SettingTile>
      )}

      {notesMode !== "off" && levels.length > 0 && (
        <SettingTile
          icon={<Sparkles size={17} className="ow-ic-purple" />}
          title="Coding agent reasoning"
          description="Higher effort can take longer. Each agent uses the closest level its model supports."
        >
          <div className="ow-sd-grid-2">
            {(["meeting_live_thinking", "meeting_final_thinking"] as const).map((key) => (
              <label key={key} className="ow-field">
                <span className="ow-field__label">
                  {key === "meeting_live_thinking" ? "During the meeting" : "Final report"}
                </span>
                <select
                  className="ow-select"
                  value={core[key]}
                  onChange={(e) => void onPatchCore({ [key]: e.target.value })}
                >
                  {!levels.includes(core[key]) && <option disabled value={core[key]}>{core[key]} (saved)</option>}
                  {levels.map((level) => (
                    <option key={level} value={level}>
                      {level === "xhigh" ? "Extra high" : level[0].toUpperCase() + level.slice(1)}
                    </option>
                  ))}
                </select>
              </label>
            ))}
          </div>
        </SettingTile>
      )}

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">What the agent may search</h3>
        <SettingTile
          icon={<Shield size={17} className="ow-ic-green" />}
          title="Search past transcripts"
          description="Permit Meeting Intelligence to search your local past transcripts when explicitly enabled."
          checked={settings.meetingPastRecallEnabled}
          onCheckedChange={(v) => void onUpdateSettings({ meetingPastRecallEnabled: v })}
        />
        <SettingTile
          icon={<FolderSearch size={17} className="ow-ic-blue" />}
          title="Search a knowledge folder"
          description="Allow local Markdown notes or project docs in one folder to ground meeting answers."
          checked={core.meeting_context_folder_enabled}
          onCheckedChange={(on) => {
            if (on && !core.meeting_context_folder_path) void chooseFolder();
            else void onPatchCore({ meeting_context_folder_enabled: on });
          }}
        >
          {core.meeting_context_folder_enabled && (
            <div className="ow-row" style={{ gap: "8px" }}>
              <span className="ow-mono" style={{ fontSize: "12px" }}>
                {core.meeting_context_folder_path}
              </span>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => void chooseFolder()}
              >
                Change
              </button>
            </div>
          )}
        </SettingTile>
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 19. Fast Judgments (`meeting_fast`)
// ---------------------------------------------------------------------------

type JudgeRoute = CoreSettings["typesafe_provider"];

export function MeetingFastPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { core, onPatchCore, onNavigate, onNotify } = ctx;
  const route: JudgeRoute = core.typesafe_provider;
  const setRoute = (next: JudgeRoute) => void onPatchCore({ typesafe_provider: next });
  const liveChecks = core.typesafe_enabled;
  const [testing, setTesting] = useState(false);
  const routeKeyStatus =
    route === "text_model" || route === "remote_host"
      ? { configured: true }
      : ctx.apiKeyStatuses.find((k) => k.provider.toLowerCase() === route);

  return (
    <>
      {route !== "text_model" && !routeKeyStatus?.configured && (
        <div className="ow-sd-notice-tile">
          <div style={{ display: "flex", flexDirection: "column", gap: "2px" }}>
            <strong style={{ fontSize: "13px" }}>
              No {route.toUpperCase()} API key configured
            </strong>
            <span className="ow-muted" style={{ fontSize: "12px" }}>
              Add a key in API keys or switch to Your text model to run Fast Judgments.
            </span>
          </div>
          <div className="ow-row" style={{ gap: "6px" }}>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => setRoute("text_model")}
            >
              Use your text model
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              onClick={() => onNavigate("api_keys")}
            >
              Add a key
            </button>
          </div>
        </div>
      )}

      <SettingTile
        icon={<Zap size={17} className="ow-ic-green" />}
        title="Judge"
        description="Lightweight classifier used for low-latency topic shifts, spoken instructions, and open-question detection."
        trailing={
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            disabled={testing || route === "text_model" || route === "remote_host"}
            onClick={async () => {
              setTesting(true);
              try {
                const res = await verifyApiKey(route);
                onNotify(res.valid ? "success" : "warning", res.message);
              } finally {
                setTesting(false);
              }
            }}
          >
            {testing ? "Testing…" : "Test"}
          </button>
        }
      >
        <SegmentedControl<JudgeRoute>
          fullWidth
          value={route}
          onChange={setRoute}
          options={[
            { value: "typesafe", label: "TypeSafe" },
            { value: "openrouter", label: "OpenRouter" },
            { value: "openai", label: "OpenAI" },
            { value: "text_model", label: "Your text model" },
            ...(route === "remote_host"
              ? [{ value: "remote_host" as const, label: "Paired computer" }]
              : []),
          ]}
        />
      </SettingTile>

      {liveChecks && route !== "text_model" && (
        <div className="ow-muted" style={{ fontSize: "12px" }}>
          Meeting checks run only on a model on this computer. Choose Your text model with a local
          provider to use them. Route by voice can use any judge.
        </div>
      )}

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Features</h3>
        <div className="ow-sd-grid-3">
          <SettingTile
            icon={<Zap size={15} className="ow-ic-green" />}
            title="Live checks"
            badge={<Badge size="sm" tone="warning">Experimental</Badge>}
            description="Master switch for Fast Judgments, including Route by voice."
            checked={liveChecks}
            onCheckedChange={(v) => void onPatchCore({ typesafe_enabled: v })}
          />
          <SettingTile
            title="Semantic topic changes"
            badge={<Badge size="sm" tone="warning">Experimental</Badge>}
            description="Mark chapter shifts automatically as conversation moves."
            checked={core.typesafe_topic_shift_enabled}
            disabled={!liveChecks}
            onCheckedChange={(v) => void onPatchCore({ typesafe_topic_shift_enabled: v })}
          />
          <SettingTile
            title="Spoken instructions"
            badge={<Badge size="sm" tone="warning">Experimental</Badge>}
            description="Detect explicit spoken requests like 'flag that as an action item'."
            checked={core.typesafe_voice_commands_enabled}
            disabled={!liveChecks}
            onCheckedChange={(v) => void onPatchCore({ typesafe_voice_commands_enabled: v })}
          />
          <SettingTile
            title="Advisory citation checks"
            description="Verify meeting note claims against quoted transcript spans."
            checked={core.typesafe_citations_enabled}
            disabled={!liveChecks}
            onCheckedChange={(v) => void onPatchCore({ typesafe_citations_enabled: v })}
          />
          <SettingTile
            title="Semantic history search"
            description="Rank related past transcripts by meaning during meetings."
            checked={core.typesafe_semantic_search_enabled}
            disabled={!liveChecks}
            onCheckedChange={(v) => void onPatchCore({ typesafe_semantic_search_enabled: v })}
          />
          <SettingTile
            title="Live highlight pulses"
            description="Show subtle key-moment pulses while recording a meeting."
            checked={core.typesafe_highlights_enabled}
            disabled={!liveChecks}
            onCheckedChange={(v) => void onPatchCore({ typesafe_highlights_enabled: v })}
          />
          <SettingTile
            title="Open questions radar"
            description="Collect questions nobody has answered yet, and close them once someone does."
            checked={core.typesafe_question_radar_enabled}
            disabled={!liveChecks}
            onCheckedChange={(v) => void onPatchCore({ typesafe_question_radar_enabled: v })}
          />
        </div>
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 20. After the Meeting (`meeting_after`)
// ---------------------------------------------------------------------------

export function MeetingAfterPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { core, onPatchCore } = ctx;
  const views = {
    ribbon: core.meeting_report_ribbon,
    brief: core.meeting_report_brief,
    signal: core.meeting_report_signal,
  };

  const toggleView = (key: "ribbon" | "brief" | "signal", on: boolean) => {
    const next = { ...views, [key]: on };
    // A report needs at least one view.
    if (!next.ribbon && !next.brief && !next.signal) next.ribbon = true;
    void onPatchCore({
      meeting_report_ribbon: next.ribbon,
      meeting_report_brief: next.brief,
      meeting_report_signal: next.signal,
    });
  };

  return (
    <>
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">After End</h3>
        <div className="ow-sd-grid-2">
          <SettingTile
            icon={<CheckCircle2 size={16} className="ow-ic-green" />}
            title="Re-transcribe the full recording"
            description="Run a clean full-file pass on saved meeting audio for maximum accuracy."
            checked={core.meeting_end_redecode}
            onCheckedChange={(v) => void onPatchCore({ meeting_end_redecode: v })}
          />
          <SettingTile
            icon={<CheckCircle2 size={16} className="ow-ic-blue" />}
            title="Keep the live transcript if the new one is much shorter"
            description="Keep the original if a final pass or retry has fewer than 80% of its words. Word count alone cannot measure accuracy."
            checked={core.meeting_redecode_coverage_guard}
            onCheckedChange={(v) => void onPatchCore({ meeting_redecode_coverage_guard: v })}
          />
          <SettingTile
            icon={<Sparkles size={16} className="ow-ic-purple" />}
            title="Clean up the transcript with the LLM"
            description="Fix speaker punctuation and paragraph breaks after transcription."
            checked={core.meeting_end_polish}
            onCheckedChange={(v) => void onPatchCore({ meeting_end_polish: v })}
          />
          <SettingTile
            icon={<CheckCircle2 size={16} className="ow-ic-blue" />}
            title="Write the final report"
            description="Compile a structured Markdown summary as soon as a meeting stops."
            checked={core.meeting_end_report}
            onCheckedChange={(v) => void onPatchCore({ meeting_end_report: v })}
          />
          <SettingTile
            icon={<Zap size={16} className="ow-ic-amber" />}
            title="Review uncertain insights at the end"
            badge={<Badge size="sm" tone="warning">Experimental</Badge>}
            description="Double-check low-confidence action items before finalizing the report."
            checked={core.meeting_insight_review}
            onCheckedChange={(v) => void onPatchCore({ meeting_insight_review: v })}
          >
            {core.meeting_insight_review && (
              <select
                className="ow-select"
                value={core.meeting_insight_review_sensitivity}
                onChange={(e) => void onPatchCore({
                    meeting_insight_review_sensitivity: e.target.value as "normal" | "thorough",
                  })}
              >
                <option value="normal">Sensitivity: Normal</option>
                <option value="thorough">Sensitivity: Thorough</option>
              </select>
            )}
          </SettingTile>
        </div>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Report views</h3>
        <div className="ow-sd-grid-3">
          <SettingTile
            title="Ribbon"
            description="Chronological narrative timeline with speaker highlights."
            checked={views.ribbon}
            disabled={!core.meeting_end_report}
            onCheckedChange={(v) => toggleView("ribbon", v)}
          />
          <SettingTile
            title="Brief"
            description="Executive summary with decisions and action owners."
            checked={views.brief}
            disabled={!core.meeting_end_report}
            onCheckedChange={(v) => toggleView("brief", v)}
          />
          <SettingTile
            title="Signal"
            description="Dense bullet view of risks, open questions, and metrics."
            checked={views.signal}
            disabled={!core.meeting_end_report}
            onCheckedChange={(v) => toggleView("signal", v)}
          />
        </div>
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 21. Meeting Dashboard (`meeting_dashboard`)
// ---------------------------------------------------------------------------

export function MeetingDashboardPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings, onNotify, serverStatuses } = ctx;
  const [busy, setBusy] = useState(false);

  const running = Boolean(serverStatuses?.meetingDashboard.running);
  const host = serverStatuses?.meetingDashboard.hostUrl;
  // The dashboard URL path contains the bearer token.
  const origin = host && URL.canParse(host) ? new URL(host).origin : null;

  return (
    <>
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Browser sharing</h3>
        <SettingTile
          icon={<Server size={17} className="ow-ic-blue" />}
          title="Share meetings in browser"
          description="Serve a live local web dashboard for following meeting transcripts, speakers, and notes."
          badge={
            <Badge size="sm" tone={running ? "success" : "neutral"} dot={running}>
              {running ? "Running" : "Stopped"}
            </Badge>
          }
          checked={running}
          disabled={busy}
          onCheckedChange={async (next) => {
            setBusy(true);
            try {
              const res = await setServerEnabled("meeting_dashboard", next);
              ctx.setServerStatuses(await getServerStatuses());
              onNotify(
                "success",
                res.message || `Meeting dashboard ${res.running ? "started" : "stopped"}`
              );
            } catch (err) {
              onNotify("error", `Could not toggle dashboard: ${String(err)}`);
            } finally {
              setBusy(false);
            }
          }}
        >
          <div className="ow-row ow-row--between ow-row--wrap" style={{ fontSize: "12px" }}>
            <span className="ow-mono ow-muted">
              {origin ?? `http://127.0.0.1:${settings.meetingDashboardPort || 8768}`}
            </span>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={async () => {
                try {
                  await openMeetingDashboard("live");
                  ctx.setServerStatuses(await getServerStatuses());
                  onNotify("success", "Meeting dashboard opened");
                } catch (err) {
                  onNotify("error", `Could not open dashboard: ${String(err)}`);
                }
              }}
            >
              <ExternalLink size={12} />
              Open dashboard link
            </button>
          </div>
        </SettingTile>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Access</h3>
        <SettingTile
          icon={<Shield size={17} className="ow-ic-amber" />}
          title="Who can open the dashboard"
          description="Choose whether only this computer or devices on your local network can view the dashboard."
        >
          <select
            className="ow-select"
            value={settings.meetingDashboardBind}
            onChange={(e) =>
              void onUpdateSettings({
                meetingDashboardBind: e.target.value as MeetingServerBind,
              })
            }
          >
            <option value="localhost">Localhost only (this computer · 127.0.0.1)</option>
            <option value="lan">Share on local network (LAN)</option>
          </select>
          {settings.meetingDashboardBind === "lan" && (
            <StatusBanner
              tone="warning"
              message="LAN binding serves over plain HTTP on your local network so other devices can view the meeting dashboard."
            />
          )}
        </SettingTile>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Port</h3>
        <SettingTile
          icon={<Server size={17} className="ow-ic-slate" />}
          title="Dashboard port"
          description="Set 0 for Automatic port selection, or specify a fixed port (1024–65535)."
        >
          <input
            type="number"
            min={0}
            max={65535}
            className="ow-input ow-mono"
            style={{ maxWidth: "180px" }}
            value={settings.meetingDashboardPort}
            onChange={(e) =>
              void onUpdateSettings({
                meetingDashboardPort: Math.max(0, Math.min(65535, Number(e.target.value) || 0)),
              })
            }
          />
        </SettingTile>
      </div>
    </>
  );
}
