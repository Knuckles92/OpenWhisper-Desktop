import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  Check,
  CheckCircle2,
  Clipboard,
  Download,
  Eye,
  EyeOff,
  Info,
  KeyRound,
  Keyboard,
  Layers,
  Palette,
  RefreshCw,
  RotateCcw,
  Shield,
  Sliders,
  Trash2,
} from "lucide-react";
import {
  Badge,
  HotkeyCaptureInput,
  Modal,
  RecordingLookPreview,
  SegmentedControl,
  SettingTile,
  Switch,
} from "../../components";
import {
  OVERLAY_LOOKS,
  normalizeOverlayLook,
  type OverlayLabelParts,
  type OverlayLookId,
} from "../../overlays";
import { ACCENT_PRESETS, FONT_SCALE_OPTIONS, useTheme } from "../../theme";
import { UpdateInstaller } from "../../components/UpdateInstaller";
import {
  DEFAULT_SETTINGS,
  actionLibrary,
  checkForUpdates,
  checkRecordShortcut,
  cancelRecordCheck,
  deleteApiKey,
  listApiKeyStatus,
  listCleanupProfiles,
  listTransforms,
  setBindingHotkey,
  setApiKey,
  listTextEndpoints,
  speechEndpointChoices,
  verifyApiKey,
  type ApiKeyVerifyResult,
  type RecordingTriggerMode,
  type ShortcutKind,
  type StreamingOverlayLayout,
  type ThemeMode,
} from "../../lib/ipc";
import { shortcutLabel } from "../../lib/format";
import { actionSummary } from "./ActionsPage";
import { resetStandardHotkeys } from "./hotkeyReset";
import { useKept } from "../../lib/useKept";
import type { SettingsSharedContext } from "./destinations";

// ---------------------------------------------------------------------------
// 26. General (`general`)
// ---------------------------------------------------------------------------

export function GeneralPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings, onNotify, updateInfo } = ctx;
  const [checking, setChecking] = useState(false);
  const [applying, setApplying] = useState(false);

  return (
    <>
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Output</h3>
        <div className="ow-sd-grid-2">
          <SettingTile
            icon={<Clipboard size={17} className="ow-ic-blue" />}
            title="Paste into the active window"
            description="Insert finished dictation directly at your text cursor."
            checked={settings.autoPaste}
            onCheckedChange={(v) => void onUpdateSettings({ autoPaste: v })}
          >
            {typeof navigator !== "undefined" && /^Mac/i.test(navigator.platform) &&
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => window.dispatchEvent(new Event("openwhisper:mac-access"))}>Set up auto-paste…</button>}
          </SettingTile>
          <SettingTile
            icon={<RotateCcw size={17} className="ow-ic-slate" />}
            title="Restore the clipboard after pasting"
            description="Put back whatever was on your clipboard right after auto-paste finishes."
            checked={settings.restoreClipboard}
            disabled={!settings.autoPaste}
            onCheckedChange={(v) => void onUpdateSettings({ restoreClipboard: v })}
          />
          <SettingTile
            icon={<Clipboard size={17} className="ow-ic-green" />}
            title="Copy to the clipboard"
            description="Keep every completed dictation on your clipboard so you can paste again anytime."
            checked={settings.copyToClipboard}
            onCheckedChange={(v) => void onUpdateSettings({ copyToClipboard: v })}
          />
        </div>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Window</h3>
        <div className="ow-sd-grid-2">
          <SettingTile
            icon={<Layers size={17} className="ow-ic-blue" />}
            title="Minimize to the system tray on close"
            description="Keep OpenWhisper running quietly in the background so global hotkeys stay active."
            checked={settings.minimizeToTray}
            onCheckedChange={(v) => void onUpdateSettings({ minimizeToTray: v })}
          />
          <SettingTile
            icon={<Sliders size={17} className="ow-ic-slate" />}
            title="Launch at login"
            description="Start OpenWhisper automatically when you sign in to your computer."
            checked={settings.launchAtLogin}
            onCheckedChange={(v) => void onUpdateSettings({ launchAtLogin: v })}
          />
        </div>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Updates</h3>
        <div className="ow-sd-grid-2">
          <SettingTile
            icon={<Download size={17} className="ow-ic-green" />}
            title="Check for updates automatically"
            description="Check at launch and every four hours when a release feed is configured."
            checked={settings.checkForUpdates}
            onCheckedChange={(v) => void onUpdateSettings({ checkForUpdates: v })}
          />
          <SettingTile
            icon={<Download size={17} className="ow-ic-blue" />}
            title="Notify me about updates"
            description="Show an Update notice when a newer release is available."
            checked={settings.notifyUpdates}
            onCheckedChange={(v) => void onUpdateSettings({ notifyUpdates: v })}
          />
          <SettingTile
            icon={<RotateCcw size={17} className="ow-ic-slate" />}
            title="Ask me to restart after an update"
            description="When OpenWhisper changes on disk, offer to restart once your work is finished."
            checked={settings.updateRestartPromptEnabled}
            onCheckedChange={value => void onUpdateSettings({ updateRestartPromptEnabled: value })}
          />
          <SettingTile
            icon={<Download size={17} className="ow-ic-purple" />}
            title="Get beta updates"
            description="Opt in to early beta releases to test upcoming features sooner."
            checked={settings.betaChannel}
            onCheckedChange={(v) => void onUpdateSettings({ betaChannel: v })}
          />
        </div>

        <SettingTile
          icon={<Download size={17} className="ow-ic-blue" />}
          title="Software update status"
          description={
            updateInfo
              ? `${updateInfo.releaseNotes} (Current: v${updateInfo.currentVersion} · ${updateInfo.channel})`
              : "Check for verified OpenWhisper releases."
          }
          badge={
            !updateInfo?.sourceConfigured ? null : updateInfo.updateAvailable ? (
              <Badge size="sm" tone="accent">
                v{updateInfo.latestVersion} available
              </Badge>
            ) : (
              <Badge size="sm" tone="success">
                Up to date
              </Badge>
            )
          }
          trailing={
            <div className="ow-row" style={{ gap: "6px" }}>
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={checking || applying}
                onClick={async () => {
                  setChecking(true);
                  try {
                    const res = await checkForUpdates();
                    ctx.setUpdateInfo(res);
                    onNotify(
                      "info",
                      !res.sourceConfigured
                        ? res.releaseNotes
                        : res.updateAvailable
                          ? `Update v${res.latestVersion} available`
                          : "OpenWhisper is up to date"
                    );
                  } catch (err) {
                    onNotify("error", `Update check failed: ${String(err)}`);
                  } finally {
                    setChecking(false);
                  }
                }}
              >
                <RefreshCw size={13} />
                {checking ? "Checking…" : "Check now"}
              </button>
            </div>
          }
        >
          <UpdateInstaller result={updateInfo} checking={checking} onBusy={setApplying} />
        </SettingTile>
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 27. Appearance & Overlay (`appearance`) — 1:1 with all 11 looks + hidden
// ---------------------------------------------------------------------------

