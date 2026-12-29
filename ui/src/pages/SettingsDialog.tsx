import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type JSX,
  type ReactNode,
} from "react";
import {
  ChevronDown,
  ChevronRight,
  Download,
  Home,
  Mic,
  Search,
  Sliders,
  Users,
  Wand2,
  X,
  Zap,
} from "lucide-react";
import { Badge, Modal, RemotePairModal, StatusBanner } from "../components";
import { formatBytes } from "../lib/format";
import {
  downloadComponent,
  getBackupStatus,
  type BackupStatus,
  getDiagnosticsSummary,
  getRemoteStatus,
  getRuntimeStatus,
  getServerStatuses,
  listApiKeyStatus,
  listAudioDevices,
  listComponents,
  listSpeechModels,
  removeComponent,
  subscribeEvent,
  type ApiKeyStatus,
  type AppSettings,
  type AudioDevice,
  type ComponentInfo,
  type DiagnosticsSummary,
  type DownloadProgressEvent,
  type RemoteStatusInfo,
  type RuntimeStatus,
  type ServerStatuses,
  type SpeechModelInfo,
  type UpdateCheckResult,
  DEFAULT_CORE_SETTINGS,
  getCoreSettings,
  patchCoreSettings,
  type CoreSettings,
} from "../lib/ipc";
import {
  SETTINGS_CHAPTERS,
  SETTINGS_DESTINATIONS,
  getDestinationMeta,
  resolveSettingsDestination,
  settingsProfileId,
  searchSettingsIndex,
  type SettingsChapterId,
  type SettingsDestinationId,
  type SettingsNotifyKind,
  type SettingsSearchHit,
  type SettingsSharedContext,
} from "./settings/destinations";
import { SettingsHome } from "./settings/SettingsHome";
import {
  CleanupPage,
  RecordingPage,
  RemoteEnginePage,
  VoiceModelPage,
  WalkthroughsSettingsPage,
} from "./settings/DictationPages";
import {
  CleanupProfilesPage,
  CleanupRulesPage,
  CommandsPage,
  DictionaryPage,
  SnippetsPage,
  StylesPage,
} from "./settings/PersonalizePages";
import { McpPage } from "./settings/AutomatePages";
import { ActionsPage } from "./settings/ActionsPage";
import { PluginsPage } from "./settings/PluginsPage";
import { HooksPage } from "./settings/HooksPage";
import {
  MeetingAfterPage,
  MeetingCallsPage,
  MeetingDashboardPage,
  MeetingFastPage,
  MeetingIntelligencePage,
  MeetingVoicePage,
} from "./settings/MeetingPages";
import {
  BackupPage,
  DownloadsPage,
  HostModePage,
  StoragePage,
} from "./settings/ModelsStoragePages";
import {
  ApiKeysPage,
  AppearancePage,
  DeveloperPage,
  GeneralPage,
  HotkeysPage,
} from "./settings/AppSystemPages";
import "./settings/settingsDialog.css";

export interface SettingsDialogProps {
  open: boolean;
  initialDestination?: string;
  settings: AppSettings;
  updateInfo: UpdateCheckResult | null;
  setUpdateInfo: (result: UpdateCheckResult) => void;
  onClose: () => void;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onResetSettings: () => Promise<void>;
  onOpenGuidedSetup: () => void;
  onOpenStats: () => void;
  onNotify: (kind: SettingsNotifyKind, message: string) => void;
}

const CHAPTER_ICONS: Record<SettingsChapterId, ReactNode> = {
  dictation: <Mic size={16} className="ow-ic-blue" />,
  personalize: <Wand2 size={16} className="ow-ic-purple" />,
  automate: <Zap size={16} className="ow-ic-green" />,
  meetings: <Users size={16} className="ow-ic-amber" />,
  models_storage: <Download size={16} className="ow-ic-blue" />,
  app: <Sliders size={16} className="ow-ic-slate" />,
};

