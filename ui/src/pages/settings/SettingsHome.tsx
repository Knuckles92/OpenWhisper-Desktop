import type { settingsSummary } from "../../lib/settingsSummary";
import { isUsableComponent } from "../../lib/modelDownloads";
import { QuickMicrophone } from "../../components/RecordingInputs";
import {
  ArrowRight,
  BarChart3,
  Download,
  Mic,
  Sliders,
  Sparkles,
  Users,
  Wand2,
} from "lucide-react";
import { Switch } from "../../components";
import {
  type CleanupLevel,
  type SpeechBackendId,
  type ThemeMode,
} from "../../lib/ipc";
import { isLocalBackend, LOCAL_ENGINES } from "../../lib/speechEngines";
import { WHATS_NEW } from "../../lib/whatsNew";
import { formatBytes } from "../../lib/format";
import { modelStorage } from "../../lib/modelDownloads";
import { FONT_SCALE_OPTIONS, useTheme } from "../../theme";
import type { SettingsSharedContext } from "./destinations";

export function SettingsHome({ ctx, summary, counts }: {
  ctx: SettingsSharedContext;
  summary: ReturnType<typeof settingsSummary>;
  counts: {dictionary:number; snippets:number; rules:number};
}) {
  const { settings, onUpdateSettings, onNavigate, onOpenGuidedSetup, onOpenStats } = ctx;
  const { themeMode, fontScale, setThemeMode, setFontScale } = useTheme();

  const whatsNewVisible = settings.whatsNewSeen !== WHATS_NEW.updated;

  const dismissWhatsNew = () => void onUpdateSettings({ whatsNewSeen: WHATS_NEW.updated });

  // Compute local vs cloud privacy summary for Where Strip
  const localItems: string[] = [];
  const cloudItems: string[] = [];

  if (isLocalBackend(settings.selectedBackend)) {
    const name = LOCAL_ENGINES.find(item => item.id === settings.selectedBackend)?.label;
    localItems.push(name ? `Dictation voice (${name})` : "Dictation voice");
  } else if (settings.selectedBackend === "remote") {
    cloudItems.push(
      `Dictation voice (${settings.remotePairedHost || "Remote host"} on LAN/Tailscale)`
    );
  } else {
    const destinations = settings.speechServiceLocal ? localItems : cloudItems;
    destinations.push(`Dictation voice (${settings.speechServiceName})`);
  }
  localItems.push("History & recordings");
  localItems.push(`Learned rules (${counts.rules})`);

  if (settings.cleanupEnabled) {
    (summary.cleanup.local ? localItems : cloudItems).push("AI cleanup (" + summary.cleanup.name + ")");
  }
  if (summary.remote) cloudItems.push("Meeting audio (paired computer)");
  if (ctx.core.meeting_speaker_id_backend === "remote_host") cloudItems.push("Speaker identification (paired computer)");
  if (settings.meetingInsightsEnabled && !["none", "external_mcp"].includes(ctx.core.meeting_agent_core)) {
    (summary.meeting.local ? localItems : cloudItems).push("Meeting AI (" + summary.meeting.name + ")");
  }

  // Storage metrics
  const storage = modelStorage(ctx.models);
  const runtimeComponents = ctx.components.filter((c) => c.kind !== "model");
  const installedComponents = runtimeComponents.filter(isUsableComponent);
  const configuredKeys = ctx.apiKeyStatuses.filter((k) => k.configured).length;

  return (
    <>
      {/* Dismissible What's New intro card */}
      {whatsNewVisible && (
        <div className="ow-sd-intro-tile">
          <div style={{ display: "flex", alignItems: "flex-start", gap: "12px", minWidth: 0 }}>
            <Sparkles size={18} className="ow-ic-blue" style={{ flexShrink: 0, marginTop: "2px" }} />
            <div style={{ display: "flex", flexDirection: "column", gap: "3px" }}>
              <strong style={{ fontSize: "13.5px", color: "var(--ow-text-heading)" }}>
                New in RustyWhisper
              </strong>
              <span style={{ fontSize: "12.5px", color: "var(--ow-text-body)", lineHeight: 1.45 }}>
                {WHATS_NEW.text}
              </span>
            </div>
          </div>
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            onClick={dismissWhatsNew}
          >
            Got it
          </button>
        </div>
      )}

      {/* Privacy "Where" Strip */}
      <div className="ow-sd-where">
        <div className="ow-sd-where__col">
          <div className="ow-sd-where__head">
            <span className="ow-sd-dot ow-sd-dot--local" />
            <span>Stays on this computer</span>
          </div>
          <div className="ow-sd-where__items">{localItems.join(" · ")}</div>
        </div>
        <div className="ow-sd-where__col">
          <div className="ow-sd-where__head">
            <span className="ow-sd-dot ow-sd-dot--cloud" />
            <span>May leave this computer when used</span>
          </div>
          <div className="ow-sd-where__items">
            {cloudItems.length > 0 ? cloudItems.join(" · ") : "Nothing configured to leave this PC"}
          </div>
        </div>
      </div>

      {/* Quick Actions Bar (Guided Setup, Stats, Learned Rules) */}
      <div
        className="ow-row ow-row--between ow-row--wrap"
        style={{
          padding: "10px 14px",
          borderRadius: "12px",
          background: "var(--ow-surface)",
          border: "1px solid var(--ow-border)",
          gap: "10px",
        }}
      >
        <div className="ow-row ow-row--wrap" style={{ gap: "8px" }}>
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            onClick={onOpenGuidedSetup}
          >
            <Wand2 size={14} className="ow-ic-purple" />
            Run guided setup
          </button>
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            onClick={onOpenStats}
          >
            <BarChart3 size={14} className="ow-ic-blue" />
            View stats
          </button>
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            onClick={() => onNavigate("cleanup_rules")}
          >
            <Sparkles size={14} className="ow-ic-amber" />
            Learned rules ({counts.rules})
          </button>
        </div>
        <div className="ow-row" style={{ gap: "10px", fontSize: "12px", color: "var(--ow-text-secondary)" }}>
          <span>
            MCP:{" "}
            <strong style={{ color: ctx.serverStatuses?.mcpServer.running ? "var(--ow-success-text)" : "var(--ow-text)" }}>
              {ctx.serverStatuses?.mcpServer.running ? `On (:${settings.mcpPort})` : "Off"}
            </strong>
          </span>
          <span>·</span>
          <span>
            Remote:{" "}
            <strong style={{ color: "var(--ow-text)" }}>
              {settings.remotePairedHost || (ctx.clientOnly ? "Not paired" : "Local only")}
            </strong>
          </span>
          <span>·</span>
          <span>
            Backup:{" "}
            <strong style={{ color: "var(--ow-text)", textTransform: "capitalize" }}>
              {ctx.backup?.frequency ?? "…"}
            </strong>
          </span>
        </div>
      </div>

      {/* 2-Column Masonry of 5 HomeCards */}
      <div className="ow-sd-home-masonry">
        {/* Left Column: Dictation + App */}
        <div className="ow-sd-home-col">
          {/* Card 1: Dictation */}
          <section className="ow-sd-home-card">
            <div className="ow-sd-home-card__head">
              <div className="ow-sd-home-card__title">
                <Mic size={16} className="ow-ic-blue" />
                <span>Dictation</span>
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Microphone</span>
                <span className="ow-sd-home-row__desc">Used for dictation and meetings.</span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <QuickMicrophone home settings={settings} disabled={false} update={onUpdateSettings}
                  failed={message => ctx.onNotify("error", message)} />
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Recording shortcut</span>
                <span className="ow-sd-home-row__desc">Press to start or stop dictation.</span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <kbd className="ow-kbd">{settings.recordToggleHotkey || "None"}</kbd>
                <button
                  type="button"
                  className="ow-btn ow-btn--neutral ow-btn--sm"
                  onClick={() => onNavigate("hotkeys")}
                >
                  Change
                </button>
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Voice model</span>
                <span className="ow-sd-home-row__desc">
                  {isLocalBackend(settings.selectedBackend)
                    ? summary.voice + " · On this computer · " + settings.computeDevice
                    : settings.selectedBackend === "remote"
                      ? `Uses paired host (${settings.remotePairedHost || "not paired"}).`
                      : settings.speechDestination}
                </span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <select
                  className="ow-select"
                  style={{ width: "150px", minHeight: "34px", fontSize: "12.5px" }}
                  value={settings.selectedBackend}
                  onChange={(e) =>
                    void onUpdateSettings({ selectedBackend: e.target.value as SpeechBackendId })
                  }
                >
                  {!ctx.clientOnly && LOCAL_ENGINES.map((e) => (
                    <option key={e.id} value={e.id}>
                      {e.label}
                    </option>
                  ))}
                  <option value="remote">Remote host</option>
                  <option value="openai_api">Speech API</option>
                </select>
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Clean up my dictation</span>
                <span className="ow-sd-home-row__desc">
                  {settings.cleanupEnabled
                    ? summary.cleanup.detail
                    : "Off — pastes raw speech transcript."}
                </span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <Switch
                  checked={settings.cleanupEnabled}
                  onChange={(v) => void onUpdateSettings({ cleanupEnabled: v })}
                  label="Clean up my dictation"
                />
              </div>
            </div>

            {settings.cleanupEnabled && (
              <div className="ow-sd-home-row">
                <div className="ow-sd-home-row__text">
                  <span className="ow-sd-home-row__label">Cleanup level</span>
                  <span className="ow-sd-home-row__desc">How much AI rewrites your words.</span>
                </div>
                <div className="ow-sd-home-row__ctrl">
                  <select
                    className="ow-select"
                    style={{ width: "130px", minHeight: "34px", fontSize: "12.5px" }}
                    value={settings.cleanupLevel}
                    onChange={(e) =>
                      void onUpdateSettings({ cleanupLevel: e.target.value as CleanupLevel })
                    }
                  >
                    <option value="light">Light</option>
                    <option value="medium">Medium</option>
                    <option value="high">High</option>
                    <option value="custom">Custom</option>
                  </select>
                </div>
              </div>
            )}

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Paste text automatically</span>
                <span className="ow-sd-home-row__desc">
                  Insert the transcript into the active window.
                </span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <Switch
                  checked={settings.autoPaste}
                  onChange={(v) => void onUpdateSettings({ autoPaste: v })}
                  label="Paste text automatically"
                />
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Show live transcript</span>
                <span className="ow-sd-home-row__desc">{settings.echoCancellation ? "Paused while Echo cancel is on." : "See words appear while you speak."}</span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <Switch
                  disabled={settings.echoCancellation}
                  checked={!settings.echoCancellation && settings.streamingEnabled}
                  onChange={(v) => void onUpdateSettings({ streamingEnabled: v })}
                  label="Show live transcript"
                />
              </div>
            </div>

            <button
              type="button"
              className="ow-sd-link"
              onClick={() => onNavigate("recording")}
            >
              <span>All dictation settings</span>
              <ArrowRight size={13} />
            </button>
          </section>

          {/* Card 2: App */}
          <section className="ow-sd-home-card">
            <div className="ow-sd-home-card__head">
              <div className="ow-sd-home-card__title">
                <Sliders size={16} className="ow-ic-slate" />
                <span>App</span>
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Theme</span>
                <span className="ow-sd-home-row__desc">
                  Dark, light, or match your operating system.
                </span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <select
                  className="ow-select"
                  style={{ width: "145px", minHeight: "34px", fontSize: "12.5px" }}
                  value={themeMode}
                  onChange={(e) => setThemeMode(e.target.value as ThemeMode)}
                >
                  <option value="dark">Dark</option>
                  <option value="light">Light</option>
                  <option value="system">Match system</option>
                </select>
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Font size</span>
                <span className="ow-sd-home-row__desc">Text size in windows and dialogs.</span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <select
                  className="ow-select"
                  style={{ width: "145px", minHeight: "34px", fontSize: "12.5px" }}
                  value={String(fontScale)}
                  onChange={(e) => setFontScale(Number(e.target.value) as 90 | 100 | 115 | 130)}
                >
                  {FONT_SCALE_OPTIONS.map((opt) => (
                    <option key={opt.value} value={String(opt.value)}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Keep running when I close the window</span>
                <span className="ow-sd-home-row__desc">
                  Keep hotkeys available in the system tray.
                </span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <Switch
                  checked={settings.minimizeToTray}
                  onChange={(v) => void onUpdateSettings({ minimizeToTray: v })}
                  label="Keep running when I close the window"
                />
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Check for updates automatically</span>
                <span className="ow-sd-home-row__desc">
                  Checks for new RustyWhisper releases. Sends version only, no IDs.
                </span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <Switch
                  checked={settings.checkForUpdates}
                  onChange={(v) => void onUpdateSettings({ checkForUpdates: v })}
                  label="Check for updates automatically"
                />
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Notify me about updates</span>
                <span className="ow-sd-home-row__desc">
                  Show an Update button when a new version is available.
                </span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <Switch
                  checked={settings.notifyUpdates}
                  onChange={(v) => void onUpdateSettings({ notifyUpdates: v })}
                  label="Notify me about updates"
                />
              </div>
            </div>

            <button
              type="button"
              className="ow-sd-link"
              onClick={() => onNavigate("appearance")}
            >
              <span>Overlay, hotkeys and all app settings</span>
              <ArrowRight size={13} />
            </button>
          </section>
        </div>

        {/* Right Column: Storage + Personalize + Meetings */}
        <div className="ow-sd-home-col">
          {/* Card 3: Storage */}
          <section className="ow-sd-home-card">
            <div className="ow-sd-home-card__head">
              <div className="ow-sd-home-card__title">
                <Download size={16} className="ow-ic-blue" />
                <span>{ctx.clientOnly ? "Host models" : "Storage"}</span>
              </div>
            </div>

            {ctx.clientOnly ? (
              <span className="ow-muted">{settings.remotePairedHost
                ? `Manage speech models on ${settings.remotePairedHost}.`
                : "Pair a host to manage its speech models."}</span>
            ) : <div style={{ padding: "4px 0 6px" }}>
              <div style={{ fontSize: "15px", fontWeight: 700, color: "var(--ow-text-heading)" }}>
                {formatBytes(storage.bytes)} of speech models
              </div>
              <div style={{ fontSize: "12px", color: "var(--ow-text-secondary)", marginTop: "2px" }}>
                {storage.installed} of {storage.total} downloaded
              </div>
              <div className="ow-sd-storage-bar" aria-label="Speech model storage distribution">
                {storage.installed > 0 ? (
                  storage.engines.map((m, idx) => {
                    const colors = [
                      "var(--ow-accent)",
                      "var(--ow-success)",
                      "var(--ow-purple)",
                      "var(--ow-warning)",
                      "var(--ow-accent-cyan)",
                    ];
                    const flex = Math.max(1, m.size / (1024 * 1024));
                    return (
                      <div
                        key={m.name}
                        className="ow-sd-storage-bar__seg"
                        style={{ flex, background: colors[idx % colors.length] }}
                        title={`${m.name} · ${formatBytes(m.size)}`}
                      />
                    );
                  })
                ) : (
                  <div
                    className="ow-sd-storage-bar__seg"
                    style={{ width: "8%", background: "var(--ow-border-strong)" }}
                  />
                )}
              </div>
              <div
                className="ow-row ow-row--wrap"
                style={{ gap: "10px", fontSize: "11.5px", color: "var(--ow-text-secondary)" }}
              >
                {storage.engines.map((m, idx) => {
                  const colors = [
                    "var(--ow-accent)",
                    "var(--ow-success)",
                    "var(--ow-purple)",
                    "var(--ow-warning)",
                  ];
                  return (
                    <span key={m.name} className="ow-row" style={{ gap: "5px" }}>
                      <span
                        style={{
                          width: 8,
                          height: 8,
                          borderRadius: 2,
                          background: colors[idx % colors.length],
                          display: "inline-block",
                        }}
                      />
                      <span>
                        {m.name} {formatBytes(m.size)}
                      </span>
                    </span>
                  );
                })}
              </div>

              <div style={{ marginTop: "10px", fontSize: "12px", fontWeight: 600 }}>
                Components · {installedComponents.length} of {runtimeComponents.length} installed
              </div>
              <div
                className="ow-row ow-row--wrap"
                style={{ gap: "10px", marginTop: "4px", fontSize: "11.5px", color: "var(--ow-text-secondary)" }}
              >
                {runtimeComponents.map((c) => (
                  <span key={c.id} className="ow-row" style={{ gap: "5px" }}>
                    <span
                      className={`ow-sd-dot ${
                        isUsableComponent(c)
                          ? "ow-sd-dot--local"
                          : c.status === "staged"
                            ? "ow-sd-dot--cloud"
                            : "ow-sd-dot--muted"
                      }`}
                    />
                    <span>{c.name}</span>
                  </span>
                ))}
              </div>
            </div>}

            <button
              type="button"
              className="ow-sd-link"
              onClick={() => onNavigate("downloads")}
            >
              <span>{ctx.clientOnly ? "Host models & engines" : "Models & engines"}</span>
              <ArrowRight size={13} />
            </button>
          </section>

          {/* Card 4: Personalize */}
          <section className="ow-sd-home-card">
            <div className="ow-sd-home-card__head">
              <div className="ow-sd-home-card__title">
                <Wand2 size={16} className="ow-ic-purple" />
                <span>Personalize</span>
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Dictionary</span>
                <span className="ow-sd-home-row__desc">{counts.dictionary} custom spellings saved.</span>
              </div>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => onNavigate("dictionary")}
              >
                Add word
              </button>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Snippets</span>
                <span className="ow-sd-home-row__desc">{counts.snippets} voice triggers ready.</span>
              </div>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => onNavigate("snippets")}
              >
                Add
              </button>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Learned rules</span>
                <span className="ow-sd-home-row__desc">
                  {counts.rules} formatting &amp; spelling rules active.
                </span>
              </div>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => onNavigate("cleanup_rules")}
              >
                Manage
              </button>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Command Mode shortcut</span>
                <span className="ow-sd-home-row__desc">Rewrite selected text by voice.</span>
              </div>
              <div className="ow-sd-home-row__ctrl">
                <kbd className="ow-kbd">{settings.commandModeHotkey || "None"}</kbd>
                <button
                  type="button"
                  className="ow-btn ow-btn--neutral ow-btn--sm"
                  onClick={() => onNavigate("commands")}
                >
                  Change
                </button>
              </div>
            </div>

            <button
              type="button"
              className="ow-sd-link"
              onClick={() => onNavigate("dictionary")}
            >
              <span>Dictionary, snippets, styles and commands</span>
              <ArrowRight size={13} />
            </button>
          </section>

          {/* Card 5: Meetings */}
          <section className="ow-sd-home-card">
            <div className="ow-sd-home-card__head">
              <div className="ow-sd-home-card__title">
                <Users size={16} className="ow-ic-amber" />
                <span>Meetings</span>
              </div>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Voice &amp; speakers</span>
                <span className="ow-sd-home-row__desc">
                  {summary.meetingVoice}{summary.remote ? " · Audio sent to paired host" : ""}
                </span>
              </div>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => onNavigate("meeting_voice")}
              >
                Change
              </button>
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">Write a final report</span>
                <span className="ow-sd-home-row__desc">
                  Compile structured notes when a meeting finishes.
                </span>
              </div>
              <Switch
                checked={settings.meetingAutoNotes}
                onChange={(v) => void onUpdateSettings({ meetingAutoNotes: v })}
                label="Write a final report"
              />
            </div>

            <div className="ow-sd-home-row">
              <div className="ow-sd-home-row__text">
                <span className="ow-sd-home-row__label">AI insights</span>
                <span className="ow-sd-home-row__desc">
                  {summary.meeting.detail}
                </span>
              </div>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => onNavigate("meeting_intelligence")}
              >
                Set up
              </button>
            </div>

            <button
              type="button"
              className="ow-sd-link"
              onClick={() => onNavigate("meeting_voice")}
            >
              <span>All meeting settings</span>
              <ArrowRight size={13} />
            </button>
          </section>
        </div>
      </div>

      {/* Bottom status line matching upstream #homeFooter */}
      <div style={{ fontSize: "11.5px", color: "var(--ow-text-secondary)", paddingTop: "2px" }}>
        API keys: {configuredKeys} of {Math.max(ctx.apiKeyStatuses.length, 6)} set
        {ctx.clientOnly ? " · Client edition" : <> · Runtime:{" "}
        {ctx.runtime
          ? `${ctx.runtime.runtimeName} (${ctx.runtime.deviceActive})`
          : settings.computeDevice.toUpperCase()}{" "}
        · Missing models:{" "}
        {settings.hfAccessPolicy === "ask"
          ? "ask first"
          : settings.hfAccessPolicy === "always"
            ? "always download"
            : "offline only"}</>}
      </div>
    </>
  );
}