export function AppearancePage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings, onNotify } = ctx;
  const { themeMode, resolvedTheme, omarchyDesktop, desktopAccent, accent, fontScale, setThemeMode, setAccent, setFontScale } =
    useTheme();

  const isHidden = settings.overlayLook === "hidden";
  const selectedVisualLook = normalizeOverlayLook(isHidden ? settings.overlayVisibleLook : settings.overlayLook);
  const visible = settings.overlayShowLabels;
  const labelParts: OverlayLabelParts = {
    dot: settings.overlayLabelParts?.dot ?? visible,
    text: settings.overlayLabelParts?.status ?? visible,
    clock: settings.overlayLabelParts?.timer ?? visible,
  };

  const selectVisualLook = (look: OverlayLookId) => {
    void onUpdateSettings({ overlayLook: look });
    onNotify("info", `Overlay look set to ${look.replace(/_/g, " ")}`);
  };

  const updateLabelParts = (next: OverlayLabelParts) => {
    void onUpdateSettings({
      overlayShowLabels: next.dot || next.text || next.clock,
      overlayLabelParts: { dot: next.dot, status: next.text, timer: next.clock },
    });
  };

  const labelSwitchesDisabled = isHidden || selectedVisualLook === "classic";

  return (
    <>
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Theme and text</h3>
        <div className="ow-sd-grid-2">
          <SettingTile
            icon={<Palette size={17} className="ow-ic-purple" />}
            title="Theme"
            description={omarchyDesktop ? "System and Omarchy follow your desktop palette. Dark and Light stay fixed." : "System follows your operating system. Omarchy reads its desktop palette or uses dark colors if unavailable."}
          >
            <SegmentedControl<ThemeMode>
              compact
              fullWidth
              value={themeMode}
              onChange={(mode) => {
                setThemeMode(mode);
                void onUpdateSettings({ themeMode: mode });
              }}
              options={[
                { value: "dark", label: "Dark" },
                { value: "light", label: "Light" },
                { value: "system", label: "System" },
                { value: "omarchy", label: "Omarchy" },
              ]}
            />
          </SettingTile>

          <SettingTile
            icon={<Sliders size={17} className="ow-ic-blue" />}
            title="Font size"
            description="Text size in windows and dialogs. The live preview has its own size below."
          >
            <SegmentedControl
              compact
              fullWidth
              value={String(fontScale)}
              onChange={(v) => {
                const scale = Number(v) as 90 | 100 | 115 | 130;
                setFontScale(scale);
                void onUpdateSettings({ fontScale: scale });
              }}
              options={FONT_SCALE_OPTIONS.map((o) => ({
                value: String(o.value),
                label: o.label,
              }))}
            />
          </SettingTile>
        </div>

        <SettingTile
          icon={<Palette size={17} className="ow-ic-blue" />}
          title="Accent color"
          description={desktopAccent ? "Using your desktop accent. Choose a color below to keep it across theme changes." : "Highlight active controls, switches, and focus indicators across OpenWhisper."}
        >
          <div className="ow-swatches">
            {ACCENT_PRESETS.map((preset) => {
              const active = !desktopAccent && preset.id === accent;
              return (
                <button
                  key={preset.id}
                  type="button"
                  className={`ow-swatch ${active ? "ow-swatch--active" : ""}`}
                  style={{ backgroundColor: preset.swatch }}
                  title={preset.label}
                  aria-label={preset.label}
                  onClick={() => {
                    setAccent(preset.id);
                    void onUpdateSettings({ accentColor: preset.id });
                  }}
                >
                  {active && <Check size={14} color="#ffffff" strokeWidth={3} />}
                </button>
              );
            })}
          </div>
        </SettingTile>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Overlay</h3>

        <SettingTile
          icon={<Palette size={17} className="ow-ic-purple" />}
          title="Recording overlay"
          description="How the overlay near your pointer looks while you speak. Every look except Classic reacts directly to your voice."
          trailing={
            <label className="ow-row" style={{ gap: "8px", fontSize: "12.5px", cursor: "pointer" }}>
              <span className="ow-muted">Hide overlay</span>
              <Switch
                checked={isHidden}
                label="Hide recording overlay"
                onChange={(hide) => {
                  void onUpdateSettings({
                    overlayLook: hide ? "hidden" : selectedVisualLook,
                  });
                }}
              />
            </label>
          }
          fullWidthBody
        >
          {/* 11-item segmented chooser */}
          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(auto-fill, minmax(150px, 1fr))",
              gap: "6px",
              padding: "6px",
              borderRadius: "11px",
              background: "var(--ow-field)",
              border: "1px solid var(--ow-border-subtle)",
              marginBottom: "10px",
              opacity: isHidden ? 0.55 : 1,
            }}
          >
            {OVERLAY_LOOKS.map((look) => {
              const active = !isHidden && selectedVisualLook === look.id;
              return (
                <button
                  key={look.id}
                  type="button"
                  aria-pressed={active}
                  className={`ow-segmented__btn ${active ? "ow-segmented__btn--active" : ""}`}
                  style={{ minHeight: "46px", padding: "6px 10px" }}
                  onClick={() => selectVisualLook(look.id)}
                >
                  <span className="ow-segmented__title-row">{look.label}</span>
                  <span className="ow-segmented__detail">{look.tagline}</span>
                </button>
              );
            })}
          </div>

          {/* 3 "Show on the overlay" switches (disabled on Classic or Hidden) */}
          <div className="ow-look-layout">
            {!isHidden && (
              <RecordingLookPreview
                value={selectedVisualLook}
                deviceId={settings.audioInputDeviceId}
                isDark={resolvedTheme === "dark"}
                accentPreset={accent}
                previewLayout={settings.previewLayout === "bottom_bar" ? "footer" : "header"}
                previewFontSizePt={settings.previewFontSizePt}
                labelParts={labelParts}
              />
            )}
            <div className="ow-look-parts">
              <strong>Show on the overlay</strong>
              {([
                ["dot", "Live dot"],
                ["text", "Recording label"],
                ["clock", "Elapsed time"],
              ] as const).map(([key, label]) => (
                <label key={key}>
                  <span>{key === "text" ? "“Recording” label" : label}</span>
                  <Switch checked={labelParts[key]} disabled={labelSwitchesDisabled} label={label}
                    onChange={v => updateLabelParts({ ...labelParts, [key]: v })}/>
                </label>
              ))}
            </div>
          </div>
        </SettingTile>

        <SettingTile
          icon={<Layers size={17} className="ow-ic-purple" />}
          title="Live preview layout"
          description="Where the look goes once your words appear: shrunk into a header above them, or full size under them."
        >
          <SegmentedControl<StreamingOverlayLayout>
            compact
            fullWidth
            value={settings.previewLayout}
            onChange={(layout) => void onUpdateSettings({ previewLayout: layout })}
            options={[
              {
                value: "floating_card",
                label: "Header",
                detail: "Clock and a small meter above the words",
              },
              {
                value: "bottom_bar",
                label: "Footer",
                detail: "The full look under the words",
              },
            ]}
          />
        </SettingTile>

        <SettingTile
          icon={<Sliders size={17} className="ow-ic-blue" />}
          title="Live preview text size"
          description="The words that appear near your pointer as you speak, when Real-time transcription preview is on."
          trailing={
            <div className="ow-row" style={{ gap: "6px" }}>
              <input
                type="number"
                min={10}
                max={48}
                className="ow-input"
                style={{ width: "86px", textAlign: "right" }}
                value={settings.previewFontSizePt}
                onChange={(e) =>
                  void onUpdateSettings({
                    previewFontSizePt: Math.min(48, Math.max(10, Number(e.target.value) || 16)),
                  })
                }
              />
              <span className="ow-muted" style={{ fontSize: "12.5px" }}>
                pt
              </span>
            </div>
          }
        />
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 28. Hotkeys (`hotkeys`) — 1:1 matching hotkeys_page/defaults reference PNG
// ---------------------------------------------------------------------------