export function SettingsDialog({
  open,
  initialDestination,
  settings,
  updateInfo,
  setUpdateInfo,
  onClose: closeDialog,
  onUpdateSettings,
  onResetSettings,
  onOpenGuidedSetup,
  onOpenStats,
  onNotify,
}: SettingsDialogProps): JSX.Element | null {
  const leaveAction = useRef<null | ((leave: () => void) => void)>(null);
  const leaveProfile = useRef<null | ((leave: () => void, closing: boolean) => void)>(null);
  const onClose = useCallback(() => {
    const finish = () => {
      if (leaveProfile.current) leaveProfile.current(closeDialog, true);
      else closeDialog();
    };
    if (leaveAction.current) leaveAction.current(finish);
    else finish();
  }, [closeDialog]);
  const [destination, setDestination] = useState<SettingsDestinationId>(() =>
    resolveSettingsDestination(initialDestination)
  );
  const [expandedChapter, setExpandedChapter] = useState<SettingsChapterId | null>(() => {
    const resolved = resolveSettingsDestination(initialDestination);
    return getDestinationMeta(resolved).chapter;
  });

  // Rail instant filter & Ctrl+K Search Palette
  const [railFilter, setRailFilter] = useState("");
  const [settingTarget, setSettingTarget] = useState("");
  const railFilterRef = useRef<HTMLInputElement | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [paletteQuery, setPaletteQuery] = useState("");
  const [paletteIndex, setPaletteIndex] = useState(0);
  const paletteInputRef = useRef<HTMLInputElement | null>(null);

  // Shared backend state
  const [devices, setDevices] = useState<AudioDevice[]>([]);
  const [models, setModels] = useState<SpeechModelInfo[]>([]);
  const [runtime, setRuntime] = useState<RuntimeStatus | null>(null);
  const [components, setComponents] = useState<ComponentInfo[]>([]);
  const [downloadProgress, setDownloadProgress] = useState<Record<string, DownloadProgressEvent>>(
    {}
  );
  const [remoteStatus, setRemoteStatus] = useState<RemoteStatusInfo | null>(null);
  const [serverStatuses, setServerStatuses] = useState<ServerStatuses | null>(null);
  const [apiKeyStatuses, setApiKeyStatuses] = useState<ApiKeyStatus[]>([]);
  const [diagnostics, setDiagnostics] = useState<DiagnosticsSummary | null>(null);

  // Nested modals managed by shell
  const [remoteModalOpen, setRemoteModalOpen] = useState(false);
  const [hfConsentComponent, setHfConsentComponent] = useState<ComponentInfo | null>(null);
  const [componentBusy, setComponentBusy] = useState<Record<string, boolean>>({});

  // Sync destination when dialog opens or initialDestination changes
  useEffect(() => {
    if (!open) return;
    setRailFilter("");
    setSettingTarget(initialDestination === "remote_models" ? "Manage host models" : "");
    setPaletteOpen(false);
    const resolved = resolveSettingsDestination(initialDestination);
    setDestination(resolved);
    const ch = getDestinationMeta(resolved).chapter;
    if (ch) setExpandedChapter(ch);
  }, [open, initialDestination]);

  const navigateTo = useCallback((dest: SettingsDestinationId, target = "") => {
    const changePage = () => {
      setSettingTarget(target);
      setDestination(dest);
      const ch = getDestinationMeta(dest).chapter;
      if (ch) setExpandedChapter(ch);
    };
    if (dest !== "actions" && leaveAction.current) leaveAction.current(changePage);
    else if (dest !== "cleanup_profiles" && leaveProfile.current) leaveProfile.current(changePage, false);
    else changePage();
  }, []);

  const refreshAll = useCallback(async () => {
    try {
      const [devs, mods, rt, rem, diag, keys, comps, srvs] = await Promise.all([
        listAudioDevices(),
        listSpeechModels(),
        getRuntimeStatus(),
        getRemoteStatus(),
        getDiagnosticsSummary(),
        listApiKeyStatus(),
        listComponents(),
        getServerStatuses(),
      ]);
      setDevices(devs);
      setModels(mods);
      setRuntime(rt);
      setRemoteStatus(rem);
      setDiagnostics(diag);
      setApiKeyStatuses(keys);
      setComponents(comps);
      setServerStatuses(srvs);
    } catch (err) {
      onNotify("error", `Failed to load settings status: ${String(err)}`);
    }
  }, [onNotify]);

  const [backup, setBackup] = useState<BackupStatus | null>(null);
  useEffect(() => {
    if (!open) return;
    let active = true;
    let changed = false;
    const listener = subscribeEvent("backup:changed", next => {
      changed = true;
      if (active) setBackup(next);
    });
    void listener.then(() => getBackupStatus()).then(next => {
      if (active && !changed) setBackup(next);
    }).catch(err => {
      if (active && !changed) onNotify("error", String(err));
    });
    return () => { active = false; void listener.then(off => off()); };
  }, [open, onNotify]);

  // Reset and backup import replace the whole document, so follow `settings` too.
  const [core, setCore] = useState<CoreSettings>(DEFAULT_CORE_SETTINGS);
  useEffect(() => {
    if (!open) return;
    let active = true;
    getCoreSettings()
      .then((loaded) => active && setCore(loaded))
      .catch((err) => onNotify("error", `Could not load settings: ${String(err)}`));
    return () => {
      active = false;
    };
  }, [open, settings, onNotify]);

  useEffect(() => {
    if (!open) return;
    void refreshAll();
  }, [open, settings.selectedBackend, settings.selectedModelId, settings.computeDevice, refreshAll]);

  // Live download progress subscription while SettingsDialog is open
  useEffect(() => {
    if (!open) return;
    let active = true;
    let unlisten: (() => void) | null = null;
    void subscribeEvent("download:progress", (ev) => {
      if (!active || !ev?.id) return;
      setDownloadProgress((prev) => ({ ...prev, [ev.id]: ev }));
      if (
        ev.percent >= 100 ||
        ev.status === "installed" ||
        ev.status === "staged" ||
        ev.status === "error"
      ) {
        void Promise.all([listComponents(), listSpeechModels(), getRuntimeStatus()])
          .then(([c, m, rt]) => {
            if (active) setRuntime(rt);
            if (active) {
              setComponents(c);
              setModels(m);
            }
          })
          .catch(() => {});
      }
    }).then((fn) => {
      if (!active) fn();
      else unlisten = fn;
    });
    return () => {
      active = false;
      unlisten?.();
    };
  }, [open]);

  // Keyboard shortcuts: Ctrl+K (Search Palette), Ctrl+F (Rail Filter), Esc (Close)
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      if (mod && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPaletteOpen((v) => !v);
        setPaletteQuery("");
        setPaletteIndex(0);
        return;
      }
      if (mod && e.key.toLowerCase() === "f") {
        e.preventDefault();
        const filter = railFilterRef.current;
        if (!paletteOpen && filter?.getClientRects().length) {
          filter.focus();
          filter.select();
        } else {
          setPaletteOpen(true);
          setPaletteQuery("");
          setPaletteIndex(0);
        }
        return;
      }
      if (e.key === "Escape") {
        if (paletteOpen) {
          e.preventDefault();
          setPaletteOpen(false);
          return;
        }
        if (remoteModalOpen || hfConsentComponent) {
          return;
        }
        // A dialog opened by a page closes first.
        if (document.querySelector(".ow-modal-backdrop")) return;
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, paletteOpen, remoteModalOpen, hfConsentComponent, onClose]);

  useEffect(() => {
    if (paletteOpen) {
      window.setTimeout(() => paletteInputRef.current?.focus(), 0);
    }
  }, [paletteOpen]);

  const executeDownloadComponent = useCallback(
    async (comp: ComponentInfo, hfConsentAccepted: boolean) => {
      setComponentBusy((prev) => ({ ...prev, [comp.id]: true }));
      try {
        const res = await downloadComponent(comp.id, hfConsentAccepted);
        onNotify(res.started ? "success" : "warning", res.message);
        const [comps, mods] = await Promise.all([listComponents(), listSpeechModels()]);
        setComponents(comps);
        setModels(mods);
      } catch (err) {
        onNotify("error", `Download failed: ${String(err)}`);
      } finally {
        setComponentBusy((prev) => ({ ...prev, [comp.id]: false }));
      }
    },
    [onNotify]
  );

  const handleRequestComponentDownload = useCallback(
    (comp: ComponentInfo) => {
      if (comp.kind === "model" && settings.hfAccessPolicy === "offline") {
        onNotify("warning", "Hugging Face download policy is set to Offline only.");
        return;
      }
      if (comp.kind === "model" && settings.hfAccessPolicy === "ask") {
        setHfConsentComponent(comp);
        return;
      }
      void executeDownloadComponent(comp, true);
    },
    [settings.hfAccessPolicy, onNotify, executeDownloadComponent]
  );

  const handleRemoveComponent = useCallback(
    async (comp: ComponentInfo) => {
      setComponentBusy((prev) => ({ ...prev, [comp.id]: true }));
      try {
        const res = await removeComponent(comp.id);
        onNotify(res.removed ? "info" : "warning", res.message);
        const [comps, mods] = await Promise.all([listComponents(), listSpeechModels()]);
        setComponents(comps);
        setModels(mods);
      } catch (err) {
        onNotify("error", `Remove failed: ${String(err)}`);
      } finally {
        setComponentBusy((prev) => ({ ...prev, [comp.id]: false }));
      }
    },
    [onNotify]
  );

  // Dynamic rail captions showing live values for key pages
  const railCaptions = useMemo<Partial<Record<SettingsDestinationId, string>>>(() => {
    const installedCount = models.filter((m) => m.installed).length;
    const totalMb = models.filter((m) => m.installed).reduce((s, m) => s + m.sizeMb, 0);
    const keyCount = apiKeyStatuses.filter((k) => k.configured).length;
    return {
      voice_model: settings.selectedBackend.startsWith("parakeet") ? settings.selectedModelId : settings.selectedBackend,
      cleanup: settings.cleanupEnabled ? `${settings.cleanupLevel} · ${settings.cleanupProvider}` : "Off",
      remote_engine: remoteStatus?.hostModeEnabled ? `Sharing · ${remoteStatus.connectedClients.length} paired`
        : remoteStatus?.pairedHostName || settings.remotePairedHost ? `Paired · ${remoteStatus?.pairedHostName || settings.remotePairedHost}` : "Off",
      mcp: serverStatuses?.mcpServer.running ? `On · :${settings.mcpPort}` : "Off",
      downloads: `${installedCount} of ${models.length} · ${totalMb} MB`,
      backup: !backup ? "…" : backup.frequency === "off" ? "Manual" : `Auto (${backup.frequency})`,
      appearance: `${settings.themeMode} · ${settings.fontScale}%`,
      hotkeys: settings.recordToggleHotkey || "Unassigned",
      api_keys: `${keyCount} configured`,
    };
  }, [models, apiKeyStatuses, settings, remoteStatus, serverStatuses, backup]);

  // Filtered rail destinations when user types in the left rail search input
  const filteredRailDestinations = useMemo(() => {
    const q = railFilter.trim().toLowerCase();
    if (!q) return null;
    return SETTINGS_DESTINATIONS.filter(
      (d) =>
        d.label.toLowerCase().includes(q) ||
        d.title.toLowerCase().includes(q) ||
        d.subtitle.toLowerCase().includes(q) ||
        d.settingTitles.some((t) => t.toLowerCase().includes(q)) ||
        d.keywords.some((kw) => kw.toLowerCase().includes(q))
    );
  }, [railFilter]);

  // Search palette grouped results
  const paletteResults = useMemo(
    () => searchSettingsIndex(paletteQuery, models, components),
    [paletteQuery, models, components]
  );

  const flatPaletteHits = useMemo<SettingsSearchHit[]>(
    () => [...paletteResults.settings, ...paletteResults.models, ...paletteResults.help],
    [paletteResults]
  );

  if (!open) return null;

  const activeMeta = getDestinationMeta(destination);

  const ctx: SettingsSharedContext = {
    backup,
    setBackup,
    settings,
    onUpdateSettings,
    core,
    onPatchCore: async (patch) => {
      try {
        setCore(await patchCoreSettings(patch));
      } catch (err) {
        onNotify("error", `Could not save this setting: ${String(err)}`);
      }
    },
    onResetSettings,
    onOpenGuidedSetup,
    onOpenStats,
    onNavigate: navigateTo,
    onNotify,
    devices,
    models,
    runtime,
    components,
    downloadProgress,
    remoteStatus,
    serverStatuses,
    apiKeyStatuses,
    updateInfo,
    diagnostics,
    refreshAll,
    setRemoteStatus,
    setServerStatuses,
    setApiKeyStatuses,
    setComponents,
    setModels,
    setUpdateInfo,
    onOpenRemoteModal: () => setRemoteModalOpen(true),
    onRequestComponentDownload: handleRequestComponentDownload,
    onRemoveComponent: handleRemoveComponent,
    componentBusy,
  };

  const renderPage = (): ReactNode => {
    switch (destination) {
      case "overview":
        return <SettingsHome ctx={ctx} />;
      // Chapter 1: Dictation
      case "recording":
        return <RecordingPage ctx={ctx} />;
      case "voice_model":
        return <VoiceModelPage ctx={ctx} />;
      case "cleanup":
        return <CleanupPage ctx={ctx} />;
      case "remote_engine":
        return <RemoteEnginePage key={settingTarget} ctx={ctx} target={settingTarget} />;
      case "walkthroughs":
        return <WalkthroughsSettingsPage ctx={ctx} />;
      // Chapter 2: Personalize
      case "dictionary":
        return <DictionaryPage ctx={ctx} />;
      case "snippets":
        return <SnippetsPage ctx={ctx} />;
      case "styles":
        return <StylesPage ctx={ctx} />;
      case "cleanup_rules":
        return <CleanupRulesPage ctx={ctx} />;
      case "commands":
        return <CommandsPage ctx={ctx} />;
      // Chapter 3: Automate
      case "actions":
        return <ActionsPage ctx={ctx} leave={leaveAction} />;
      case "hooks":
        return <HooksPage ctx={ctx} />;
      case "plugins":
        return <PluginsPage ctx={ctx} />;
      case "mcp":
        return <McpPage ctx={ctx} />;
      // Chapter 4: Meeting Mode
      case "meeting_voice":
        return <MeetingVoicePage ctx={ctx} />;
      case "meeting_calls":
        return <MeetingCallsPage ctx={ctx} />;
      case "meeting_intelligence":
        return <MeetingIntelligencePage ctx={ctx} />;
      case "meeting_fast":
        return <MeetingFastPage ctx={ctx} />;
      case "meeting_after":
        return <MeetingAfterPage ctx={ctx} />;
      case "meeting_dashboard":
        return <MeetingDashboardPage ctx={ctx} />;
      // Chapter 5: Models & Storage
      case "downloads":
        return <DownloadsPage key={settingTarget} ctx={ctx} target={settingTarget} />;
      case "storage":
        return <StoragePage ctx={ctx} />;
      case "host_mode":
        return <HostModePage ctx={ctx} />;
      case "backup":
        return <BackupPage ctx={ctx} />;
      // Chapter 6: App
      case "general":
        return <GeneralPage ctx={ctx} />;
      case "appearance":
        return <AppearancePage ctx={ctx} />;
      case "hotkeys":
        return <HotkeysPage ctx={ctx} />;
      case "api_keys":
        return <ApiKeysPage ctx={ctx} />;
      case "advanced":
        return <DeveloperPage ctx={ctx} />;
    }
  };

  return (
    <div
      className="ow-sd-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="OpenWhisper Settings"
      onClick={onClose}
    >
      <div className="ow-sd-window" data-page={destination} onClick={(e) => e.stopPropagation()}>
        {/* Top View Header */}
        <header className="ow-sd-header">
          <div className="ow-sd-header__brand">
            <span className="ow-sd-header__icon" aria-hidden="true">
              <Mic size={17} />
            </span>
            <span className="ow-sd-header__app">OpenWhisper</span>
            <span className="ow-sd-header__label">Settings</span>
            <div className="ow-sd-choose">
              <select
                aria-label="Choose a settings page"
                value={destination}
                onChange={(event) => {
                  setRailFilter("");
                  navigateTo(event.currentTarget.value as SettingsDestinationId);
                }}
              >
                <option value="overview">Home</option>
                {SETTINGS_CHAPTERS.map(chapter => (
                  <optgroup key={chapter.id} label={chapter.label}>
                    {chapter.destinations.map(id => (
                      <option key={id} value={id}>{getDestinationMeta(id).label}</option>
                    ))}
                  </optgroup>
                ))}
              </select>
              <ChevronDown size={14} aria-hidden="true" />
            </div>
          </div>

          <button
            type="button"
            aria-label="Search settings, models and help"
            className="ow-sd-search-trigger"
            onClick={() => {
              setPaletteOpen(true);
              setPaletteQuery("");
              setPaletteIndex(0);
            }}
          >
            <span className="ow-sd-search-trigger__left">
              <Search size={14} />
              <span className="ow-sd-search-trigger__text">
                Search every setting, model and help note
              </span>
            </span>
            <span className="ow-sd-keycap">Ctrl+K</span>
          </button>
        </header>

        {/* Main Split Body */}
        <div className="ow-sd-body">
          {/* Left Navigation Rail */}
          <nav className="ow-sd-rail" aria-label="Settings navigation">
            <div className="ow-sd-rail__filter">
              <Search size={13} className="ow-sd-rail__filter-icon" />
              <input
                ref={railFilterRef}
                type="text"
                className="ow-sd-rail__filter-input"
                placeholder="Filter settings (Ctrl+F)"
                value={railFilter}
                onChange={(e) => setRailFilter(e.target.value)}
              />
              {railFilter && (
                <button
                  type="button"
                  className="ow-sd-rail__filter-clear"
                  aria-label="Clear filter"
                  onClick={() => setRailFilter("")}
                >
                  <X size={12} />
                </button>
              )}
            </div>

            {filteredRailDestinations ? (
              <div style={{ display: "flex", flexDirection: "column", gap: "2px" }}>
                {filteredRailDestinations.length === 0 ? (
                  <div className="ow-muted" style={{ fontSize: "12px", padding: "10px 8px" }}>
                    No matching settings
                  </div>
                ) : (
                  filteredRailDestinations.map((dest) => (
                    <button
                      key={dest.id}
                      type="button"
                      className={`ow-sd-rail__item ${
                        destination === dest.id ? "ow-sd-rail__item--active" : ""
                      }`}
                      onClick={() => {
                        navigateTo(dest.id, railFilter);
                        setRailFilter("");
                      }}
                    >
                      <div style={{ minWidth: 0, overflow: "hidden" }}>
                        <div style={{ fontSize: "13px" }}>{dest.label}</div>
                        {dest.chapterLabel && (
                          <div className="ow-sd-rail__child-caption">{dest.chapterLabel}</div>
                        )}
                      </div>
                    </button>
                  ))
                )}
              </div>
            ) : (
              <>
                {/* Top-level Home */}
                <button
                  type="button"
                  className={`ow-sd-rail__item ${
                    destination === "overview" ? "ow-sd-rail__item--active" : ""
                  }`}
                  onClick={() => navigateTo("overview")}
                >
                  <span className="ow-sd-rail__item-left">
                    <Home size={16} className="ow-ic-blue" />
                    <span>Home</span>
                  </span>
                </button>

                {/* 6 Collapsible Chapters */}
                {SETTINGS_CHAPTERS.map((chapter) => {
                  const isOpen = expandedChapter === chapter.id;
                  const chapterActive = activeMeta.chapter === chapter.id;
                  return (
                    <div key={chapter.id}>
                      <button
                        type="button"
                        className={`ow-sd-rail__item ${
                          chapterActive ? "ow-sd-rail__item--active" : ""
                        }`}
                        onClick={() => {
                          if (isOpen && chapterActive) {
                            setExpandedChapter(null);
                          } else {
                            if (chapterActive) setExpandedChapter(chapter.id);
                            else navigateTo(chapter.destinations[0]);
                          }
                        }}
                      >
                        <span className="ow-sd-rail__item-left">
                          {CHAPTER_ICONS[chapter.id]}
                          <span>{chapter.label}</span>
                        </span>
                        {isOpen ? (
                          <ChevronDown size={14} className="ow-sd-rail__chevron" />
                        ) : (
                          <ChevronRight size={14} className="ow-sd-rail__chevron" />
                        )}
                      </button>

                      {isOpen && (
                        <div className="ow-sd-rail__children">
                          {chapter.destinations.map((destId) => {
                            const meta = getDestinationMeta(destId);
                            const caption = railCaptions[destId];
                            const selected = destination === destId;
                            return (
                              <button
                                key={destId}
                                type="button"
                                className={`ow-sd-rail__child ${
                                  selected ? "ow-sd-rail__child--active" : ""
                                }`}
                                onClick={() => navigateTo(destId)}
                              >
                                <span>{meta.label}</span>
                                {caption && (
                                  <span className="ow-sd-rail__child-caption">{caption}</span>
                                )}
                              </button>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  );
                })}
              </>
            )}
          </nav>

          {/* Right Content Pane */}
          <div className="ow-sd-content">
            <div className="ow-sd-page-header">
              {activeMeta.chapterLabel && (
                <div className="ow-sd-page-crumb">{activeMeta.chapterLabel}</div>
              )}
              <h2 className="ow-sd-page-title">{activeMeta.title}</h2>
              <p className="ow-sd-page-subtitle">{activeMeta.subtitle}</p>
            </div>

            {/* Keep an incomplete draft while another page edits its shortcut. */}
            <CleanupProfilesPage ctx={ctx} active={destination === "cleanup_profiles"} leave={leaveProfile}
              initialId={settingsProfileId(initialDestination)} startNew={initialDestination === "new_cleanup_profile"} />
            {destination !== "cleanup_profiles" && (
              <div className="ow-sd-scroll" key={destination}>{renderPage()}</div>
            )}

            <footer className="ow-sd-footer">
              <span className="ow-sd-footer__hint">
                {destination === "snippets" ? "Use Save snippet to keep edits"
                  : destination === "actions" ? "Use Save action in the editor"
                  : destination === "cleanup_profiles" ? "Finished profiles save when you leave"
                  : "Changes save automatically"}
              </span>
              <button
                type="button"
                className="ow-sd-done-btn"
                onClick={onClose}
              >
                Close
              </button>
            </footer>
          </div>
        </div>

        {/* Floating Search Palette Overlay (Ctrl+K) */}
        {paletteOpen && (
          <div
            className="ow-sd-palette-scrim"
            onClick={() => setPaletteOpen(false)}
          >
            <div
              className="ow-sd-palette"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="ow-sd-palette__input-row">
                <Search size={16} className="ow-muted" />
                <input
                  ref={paletteInputRef}
                  type="text"
                  className="ow-sd-palette__input"
                  placeholder="Search settings, models, and help"
                  value={paletteQuery}
                  onChange={(e) => {
                    setPaletteQuery(e.target.value);
                    setPaletteIndex(0);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "ArrowDown") {
                      e.preventDefault();
                      setPaletteIndex((i) =>
                        flatPaletteHits.length > 0 ? (i + 1) % flatPaletteHits.length : 0
                      );
                    } else if (e.key === "ArrowUp") {
                      e.preventDefault();
                      setPaletteIndex((i) =>
                        flatPaletteHits.length > 0
                          ? (i - 1 + flatPaletteHits.length) % flatPaletteHits.length
                          : 0
                      );
                    } else if (e.key === "Enter" && flatPaletteHits[paletteIndex]) {
                      e.preventDefault();
                      const hit = flatPaletteHits[paletteIndex];
                      navigateTo(hit.destination, hit.kind === "setting" ? hit.title : paletteQuery);
                      setPaletteOpen(false);
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      e.stopPropagation();
                      setPaletteOpen(false);
                    }
                  }}
                />
                {paletteQuery && (
                  <button
                    type="button"
                    className="ow-btn ow-btn--ghost ow-btn--icon"
                    onClick={() => setPaletteQuery("")}
                  >
                    <X size={14} />
                  </button>
                )}
              </div>

              <div className="ow-sd-palette__results">
                {!paletteQuery.trim() ? (
                  <div className="ow-muted" style={{ padding: "16px", fontSize: "12.5px", textAlign: "center" }}>
                    Type to search all 30 settings pages, speech models, hotkeys, MCP, or API keys.
                  </div>
                ) : flatPaletteHits.length === 0 ? (
                  <div className="ow-muted" style={{ padding: "16px", fontSize: "12.5px", textAlign: "center" }}>
                    No settings or models match &ldquo;{paletteQuery}&rdquo;.
                  </div>
                ) : (
                  <>
                    {paletteResults.settings.length > 0 && (
                      <>
                        <div className="ow-sd-palette__section">Settings</div>
                        {paletteResults.settings.map((hit, idx) => (
                          <button
                            key={`s-${hit.destination}-${hit.title}`}
                            type="button"
                            className={`ow-sd-palette__item ${
                              paletteIndex === idx ? "ow-sd-palette__item--selected" : ""
                            }`}
                            onClick={() => {
                              navigateTo(hit.destination, hit.kind === "setting" ? hit.title : paletteQuery);
                              setPaletteOpen(false);
                            }}
                          >
                            <div style={{ minWidth: 0 }}>
                              <div style={{ fontWeight: 600, fontSize: "13px" }}>{hit.title}</div>
                              <div className="ow-muted" style={{ fontSize: "11.5px" }}>
                                {hit.subtitle}
                              </div>
                            </div>
                          </button>
                        ))}
                      </>
                    )}

                    {paletteResults.models.length > 0 && (
                      <>
                        <div className="ow-sd-palette__section">Models &amp; Downloads</div>
                        {paletteResults.models.map((hit, i) => {
                          const flatIdx = paletteResults.settings.length + i;
                          return (
                            <button
                              key={`m-${hit.title}`}
                              type="button"
                              className={`ow-sd-palette__item ${
                                paletteIndex === flatIdx ? "ow-sd-palette__item--selected" : ""
                              }`}
                              onClick={() => {
                                navigateTo(hit.destination);
                                setPaletteOpen(false);
                              }}
                            >
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontWeight: 600, fontSize: "13px" }}>{hit.title}</div>
                                <div className="ow-muted" style={{ fontSize: "11.5px" }}>
                                  {hit.subtitle}
                                </div>
                              </div>
                              {hit.badge && (
                                <Badge size="sm" tone={hit.badgeTone ?? "neutral"}>
                                  {hit.badge}
                                </Badge>
                              )}
                            </button>
                          );
                        })}
                      </>
                    )}

                    {paletteResults.help.length > 0 && (
                      <>
                        <div className="ow-sd-palette__section">Help &amp; Topics</div>
                        {paletteResults.help.map((hit, i) => {
                          const flatIdx =
                            paletteResults.settings.length + paletteResults.models.length + i;
                          return (
                            <button
                              key={`h-${hit.destination}`}
                              type="button"
                              className={`ow-sd-palette__item ${
                                paletteIndex === flatIdx ? "ow-sd-palette__item--selected" : ""
                              }`}
                              onClick={() => {
                                navigateTo(hit.destination);
                                setPaletteOpen(false);
                              }}
                            >
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontWeight: 600, fontSize: "13px" }}>{hit.title}</div>
                                <div className="ow-muted" style={{ fontSize: "11.5px" }}>
                                  {hit.subtitle}
                                </div>
                              </div>
                            </button>
                          );
                        })}
                      </>
                    )}
                  </>
                )}
              </div>

              <div className="ow-sd-palette__foot">
                <span>↑ ↓ move · Enter open · Esc close</span>
                <span>{flatPaletteHits.length} result(s)</span>
              </div>
            </div>
          </div>
        )}
      </div>

      {/* Remote Pairing & Host Mode Modal */}
      <RemotePairModal
        clientOnly={settings.clientOnly}
        open={remoteModalOpen}
        onClose={() => setRemoteModalOpen(false)}
        onStatusChange={setRemoteStatus}
        onUseForDictation={() => {
          void onUpdateSettings({ selectedBackend: "remote" });
          setRemoteModalOpen(false);
          onNotify("success", "Dictation backend switched to Remote Computer");
        }}
        onUseForMeetings={() => {
          setRemoteModalOpen(false);
          navigateTo("meeting_voice");
          onNotify(
            "info",
            "Opened Meeting audio & voice — confirm paired host settings for meetings"
          );
        }}
        onNotify={(msg) => onNotify("info", msg)}
      />

      {/* Hugging Face Component Download Consent Gate Modal */}
      <Modal
        open={Boolean(hfConsentComponent)}
        title="Download component from Hugging Face?"
        subtitle="OpenWhisper asks before initiating external model or runtime downloads."
        onClose={() => setHfConsentComponent(null)}
        footer={
          hfConsentComponent ? (
            <>
              <button
                type="button"
                className="ow-btn ow-btn--neutral"
                onClick={() => setHfConsentComponent(null)}
              >
                Cancel
              </button>
              <button
                type="button"
                className="ow-btn ow-btn--primary"
                onClick={async () => {
                  const target = hfConsentComponent;
                  setHfConsentComponent(null);
                  await executeDownloadComponent(target, true);
                }}
              >
                <Download size={14} />
                Accept &amp; Download
              </button>
            </>
          ) : undefined
        }
      >
        {hfConsentComponent && (
          <StatusBanner
            tone="info"
            title={`${hfConsentComponent.name} (v${hfConsentComponent.version})`}
            message={`Download size: ${formatBytes(hfConsentComponent.sizeBytes)}. ${hfConsentComponent.detail} Files are verified locally after download; no user audio or transcripts are ever uploaded.`}
          />
        )}
      </Modal>
    </div>
  );
}