const shortcutGroups = [
  {
    kind: "profile", title: "Profiles", link: "Open Profiles", dest: "cleanup_profiles",
    caption: "Press a profile’s shortcut to record and again to stop. Your words come out in its format.",
    empty: "No profiles yet. A profile records straight into a format, like an email or a ticket.",
  },
  {
    kind: "transform", title: "Transforms", link: "Open Commands", dest: "commands",
    caption: "Select text in any app, then press a transform’s shortcut to rewrite it.",
    empty: "No transforms yet. A transform rewrites the text you select.",
  },
  {
    kind: "action", title: "Actions", link: "Open Actions", dest: "actions",
    caption: "Press an action’s shortcut, say what you need, and press it again to send it.",
    empty: "No actions yet. An action sends what you say to a chat, your agent or your own tools.",
  },
] as const;

interface ShortcutRow {
  id: string;
  name: string;
  hotkey: string;
  detail: string;
  enabled?: boolean;
}

function shortcutDetail(text: string) {
  const chars = Array.from(text.trim().replace(/\s+/g, " "));
  return chars.length > 80 ? chars.slice(0, 79).join("").trimEnd() + "…" : chars.join("");
}

export function HotkeysPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings, onNavigate, onNotify } = ctx;
  const globalEnabled = settings.globalHotkeysEnabled;
  const setGlobalEnabled = (enabled: boolean) => void onUpdateSettings({ globalHotkeysEnabled: enabled });
  const doubleTapKeep = settings.handsFreeLatch;
  const setDoubleTapKeep = (enabled: boolean) => void onUpdateSettings({ handsFreeLatch: enabled });

  const [bindings, setBindings] = useKept<Record<ShortcutKind, ShortcutRow[]> | null>("shortcuts", null);
  const [saving, setSaving] = useState("");
  const [resetOpen, setResetOpen] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [resetError, setResetError] = useState("");
  const resetTrigger = useRef<HTMLButtonElement>(null);
  const closeReset = () => {
    setResetOpen(false);
    requestAnimationFrame(() => resetTrigger.current?.focus());
  };
  const reset = async () => {
    setResetting(true);
    setResetError("");
    try {
      await resetStandardHotkeys();
      setFailure(null);
      closeReset();
      onNotify("success", "Hotkeys reset to platform defaults.");
    } catch (error) {
      setResetError(error instanceof Error ? error.message : String(error));
    } finally {
      setResetting(false);
    }
  };
  const [failure, setFailure] = useState<{ owner: string; message: string } | null>(null);
  useEffect(() => {
    let current = true;
    void Promise.all([listCleanupProfiles(), listTransforms(), actionLibrary()]).then(([library, transforms, actions]) => {
      if (!current) return;
      setBindings({
        profile: library.profiles.map(({ id, name, hotkey, instructions }) =>
          ({ id, name, hotkey, detail: shortcutDetail(instructions) })),
        transform: transforms.map(({ id, name, hotkey, instruction }) =>
          ({ id, name, hotkey, detail: shortcutDetail(instruction) })),
        action: actions.actions.map(a =>
          ({ id: a.id, name: a.name, hotkey: a.hotkey, enabled: a.enabled, detail: actionSummary(a) })),
      });
    }).catch(err => { if (current) onNotify("error", String(err)); });
    return () => { current = false; };
  }, [settings, onNotify]);

  const setShortcut = async (kind: ShortcutKind, row: ShortcutRow, hotkey: string) => {
    const owner = kind + ":" + row.id;
    setSaving(owner);
    setFailure(null);
    try {
      await setBindingHotkey(kind, row.id, hotkey);
      onNotify("success", row.name + (hotkey ? " shortcut set to " + shortcutLabel(hotkey) + "." : " shortcut cleared."));
    } catch (error) {
      setFailure({ owner, message: error instanceof Error ? error.message : String(error) });
    } finally {
      setSaving("");
    }
  };

  const [checking, setChecking] = useState(false);
  const [checkResult, setCheckResult] = useState("");
  const activeCheck = useRef(0);
  const cancelCheck = () => {
    activeCheck.current++;
    setChecking(false);
    void cancelRecordCheck().catch(() => {});
  };
  useEffect(() => {
    setChecking(false);
    setCheckResult("");
    return () => {
      activeCheck.current++;
      void cancelRecordCheck().catch(() => {});
    };
  }, [settings.recordToggleHotkey, settings.cancelHotkey, globalEnabled]);

  const testShortcut = async () => {
    const token = ++activeCheck.current;
    setChecking(true);
    setCheckResult("");
    try {
      const received = await checkRecordShortcut();
      if (token === activeCheck.current) setCheckResult(received
        ? `${received === "cancel" ? "Cancel" : "Record"} shortcut received. No audio was recorded.`
        : "No shortcut received in 10 seconds. Check whether another app uses the same key.");
    } catch (e) {
      if (token === activeCheck.current) setCheckResult(String(e));
    } finally {
      if (token === activeCheck.current) setChecking(false);
    }
  };

  const allMainHotkeys = [
    { label: "Record hotkey", value: settings.recordToggleHotkey },
    { label: "Cancel", value: settings.cancelHotkey },
    { label: "Command Mode", value: settings.commandModeHotkey },
    { label: "Meeting Mode", value: settings.meetingToggleHotkey },
    { label: "Start / finish walkthrough", value: settings.walkthroughHotkey },
    { label: "Paste latest walkthrough", value: settings.pasteWalkthroughHotkey },
    { label: "Screenshot", value: settings.screenshotHotkey },
  ];

  const renderShortcutCard = (props: {
    bindingId?: string;
    captureLabel?: string;
    note?: string;
    label: string;
    description: string;
    value: string;
    defaultValue?: string;
    onChange: (next: string) => void;
  }) => (
    <div className="ow-sd-hotkey-card" key={props.bindingId} inert={saving === props.bindingId}>
      <div className="ow-row ow-row--between ow-row--wrap" style={{ gap: "8px", alignItems: "center" }}>
        <div style={{ flex: "1 1 260px", minWidth: 0 }}>
          <HotkeyCaptureInput
            bindingId={props.bindingId}
            captureLabel={props.captureLabel}
            conflictContext={settings}
            label={props.label}
            value={props.value}
            defaultValue={props.defaultValue}
            otherHotkeys={allMainHotkeys.filter((k) => k.label !== props.label)}
            onChange={props.onChange}
          />
          <div className="ow-muted" style={{ fontSize: "12px", marginTop: "3px" }}>
            {props.description}
          </div>
          {failure && failure.owner === props.bindingId
            ? <div role="alert" className="ow-hotkey-conflict">{failure.message}</div>
            : props.note && <small className="ow-muted">{props.note}</small>}
        </div>
        <button
          type="button"
          className="ow-btn ow-btn--neutral ow-btn--sm"
          style={{ minWidth: "66px" }}
          disabled={!props.value}
          aria-label={props.captureLabel ? "Clear " + props.captureLabel : undefined}
          onClick={() => props.onChange("")}
        >
          Clear
        </button>
      </div>
    </div>
  );

  return (
    <>
      <SettingTile
        icon={<Keyboard size={17} className="ow-ic-green" />}
        title="Enable global hotkeys"
        description="Listen for OpenWhisper shortcuts while other apps are focused."
        checked={globalEnabled}
        onCheckedChange={setGlobalEnabled}
      />

      {!globalEnabled && (
        <div className="ow-sd-notice-tile">
          <strong style={{ fontSize: "13px" }}>Global hotkeys are turned off</strong>
          <button
            type="button"
            className="ow-btn ow-btn--primary ow-btn--sm"
            onClick={() => setGlobalEnabled(true)}
          >
            Turn on
          </button>
        </div>
      )}

      <div className="ow-sd-hotkey-instruction">
        <Info size={16} className="ow-ic-blue" style={{ flexShrink: 0, marginTop: "2px" }} />
        <span>
          Click a shortcut, then press the desired key combination, or click a side mouse button on
          it. Numpad keys are distinct from the matching regular keys.
        </span>
      </div>

      {/* Group: Recording */}
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Recording</h3>

        {renderShortcutCard({
          bindingId: "recordToggleHotkey",
          label: "Record hotkey",
          description: settings.recordMode === "hold" ? "Hold to record. Release to transcribe." : "Press once to record and again to transcribe.",
          value: settings.recordToggleHotkey,
          defaultValue: DEFAULT_SETTINGS.recordToggleHotkey,
          onChange: (next) => {
            void onUpdateSettings({ recordToggleHotkey: next });
            onNotify("success", next ? `Record hotkey set to ${next}` : "Record hotkey cleared");
          },
        })}

        <div className="ow-sd-subcard ow-row ow-row--between ow-row--wrap">
          <div style={{ flex: "1 1 240px", minWidth: 0 }}>
            <div className="ow-row ow-row--wrap" style={{ fontSize: "13px", marginBottom: 4 }}>
              {settings.recordToggleHotkey && <span>Record <kbd className="ow-keycap">{shortcutLabel(settings.recordToggleHotkey)}</kbd></span>}
              {settings.cancelHotkey && <span>Cancel <kbd className="ow-keycap">{shortcutLabel(settings.cancelHotkey)}</kbd></span>}
            </div>
            <div role="status" className="ow-muted" style={{ fontSize: "12px" }}>
              {checking ? "Press a shortcut above within 10 seconds." :
               checkResult || (!globalEnabled ? "Turn on global hotkeys to test shortcuts." :
                 settings.recordToggleHotkey || settings.cancelHotkey
                   ? "Test a shortcut without turning on the microphone."
                   : "Assign Record or Cancel to test a shortcut.")}
            </div>
          </div>
          <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
            disabled={!globalEnabled || !(settings.recordToggleHotkey || settings.cancelHotkey)}
            onClick={() => checking ? cancelCheck() : void testShortcut()}>
            {checking ? "Cancel check" : "Check shortcut"}
          </button>
        </div>

        <div className="ow-sd-hotkey-card">
          <div className="ow-row ow-row--between ow-row--wrap" style={{ gap: "10px" }}>
            <div>
              <strong style={{ fontSize: "13px" }}>How the record hotkey activates</strong>
              <div className="ow-muted" style={{ fontSize: "12px" }}>
                Toggle starts and stops with each press. Push and hold records while the key is
                down.
              </div>
            </div>
            <select
              className="ow-select"
              aria-label="Record hotkey activation"
              style={{ width: "min(100%, 14rem)" }}
              value={settings.recordMode}
              onChange={(e) =>
                void onUpdateSettings({ recordMode: e.target.value as RecordingTriggerMode })
              }
            >
              <option value="toggle">Toggle</option>
              <option value="hold">Push and hold</option>
            </select>
          </div>
          {settings.recordMode === "hold" && (
            <div className="ow-row ow-row--between" style={{ paddingTop: "6px", borderTop: "1px solid var(--ow-border-subtle)" }}>
              <div>
                <strong style={{ fontSize: "12.5px" }}>Double-tap to keep recording</strong>
                <div className="ow-muted" style={{ fontSize: "11.5px" }}>
                  Tap twice quickly to lock recording hands-free until pressed again.
                </div>
              </div>
              <Switch
                checked={doubleTapKeep}
                onChange={setDoubleTapKeep}
                label="Double-tap to keep recording"
              />
            </div>
          )}
        </div>

        {renderShortcutCard({
          bindingId: "commandModeHotkey",
          label: "Command Mode",
          description: "Say how to rewrite the selected text, or what to write at the cursor.",
          value: settings.commandModeHotkey,
          defaultValue: DEFAULT_SETTINGS.commandModeHotkey,
          onChange: (next) => {
            void onUpdateSettings({ commandModeHotkey: next });
            onNotify("success", next ? `Command Mode set to ${next}` : "Command Mode cleared");
          },
        })}

        {renderShortcutCard({
          bindingId: "routeByVoiceHotkey",
          label: "Route by voice",
          description: 'Record, then send your words to the action they name, such as "Ask Claude…".',
          value: settings.routeByVoiceHotkey,
          defaultValue: DEFAULT_SETTINGS.routeByVoiceHotkey,
          onChange: (next) => void onUpdateSettings({ routeByVoiceHotkey: next }),
        })}

        {renderShortcutCard({
          bindingId: "cancelHotkey",
          label: "Cancel",
          description: "Discard a recording or interrupt transcription. When idle, stop an automatic Walkthrough write-up or pending actions.",
          value: settings.cancelHotkey,
          defaultValue: DEFAULT_SETTINGS.cancelHotkey,
          onChange: (next) => void onUpdateSettings({ cancelHotkey: next }),
        })}

        {renderShortcutCard({
          bindingId: "meetingToggleHotkey",
          label: "Meeting Mode",
          description: "Start or end Meeting Mode. Leave empty to disable this shortcut.",
          value: settings.meetingToggleHotkey,
          defaultValue: DEFAULT_SETTINGS.meetingToggleHotkey,
          onChange: (next) => {
            void onUpdateSettings({ meetingToggleHotkey: next });
            onNotify("success", next ? `Meeting Mode set to ${next}` : "Meeting Mode cleared");
          },
        })}
      </div>

      {/* Group: Dictation tools */}
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Dictation tools</h3>
        {renderShortcutCard({
          bindingId: "scratchpadHotkey",
          label: "Scratchpad",
          description: "Show or hide the floating Scratchpad.",
          value: settings.scratchpadHotkey,
          defaultValue: DEFAULT_SETTINGS.scratchpadHotkey,
          onChange: (next) => void onUpdateSettings({ scratchpadHotkey: next }),
        })}
        {renderShortcutCard({
          bindingId: "switchLanguageHotkey",
          label: "Switch language",
          description: "Move to the next language you dictate in.",
          value: settings.switchLanguageHotkey,
          defaultValue: DEFAULT_SETTINGS.switchLanguageHotkey,
          onChange: (next) => void onUpdateSettings({ switchLanguageHotkey: next }),
        })}
        {renderShortcutCard({
          bindingId: "pasteOriginalHotkey",
          label: "Paste original of last dictation",
          description: "Paste your dictation as you said it, before AI cleanup.",
          value: settings.pasteOriginalHotkey,
          defaultValue: DEFAULT_SETTINGS.pasteOriginalHotkey,
          onChange: (next) => void onUpdateSettings({ pasteOriginalHotkey: next }),
        })}
      </div>

      {/* Group: Walkthroughs */}
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Walkthroughs</h3>
        {renderShortcutCard({
          bindingId: "pasteWalkthroughHotkey",
          label: "Paste latest walkthrough",
          description: "Click your chat’s message box first. This pastes the newest completed PDF and its instructions for you to review before sending.",
          value: settings.pasteWalkthroughHotkey,
          defaultValue: DEFAULT_SETTINGS.pasteWalkthroughHotkey,
          onChange: (next) => void onUpdateSettings({ pasteWalkthroughHotkey: next }),
        })}
        {renderShortcutCard({
          bindingId: "walkthroughHotkey",
          label: "Start / finish walkthrough",
          description:
            "Start recording a walkthrough or finish the current one.",
          value: settings.walkthroughHotkey,
          defaultValue: DEFAULT_SETTINGS.walkthroughHotkey,
          onChange: (next) => {
            void onUpdateSettings({ walkthroughHotkey: next });
            onNotify(
              "success",
              next ? `Walkthrough shortcut set to ${next}` : "Walkthrough shortcut cleared"
            );
          },
        })}
        {renderShortcutCard({
          bindingId: "screenshotHotkey",
          label: "Screenshot",
          description: "Add a screenshot while recording a walkthrough. Otherwise, open it in Snap to annotate and copy.",
          value: settings.screenshotHotkey,
          defaultValue: DEFAULT_SETTINGS.screenshotHotkey,
          onChange: (next) => void onUpdateSettings({ screenshotHotkey: next }),
        })}
      </div>

      {/* Group: OpenWhisper */}
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">OpenWhisper</h3>
        {renderShortcutCard({
          bindingId: "toggleHotkey",
          label: "Enable or disable hotkeys",
          description: "Temporarily enable or disable every OpenWhisper hotkey.",
          value: settings.toggleHotkey,
          defaultValue: DEFAULT_SETTINGS.toggleHotkey,
          onChange: (next) => void onUpdateSettings({ toggleHotkey: next }),
        })}
        {renderShortcutCard({
          bindingId: "minimizeTrayHotkey",
          label: "Minimize to tray",
          description: "Hide the main window in the system tray.",
          value: settings.minimizeTrayHotkey,
          defaultValue: DEFAULT_SETTINGS.minimizeTrayHotkey,
          onChange: (next) => void onUpdateSettings({ minimizeTrayHotkey: next }),
        })}
      </div>

      <div className="ow-row" style={{ justifyContent: "flex-end" }}>
        <button
          type="button"
          className="ow-btn ow-btn--neutral ow-btn--sm"
          ref={resetTrigger}
          disabled={!!saving || resetting}
          onClick={() => {
            if (checking) cancelCheck();
            setResetError("");
            setResetOpen(true);
          }}
        >
          Reset to defaults
        </button>
      </div>

      {resetOpen && createPortal(<Modal open title="Reset hotkeys?" onClose={() => { if (!resetting) closeReset(); }}
        footer={<>
          <button type="button" className="ow-btn ow-btn--neutral" autoFocus
            disabled={resetting} onClick={closeReset}>Cancel</button>
          <button type="button" className="ow-btn ow-btn--danger"
            disabled={resetting} onClick={() => void reset()}>Reset hotkeys</button>
        </>}>
        <p>Put OpenWhisper’s own shortcuts back to the platform defaults?
          Profile, transform and action shortcuts stay as they are.</p>
        {resetError && <p role="alert" className="ow-hotkey-conflict">{resetError}</p>}
      </Modal>, document.body)}

      {shortcutGroups.map(group => {
        const rows = bindings?.[group.kind];
        return <section className="ow-sd-group" key={group.kind} aria-label={group.title + " shortcuts"}>
          <div className="ow-row ow-row--between ow-row--wrap">
            <h3 className="ow-sd-group__title">{group.title}</h3>
            <button type="button" className="ow-sd-link" onClick={() => onNavigate(group.dest)}>
              {group.link}
            </button>
          </div>
          <small className="ow-muted">{rows?.length === 0 ? group.empty : group.caption}</small>
          {rows?.map(row => renderShortcutCard({
            bindingId: group.kind + ":" + row.id,
            label: row.name,
            captureLabel: row.name + " shortcut",
            description: row.detail,
            note: row.hotkey && row.enabled === false ? "This action is turned off, so its shortcut does nothing." : undefined,
            value: row.hotkey,
            onChange: next => void setShortcut(group.kind, row, next),
          }))}
        </section>;
      })}
    </>
  );
}

// ---------------------------------------------------------------------------
// 29. API Keys (`api_keys`) — 1:1 matching settings_api_keys/saved reference PNG
// ---------------------------------------------------------------------------

const API_PROVIDERS: ReadonlyArray<{
  id: string;
  label: string;
  envVar: string;
  placeholder: string;
  usage: string;
  defaultBaseUrl?: string;
  noCatalog?: boolean;
}> = [
  {
    id: "openai",
    label: "OpenAI",
    envVar: "OPENAI_API_KEY",
    placeholder: "sk-…",
    usage:
      "Used for OpenAI speech transcription, OpenAI transcript cleanup, meeting intelligence, and optional cloud speaker identification.",
    defaultBaseUrl: "https://api.openai.com/v1",
  },
  {
    id: "anthropic",
    label: "Anthropic",
    envVar: "ANTHROPIC_API_KEY",
    placeholder: "sk-ant-…",
    usage: "Used for Claude AI transcript cleanup, Command Mode rewrites, and meeting notes.",
  },
  {
    id: "openrouter",
    label: "OpenRouter",
    envVar: "OPENROUTER_API_KEY",
    placeholder: "sk-or-v1-…",
    usage: "Used for OpenRouter models across AI cleanup, Fast Judgments, and Meeting Intelligence.",
    defaultBaseUrl: "https://openrouter.ai/api/v1",
  },
  {
    id: "google",
    label: "Google Gemini",
    envVar: "GEMINI_API_KEY",
    placeholder: "AIza…",
    usage: "Used for Gemini transcription, AI cleanup and meeting summaries.",
  },
  {
    id: "groq",
    label: "Groq",
    envVar: "GROQ_API_KEY",
    placeholder: "gsk_…",
    usage: "Used for Groq Whisper transcription, AI cleanup and meeting reports.",
  },
  {
    id: "opencode_go",
    label: "OpenCode Go",
    envVar: "OPENCODE_GO_API_KEY",
    placeholder: "OpenCode Go API key",
    usage: "Used for OpenCode Go text models.",
  },
  {
    id: "opencode_zen",
    label: "OpenCode Zen",
    envVar: "OPENCODE_ZEN_API_KEY",
    placeholder: "OpenCode Zen API key",
    usage: "Used for OpenCode Zen text models.",
  },
  {
    id: "assemblyai",
    label: "AssemblyAI",
    envVar: "ASSEMBLYAI_API_KEY",
    placeholder: "AssemblyAI API key",
    usage: "Used for cleaned or verbatim transcription with the AssemblyAI Dictation API.",
  },
  {
    id: "cohere",
    label: "Cohere",
    envVar: "COHERE_API_KEY",
    placeholder: "Cohere API key",
    usage: "Used for speech transcription with Cohere Transcribe.",
  },
  {
    id: "typesafe",
    label: "TypeSafe",
    envVar: "TYPESAFE_API_KEY",
    placeholder: "ts_…",
    usage: "Used for Fast Judgments live meeting checks and voice routing.",
  },
];

export function ApiKeysPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { apiKeyStatuses, onNotify, setApiKeyStatuses } = ctx;
  const [service] = useState(() => ctx.settings.selectedBackend === "openai_api"
    ? ctx.settings.speechEndpointId : "openai");
  const [selectedId, setSelectedId] = useState(() =>
    API_PROVIDERS.find(p => p.id === (service === "gemini" ? "google" : service))?.id ?? "");
  const [keyInput, setKeyInput] = useState("");
  const [providers, setProviders] = useState(API_PROVIDERS);
  useEffect(() => {
    let active = true;
    void Promise.all([listTextEndpoints(), speechEndpointChoices(), listApiKeyStatus()]).then(([entries, speech, statuses]) => {
      if (!active) return;
      setApiKeyStatuses(statuses);
      setProviders([...API_PROVIDERS, ...entries.filter(ep => ep.apiKeyEnv).map(ep => ({
        id: ep.id, label: ep.name, envVar: ep.apiKeyEnv, placeholder: "API key",
        usage: "Used for AI cleanup and meeting intelligence.", defaultBaseUrl: ep.baseUrl,
      })), ...speech.flatMap(ep => ep.credentialProvider ? [{
        id: ep.credentialProvider, label: ep.name + " speech", envVar: ep.apiKeyEnv,
        placeholder: "Speech server key", noCatalog: !ep.discovery,
        usage: "This saved key is used only for " + ep.baseUrl + "." +
          (ep.discovery ? " Test requests the model list without sending audio." : " This server checks keys during transcription."),
      }] : [])]);
      setSelectedId(current => current || speech.find(ep => ep.id === service)?.credentialProvider || "openai");
    }).catch(err => {
      if (active) {
        setSelectedId(current => current || "openai");
        onNotify("error", String(err));
      }
    });
    return () => { active = false; };
  }, [onNotify, service, setApiKeyStatuses]);
  const [showKey, setShowKey] = useState(false);
  const [busy, setBusy] = useState(false);
  const [verifyResult, setVerifyResult] = useState<ApiKeyVerifyResult | null>(null);
  const [removeConfirmOpen, setRemoveConfirmOpen] = useState(false);

  const provider = providers.find((p) => p.id === selectedId);
  if (!provider) return <p className="ow-muted" role="status">Loading saved credentials…</p>;
  const status = apiKeyStatuses.find((s) => s.provider.toLowerCase() === provider.id);
  const configured = Boolean(status?.configured);
  const sourceLabel = status?.source || "none";

  const handleSave = async () => {
    if (!keyInput.trim() || busy) return;
    setBusy(true);
    try {
      const res = await setApiKey(provider.id, keyInput.trim());
      if (res.ok) {
        setKeyInput("");
        setVerifyResult(null);
        ctx.setApiKeyStatuses(await listApiKeyStatus());
        onNotify("success", `Saved ${provider.label} key in OS Credential Manager`);
      } else {
        onNotify("error", `Could not store ${provider.label} API key`);
      }
    } catch (err) {
      onNotify("error", `Failed to save key: ${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleTest = async () => {
    if (busy) return;
    setBusy(true);
    try {
      if (keyInput.trim()) {
        const saved = await setApiKey(provider.id, keyInput.trim());
        if (!saved.ok) throw Error("Could not store this API key.");
        ctx.setApiKeyStatuses(await listApiKeyStatus());
        setKeyInput("");
      }
      const res = await verifyApiKey(provider.id);
      setVerifyResult(res);
      onNotify(res.valid ? "success" : "warning", res.message);
    } catch (err) {
      const fallback: ApiKeyVerifyResult = {
        valid: false,
        message: `Verification failed: ${String(err)}`,
      };
      setVerifyResult(fallback);
      onNotify("error", fallback.message);
    } finally {
      setBusy(false);
    }
  };

  const handleRemove = async () => {
    setRemoveConfirmOpen(false);
    setBusy(true);
    try {
      await deleteApiKey(provider.id);
      ctx.setApiKeyStatuses(await listApiKeyStatus());
      setVerifyResult(null);
      onNotify("info", `Removed ${provider.label} key from OS Credential Manager`);
    } catch (err) {
      onNotify("error", `Failed to remove key: ${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <SettingTile
        icon={<KeyRound size={17} className="ow-ic-blue" />}
        title="Credential"
        description="Choose the provider whose key you want to save or test."
      >
        <select
          className="ow-select"
          aria-label="Credential provider"
          disabled={busy}
          value={selectedId}
          onChange={(e) => {
            setSelectedId(e.target.value);
            setKeyInput("");
            setShowKey(false);
            setVerifyResult(null);
          }}
        >
          {providers.map((p) => {
            const st = apiKeyStatuses.find((s) => s.provider.toLowerCase() === p.id);
            return (
              <option key={p.id} value={p.id}>
                {p.label} · {p.envVar} {st?.source === "env" ? "(Environment)" : st?.configured ? "(Saved)" : ""}
              </option>
            );
          })}
        </select>

        <div
          className="ow-row"
          style={{
            gap: "8px",
            marginTop: "6px",
            fontSize: "13px",
            color: configured ? "var(--ow-success-text)" : "var(--ow-warning-text)",
          }}
        >
          {configured ? <CheckCircle2 size={15} /> : <Info size={15} />}
          <span>
            {sourceLabel === "env" ? "Using the environment variable." : configured
              ? `Saved in OS Credential Manager (${sourceLabel}) · ••••••••`
              : "No key set."}
          </span>
        </div>

        <div className="ow-muted" style={{ fontSize: "12px", marginTop: "2px", overflowWrap: "anywhere" }}>
          {provider.usage}
        </div>
      </SettingTile>

      <SettingTile
        icon={<KeyRound size={17} className="ow-ic-blue" />}
        title="Add or replace a key"
        description="Encrypted by your operating system credential store (Windows Credential Manager / macOS Keychain / Secret Service). Saved keys never enter settings JSON, logs, or backups."
      >
        <div className="ow-row" style={{ gap: "8px" }}>
          <input
            type={showKey ? "text" : "password"}
            autoComplete="off"
            className={`ow-input ${keyInput ? "ow-mono" : ""}`}
            style={keyInput ? { letterSpacing: "0.06em" } : undefined}
            placeholder={`Paste a ${provider.label} key to save or test (${provider.placeholder})`}
            value={keyInput}
            onChange={(e) => setKeyInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void handleSave();
            }}
          />
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            style={{ minWidth: "80px" }}
            onClick={() => setShowKey((v) => !v)}
          >
            {showKey ? <EyeOff size={13} /> : <Eye size={13} />}
            {showKey ? "Hide" : "Show"}
          </button>
        </div>

        {provider.defaultBaseUrl && (
          <p className="ow-muted" style={{overflowWrap: "anywhere"}}>
            Verification server <span className="ow-mono">{provider.defaultBaseUrl}</span>
          </p>
        )}

        <div className="ow-row ow-row--between ow-row--wrap" style={{ marginTop: "8px", gap: "8px" }}>
          <div className="ow-row" style={{ gap: "8px" }}>
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              style={{ minWidth: "110px" }}
              disabled={busy || !keyInput.trim()}
              onClick={() => void handleSave()}
            >
              Save key
            </button>
            {!provider.noCatalog && <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              style={{ minWidth: "84px" }}
              disabled={busy || (!configured && !keyInput.trim())}
              onClick={() => void handleTest()}
            >
              Test
            </button>}
          </div>
          <button
            type="button"
            className="ow-btn ow-btn--danger ow-btn--sm"
            disabled={busy || !configured || sourceLabel === "env"}
            onClick={() => setRemoveConfirmOpen(true)}
          >
            <Trash2 size={13} />
            Remove saved key
          </button>
        </div>

        {verifyResult && (
          <div
            style={{
              marginTop: "6px",
              fontSize: "12.5px",
              color: verifyResult.valid ? "var(--ow-success-text)" : "var(--ow-danger-text)",
            }}
          >
            {verifyResult.message}
            {verifyResult.modelsCount !== undefined
              ? ` (${verifyResult.modelsCount} models available)`
              : ""}
          </div>
        )}
      </SettingTile>

      <Modal
        open={removeConfirmOpen}
        title={`Remove saved ${provider.label} key?`}
        subtitle="The key will be deleted from your operating system credential store."
        onClose={() => setRemoveConfirmOpen(false)}
        footer={
          <>
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              onClick={() => setRemoveConfirmOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--danger"
              onClick={() => void handleRemove()}
            >
              Remove key
            </button>
          </>
        }
      >
        <p className="ow-muted" style={{ fontSize: "13px" }}>
          Features using {provider.label} will stop working until you add a new key or configure{" "}
          <code className="ow-kbd">{provider.envVar}</code> in your environment.
        </p>
      </Modal>
    </>
  );
}

// ---------------------------------------------------------------------------
// 30. Developer Options (`advanced`)
// ---------------------------------------------------------------------------

export function DeveloperPage({ ctx }: {
  ctx: Pick<SettingsSharedContext, "settings" | "onUpdateSettings" | "diagnostics" | "core" | "onPatchCore">;
}) {
  const { settings, onUpdateSettings, diagnostics, core, onPatchCore } = ctx;

  return (
    <>
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Meeting re-transcription</h3>
        <SettingTile
          icon={<Shield size={17} className="ow-ic-blue" />}
          title="Keep the live transcript if re-transcription is much shorter"
          description="Keep the original if a final pass or retry has fewer than 80% of its words."
          checked={core.meeting_redecode_coverage_guard}
          onCheckedChange={(v) => void onPatchCore({ meeting_redecode_coverage_guard: v })}
        />
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Developer</h3>
        <SettingTile
          icon={<Sliders size={17} className="ow-ic-slate" />}
          title="Developer mode"
          description="Reveal runtime diagnostics, schema versions, keyring backend info, and demo meeting tools."
          checked={settings.developerMode}
          onCheckedChange={(v) => void onUpdateSettings({ developerMode: v })}
        >
          {settings.developerMode && diagnostics && (
            <div className="ow-sd-code-box" style={{ marginTop: "6px", lineHeight: 1.55 }}>
              <div>
                Version: {diagnostics.version} ({diagnostics.platform}) · Packaged:{" "}
                {diagnostics.packaged ? "yes" : "no"}
              </div>
              <div>Data root: {diagnostics.dataRoot}</div>
              <div>
                DB: {diagnostics.dbSizeMb} MB ({diagnostics.databaseOpen ? "open" : "closed"}, schema
                v{diagnostics.schemaVersion})
              </div>
              <div>
                Keyring: {diagnostics.credentialBackend} (
                {diagnostics.credentialAvailable ? "ready" : "unavailable"}) · Staged restarts:{" "}
                {diagnostics.stagedRestartsPending}
              </div>
              {(diagnostics.installedComponents ?? []).length > 0 && (
                <div>Components: {diagnostics.installedComponents.join(", ")}</div>
              )}
              {(diagnostics.bootstrapWarnings ?? []).length > 0 && (
                <div style={{ color: "var(--ow-warning-text)" }}>
                  Warnings: {diagnostics.bootstrapWarnings.join(" · ")}
                </div>
              )}
            </div>
          )}
        </SettingTile>
      </div>
    </>
  );
}
