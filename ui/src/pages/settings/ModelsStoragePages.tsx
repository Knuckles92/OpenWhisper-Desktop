import { useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type KeyboardEvent } from "react";
import { CalendarMonthPicker, monthKey } from "../../components/CalendarMonthPicker";
import { ProfileImport } from "../../components/ProfileImport";
import { CustomSpeechDialog, SpeechModelDiscovery } from "../../components/CustomSpeechDialog";
import {
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Download,
  FolderArchive,
  FolderInput,
  FolderOpen,
  FolderSearch,
  HardDrive,
  RefreshCw,
  RotateCcw,
  Server,
} from "lucide-react";
import {
  Badge,
  Modal,
  SegmentedControl,
  SettingTile,
  StatusBanner,
} from "../../components";
import {
  adoptExistingModels,
  saveBackupArchive,
  inspectBackupArchive,
  downloadProfiles,
  openModelsFolder,
  type DownloadProfile,
  listComponents,
  listSpeechModels,
  revokeRemoteClient,
  setBackupSchedule,
  stageBackupRestore,
  type AdoptModelsResult,
  type BackupArchiveInfo,
  type BackupSchedule,
  type ComponentInfo,
  type HuggingFaceAccessPolicy,
  getSaveFolders,
  pickFolder,
  setSaveFolder,
  type SaveFolderInfo,
  type SaveFolderKind,
  type SaveFoldersState,
  type SpeechBackendId,
} from "../../lib/ipc";
import { formatBytes } from "../../lib/format";
import { useKept } from "../../lib/useKept";
import { componentActions, downloadTarget, isUsableComponent, missingModels, modelDownloads, modelOrders,
  modelStorage, visibleModels, type ModelOrder, type ModelStatus } from "../../lib/modelDownloads";
import { LOCAL_ENGINES } from "../../lib/speechEngines";
import { DownloadDetailsButton, DownloadInspector } from "./DownloadInspector";
import { DownloadActions } from "./DownloadActions";
import { DownloadBatch } from "./DownloadBatch";
import type { SettingsSharedContext } from "./destinations";
import { HostModelsPage } from "./HostModelsPage";
import { ClientHostCard } from "./ClientHostCard";
import { HideNamesTile, HostStorageTile } from "./RemoteSharing";

// ---------------------------------------------------------------------------
// 22. Downloads & Runtimes (`downloads`) — Preserves a14-staged-component-change
// ---------------------------------------------------------------------------

export function DownloadsPage({ ctx, target }: { ctx: SettingsSharedContext; target?: string }) {
  const host = ctx.remoteStatus ? ctx.remoteStatus.pairedHostName : ctx.settings.remotePairedHost;
  const [where, setWhere] = useState<"here" | "host">(
    target === "Manage host models" ? "host" : "here"
  );
  const catalog = host && <HostModelsPage key={ctx.remoteStatus?.pairedFingerprint ?? host} host={host} local={ctx.models}/>;
  if (ctx.clientOnly) return <><ClientHostCard ctx={ctx} page="downloads" />{catalog}</>;
  if (!host) return <LocalDownloads ctx={ctx} target={target}/>;
  return <>
    <div className="ow-model-location">
      <SegmentedControl fullWidth value={where} onChange={setWhere} options={[
        {value: "here", label: "This computer"},
        {value: "host", label: host},
      ]}/>
    </div>
    {where === "host" ? catalog : <LocalDownloads ctx={ctx} target={target}/>}
  </>;
}

function LocalDownloads({ ctx, target }: { ctx: SettingsSharedContext; target?: string }) {
  const { settings, onUpdateSettings, onNotify, components, downloadProgress } = ctx;
  const models = useMemo(() => ctx.models.filter((model) => model.backend !== "openai_api" && model.backend !== "remote"), [ctx.models]);
  const initial = downloadTarget(target);
  const [tab, setTab] = useState<"models" | "components">(initial.tab);
  const [inspected, setInspected] = useState<string | undefined>(initial.inspector);
  const [engine, setEngine] = useState<string>(initial.engine);
  const [profiles, setProfiles] = useState(new Map<string, DownloadProfile>());
  const [remove, setRemove] = useState<ComponentInfo>();
  const [wide, setWide] = useState(false);
  const split = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = split.current;
    const pane = el?.parentElement;
    if (!el || !pane) return;
    const measure = () => {
      setWide(el.clientWidth >= 810 && pane.clientHeight >= 370);
      el.style.setProperty("--inspector-height", (pane.clientHeight - 38) + "px");
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    observer.observe(pane);
    return () => observer.disconnect();
  }, [tab]);
  useEffect(() => {
    let active = true;
    void downloadProfiles().then(values => {
      if (active) setProfiles(new Map(values.map(p => [p.id, p])));
    }).catch(err => {
      if (active) onNotify("error", `Could not load download details. ${String(err)}`);
    });
    return () => { active = false; };
  }, [models, settings.selectedBackend, settings.selectedModelId, ctx.runtime?.loadedModelId,
    ctx.core.meeting_speech_separate, ctx.core.meeting_asr_source, ctx.core.meeting_asr_model, onNotify]);
  const [familyFilter, setFamilyFilter] = useState<string>("all");
  const [search, setSearch] = useState("");
  const [adoptSourceDir, setAdoptSourceDir] = useState("");
  const [adopting, setAdopting] = useState(false);
  const [adoptResult, setAdoptResult] = useState<AdoptModelsResult | null>(null);
  const [customKey, setCustomKey] = useState<string>();
  const [status, setStatus] = useState<ModelStatus>("all");
  const [order, setOrder] = useState<ModelOrder>("recommended");
  const [checked, setChecked] = useState(() => new Set<string>());
  const batch = useSyncExternalStore(modelDownloads.subscribe, modelDownloads.snapshot, modelDownloads.snapshot);
  const envOffline = components.some(c => c.kind === "model" && c.hfOffline);
  const offline = settings.hfAccessPolicy === "offline" || envOffline;
  const modelBusy = batch.running || models.some(m => ctx.componentBusy[m.id] ||
    (!m.installed && !(batch.stopped && batch.items[batch.current]?.id === m.id) &&
      ["downloading","verifying","extracting"].includes(downloadProgress[m.id]?.status)));

  const { installed: installedModels, bytes } = modelStorage(models);
  const cacheDir = components.find(c => c.kind === "model" && c.modelsDir)?.modelsDir;
  const runtimeComponents = components.filter((c) => c.kind !== "model");
  const installedComponents = runtimeComponents.filter(isUsableComponent).length;
  const updates = runtimeComponents.filter(c => c.status === "update_available").length;

  const families = useMemo(() => {
    const set = new Set<string>();
    for (const m of models) {
      if (m.family) set.add(m.family);
    }
    return Array.from(set);
  }, [models]);

  const filteredModels = useMemo(() => visibleModels(models, familyFilter, search, status, order, profiles, engine),
    [models, familyFilter, search, status, order, profiles, engine]);
  const current = (tab === "models" ? models : runtimeComponents).find(row => row.id === inspected);
  const profile = current && profiles.get(current.id);
  const docked = Boolean(wide && tab === "models" && profile);
  const inspector = current && profile && <DownloadInspector key={current.id} name={current.name}
    component={tab === "components"} profile={profile} docked={docked} onClose={() => setInspected(undefined)}/>;
  const missing = useMemo(() => missingModels(models, components), [models, components]);
  const selected = missing.filter(m => checked.has(m.id));
  const visible = missing.filter(m => filteredModels.some(v => v.id === m.id));
  useEffect(() => {
    setChecked(previous => {
      const next = new Set(missing.filter(c => previous.has(c.id)).map(c => c.id));
      return next.size === previous.size ? previous : next;
    });
  }, [missing]);

  const anyStaged = components.some(
    (c) => c.restartRequired || c.status === "staged" || c.status === "pending_removal"
  );

  const renderComponentAction = (comp: ComponentInfo) =>
    <DownloadActions component={comp} ctx={ctx} modelBusy={modelBusy} onRemove={setRemove}/>;

  return (
    <>
      {anyStaged && (
        <StatusBanner
          tone="warning"
          title="Staged component change — Restart required"
          message="One or more speech runtimes are staged or scheduled for removal on disk. Restart OpenWhisper to swap native speech libraries safely without unloading NeMo-Speech.cpp mid-process."
        />
      )}

      {offline && (
        <StatusBanner
          tone="info"
          title="Offline mode enabled"
          message={envOffline ? "HF_HUB_OFFLINE disables Hugging Face model downloads." :
            "Automatic and batch downloads are off. Choose Download on a model to review a one-time request."}
        />
      )}

      {tab === "models" && <div className="ow-row ow-row--wrap" style={{gap: 8}}>
        <span className="ow-muted ow-selectable" style={{fontSize: 12, flex: "1 1 200px", overflowWrap: "anywhere"}}>
          {models.length ? formatBytes(bytes) + " used by speech models" : "Checking downloaded models…"}
          {cacheDir && " · " + cacheDir}
        </span>
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
          onClick={() => void openModelsFolder().catch(err => onNotify("error", String(err)))}>
          <FolderOpen size={14} /> Open models folder
        </button>
      </div>}
      <SegmentedControl
        fullWidth
        value={tab}
        onChange={next => { setTab(next); setInspected(undefined); }}
        options={[
          {
            value: "models",
            label: `Speech models · ${installedModels} of ${models.length} downloaded`,
          },
          {
            value: "components",
            label: `Components · ${installedComponents} of ${runtimeComponents.length} installed` +
              (updates ? ` · ${updates} update${updates === 1 ? "" : "s"}` : ""),
          },
        ]}
      />

      {tab === "models" ? (
        <div ref={split} className={`ow-sd-downloads-split${docked ? " ow-download-docked" : ""}`}>
          <div className="ow-sd-downloads-rail">
            <div className="ow-sd-downloads-rail__section">Overview</div>
            <button
              type="button"
              className={`ow-sd-downloads-rail__btn ${
                familyFilter === "all" ? "ow-sd-downloads-rail__btn--active" : ""
              }`}
              onClick={() => { setFamilyFilter("all"); setEngine(""); }}
            >
              <span>All models</span>
              <span className="ow-muted">{models.length}</span>
            </button>
            <button
              type="button"
              className={`ow-sd-downloads-rail__btn ${
                familyFilter === "installed" ? "ow-sd-downloads-rail__btn--active" : ""
              }`}
              onClick={() => { setFamilyFilter("installed"); setEngine(""); }}
            >
              <span>Installed</span>
              <span className="ow-muted">{installedModels}</span>
            </button>

            <div className="ow-sd-downloads-rail__section">Model families</div>
            {families.map((fam, idx) => {
              const dotColors = ["#38bdf8", "#a78bfa", "#fbbf24", "#fb923c", "#2dd4bf"];
              return (
                <button
                  key={fam}
                  type="button"
                  className={`ow-sd-downloads-rail__btn ${
                    familyFilter === fam ? "ow-sd-downloads-rail__btn--active" : ""
                  }`}
                  onClick={() => { setFamilyFilter(fam); setEngine(""); }}
                >
                  <span className="ow-row" style={{ gap: "7px" }}>
                    <span
                      style={{
                        width: 8,
                        height: 8,
                        borderRadius: "50%",
                        background: dotColors[idx % dotColors.length],
                        display: "inline-block",
                      }}
                    />
                    <span>{fam}</span>
                  </span>
                </button>
              );
            })}
          </div>

          <div style={{ display: "flex", flexDirection: "column", gap: "10px", minWidth: 0 }}>
            <div className="ow-row ow-row--between ow-row--wrap" style={{ gap: "8px" }}>
              <input
                className="ow-input"
                style={{ flex: "1 1 200px", minHeight: "34px" }}
                placeholder="Filter speech models…"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
              />
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={batch.running} onClick={() => setCustomKey("")}>Add local model…</button>
              {customKey !== undefined && <CustomSpeechDialog modelKey={customKey} hfAccessPolicy={offline ? "offline" : settings.hfAccessPolicy}
                onClose={() => setCustomKey(undefined)}
                onChange={(items, message) => {
                  ctx.setModels(items);
                  setCustomKey(undefined);
                  setFamilyFilter("all");
                  setEngine("");
                  setSearch("");
                  setStatus("all");
                  onNotify("success", message);
                }} />}
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={async () => {
                  const [m, c] = await Promise.all([listSpeechModels(), listComponents()]);
                  ctx.setModels(m);
                  ctx.setComponents(c);
                  onNotify("info", "Model catalog refreshed");
                }}
              >
                <RefreshCw size={13} />
                Refresh
              </button>
            </div>

            <SpeechModelDiscovery onChange={(items, message) => {
              ctx.setModels(items);
              setFamilyFilter("all");
              setEngine("");
              setSearch("");
              setStatus("all");
              onNotify("success", message);
            }} />
            <div className="ow-row ow-row--wrap" style={{gap:8}}>
              <select className="ow-select" aria-label="Filter by speech engine" style={{flex:"1 1 150px"}}
                value={engine} onChange={e => { setEngine(e.target.value); setFamilyFilter("all"); }}>
                <option value="">All engines</option>
                {LOCAL_ENGINES.filter(e => e.id === engine || models.some(m => m.backend === e.id))
                  .map(e => <option key={e.id} value={e.id}>{e.label}</option>)}
              </select>
              <select className="ow-select" aria-label="Filter by download status" style={{flex:"1 1 155px"}}
                value={status} onChange={e => setStatus(e.target.value as ModelStatus)}>
                <option value="all">All statuses</option>
                <option value="downloaded">Downloaded</option>
                <option value="missing">Not downloaded</option>
              </select>
              <select className="ow-select" aria-label="Sort model list" style={{flex:"1 1 175px"}}
                value={order} onChange={e => setOrder(e.target.value as ModelOrder)}>
                {Object.entries(modelOrders).map(([key, name]) => <option key={key} value={key}>{name}</option>)}
              </select>
            </div>
            <DownloadBatch missing={missing} selected={selected} visible={visible} onSelect={setChecked}
              busy={modelBusy} offline={offline} batch={batch} />
            <div className="ow-list">
              {!filteredModels.length && <p className="ow-muted">No models match these filters.</p>}
              {filteredModels.map((m) => {
                const linkedComp = components.find((c) => c.id === m.id);
                const usage = profiles.get(m.id)?.usage;
                const custom = m.id.startsWith("custom-");
                const prog = batch.progress?.id === m.id ? batch.progress : downloadProgress[m.id];
                const queued = batch.running && batch.items.slice(batch.current + 1).some(item => item.id === m.id);
                return (
                  <div
                    key={m.id}
                    className="ow-sd-subcard ow-download-card"
                    style={{ display: "flex", flexDirection: "column", gap: "6px" }}
                  >
                    <div className="ow-row ow-row--between ow-row--wrap">
                      <div style={{ minWidth: 0, flex: "1 1 240px" }}>
                        <div className="ow-row ow-row--wrap" style={{ gap: "6px" }}>
                          {visible.some(c => c.id === m.id) &&
                            <input type="checkbox" aria-label={`Select ${m.name} for download`} checked={checked.has(m.id)}
                              disabled={modelBusy || offline}
                              onChange={e => {
                                const next = new Set(checked);
                                if (e.target.checked) next.add(m.id);
                                else next.delete(m.id);
                                setChecked(next);
                              }}/>}
                          <DownloadDetailsButton id={m.id} name={m.name} selected={inspected === m.id} onOpen={setInspected}/>
                          {usage && <Badge size="sm" tone="accent">{usage}</Badge>}
                          {ctx.runtime?.loadedModelId === m.id && (
                            <Badge size="sm" tone="accent">
                              Active
                            </Badge>
                          )}
                          <Badge size="sm" tone={m.installed ? "success" : "neutral"}>
                            {custom ? (m.installed ? "Local file" : "Missing file") : m.installed ? "Downloaded" : "Not downloaded"}
                          </Badge>
                          {m.sizeMb > 0 && <small className="ow-muted">{formatBytes(linkedComp?.sizeBytes ?? m.sizeMb * 1024 * 1024)}</small>}
                          {m.streamingSupported && (
                            <Badge size="sm" tone="neutral">
                              Live preview
                            </Badge>
                          )}
                        </div>
                        <div className="ow-muted" style={{ fontSize: "12px", marginTop: "2px" }}>
                          {m.languages} · {m.description}
                        </div>
                      </div>
                      <div className="ow-row ow-row--wrap" style={{ gap: "6px" }}>
                        {custom && <button type="button" className="ow-btn ow-btn--sm ow-btn--neutral"
                          onClick={() => setCustomKey(m.id)}>Edit…</button>}
                        {!custom && m.installed && linkedComp?.status === "installed" && renderComponentAction(linkedComp)}
                        {m.installed ? (
                          <button
                            type="button"
                            className={`ow-btn ow-btn--sm ${
                              m.active ? "ow-btn--neutral" : "ow-btn--primary"
                            }`}
                            disabled={m.active}
                            onClick={() => {
                              void onUpdateSettings({ selectedBackend: m.backend as SpeechBackendId, selectedModelId: m.id });
                              onNotify("success", `Switched active model to ${m.name}`);
                            }}
                          >
                            {m.active ? "Selected" : "Use model"}
                          </button>
                        ) : custom ? null : (
                          <button
                            type="button"
                            className="ow-btn ow-btn--primary ow-btn--sm"
                            disabled={modelBusy}
                            onClick={() =>
                              ctx.onRequestComponentDownload(
                                linkedComp ?? {
                                  id: m.id,
                                  name: m.name,
                                  kind: "model",
                                  status: "available",
                                  version: "latest",
                                  sizeBytes: m.sizeMb * 1024 * 1024,
                                  restartRequired: false,
                                  detail: m.description,
                                }
                              )
                            }
                          >
                            <Download size={13} />
                            {queued ? "Queued" : "Download"}
                          </button>
                        )}
                      </div>
                    </div>
                    {prog && (
                      <div style={{ display: "flex", flexDirection: "column", gap: "3px" }}>
                        <div className="ow-row ow-row--between" style={{ fontSize: "11.5px" }}>
                          <span className="ow-muted">{prog.message || prog.status}</span>
                          <span className="ow-mono ow-muted">{Math.round(prog.percent)}%</span>
                        </div>
                        <div className="ow-progress">
                          <div
                            className="ow-progress__bar"
                            style={{ width: `${Math.max(0, Math.min(100, prog.percent))}%` }}
                          />
                        </div>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
          {inspector}
        </div>
      ) : (
        <div className="ow-list">
          <div className="ow-muted" style={{ fontSize: "12px", marginBottom: "2px" }}>
            Optional add-ons and native speech runtimes, downloaded on demand so the installer stays
            small.
          </div>
          {runtimeComponents.map((comp) => {
            const prog = downloadProgress[comp.id];
            const controls = componentActions(comp);
            const phase: Record<string, string> = { downloading:"Downloading…", verifying:"Verifying…", extracting:"Installing…" };
            const action = phase[prog?.status] || (comp.downloading ? "Preparing…" : "");
            return (
              <div
                key={comp.id}
                className="ow-sd-subcard ow-download-card"
                style={{ display: "flex", flexDirection: "column", gap: "6px" }}
              >
                <div className="ow-row ow-row--between ow-row--wrap">
                  <div style={{ minWidth: 0, flex: "1 1 260px" }}>
                    <div className="ow-row ow-row--wrap" style={{ gap: "6px" }}>
                      <DownloadDetailsButton id={comp.id} name={comp.name} selected={inspected === comp.id} onOpen={setInspected}/>
                      <Badge size="sm" tone="neutral">
                        {comp.kind}
                      </Badge>
                      <Badge
                        size="sm"
                        tone={action ? "accent" : controls.warning ? "warning" : isUsableComponent(comp) ? "success" : "neutral"}
                      >
                        {action || controls.label}
                      </Badge>
                    </div>
                    <div className="ow-muted" style={{ fontSize: "12px", marginTop: "2px" }}>
                      {comp.status === "external" ? "Existing setup" :
                        `v${comp.version} · ${formatBytes(comp.sizeBytes)}${controls.install ? " download" : ""}`} · {comp.detail}
                    </div>
                  </div>
                  <div className="ow-row ow-row--wrap" style={{gap:6}}>{renderComponentAction(comp)}</div>
                </div>
                {prog && (action || prog.status === "error") && (
                  <div style={{ display: "flex", flexDirection: "column", gap: "3px" }}>
                    <div className="ow-row ow-row--between" style={{ fontSize: "11.5px" }}>
                      <span className="ow-muted">{prog.message || prog.status}</span>
                      {prog.totalBytes > 0 && action && <span className="ow-mono ow-muted">
                        {Math.round(prog.percent)}% ({formatBytes(prog.bytesDownloaded)} /{" "}
                        {formatBytes(prog.totalBytes)})
                      </span>}
                    </div>
                    {action && (prog.totalBytes > 0 ? <div className="ow-progress">
                      <div
                        className="ow-progress__bar"
                        style={{ width: `${Math.max(0, Math.min(100, prog.percent))}%` }}
                      />
                    </div> : <progress aria-label={action} style={{width:"100%"}}/>)}
                  </div>
                )}
              </div>
            );
          })}
          {inspector}
        </div>
      )}

      {remove && <Modal open title={remove.kind === "model" ? "Delete model?" : "Remove component?"}
        onClose={() => setRemove(undefined)} footer={<>
          <button autoFocus type="button" className="ow-btn ow-btn--neutral" onClick={() => setRemove(undefined)}>Cancel</button>
          <button type="button" className="ow-btn ow-btn--danger-outline"
            disabled={ctx.componentBusy[remove.id] || (remove.kind === "model" && (modelBusy || ctx.runtime?.loadedModelId === remove.id))}
            onClick={() => { setRemove(undefined); void ctx.onRemoveComponent(remove); }}>
            {remove.kind === "model" ? "Delete" : "Remove"}
          </button>
        </>}>
        <p>Remove the downloaded files for {remove.name} from this computer? You can download them again later.</p>
      </Modal>}

      {/* Adopt existing OpenWhisper models */}
      <SettingTile
        icon={<FolderSearch size={17} className="ow-ic-blue" />}
        title="Adopt existing OpenWhisper models"
        description="Reuse existing NeMo-Speech.cpp runtimes and Parakeet models from a previous installation without re-downloading."
      >
        <div className="ow-row ow-row--wrap" style={{ gap: "8px" }}>
          <input
            className="ow-input ow-mono"
            style={{ flex: "1 1 240px" }}
            placeholder="Optional folder (leave empty for default OpenWhisper models folder)"
            value={adoptSourceDir}
            onChange={(e) => setAdoptSourceDir(e.target.value)}
          />
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            disabled={adopting}
            onClick={async () => {
              setAdopting(true);
              try {
                const res = await adoptExistingModels(adoptSourceDir);
                setAdoptResult(res);
                const [c, m] = await Promise.all([listComponents(), listSpeechModels()]);
                ctx.setComponents(c);
                ctx.setModels(m);
                onNotify(
                  "success",
                  `Adopted ${res.adoptedRuntimes} runtime(s) and ${res.adoptedModels} model(s)`
                );
              } catch (err) {
                onNotify("error", `Adoption failed: ${String(err)}`);
              } finally {
                setAdopting(false);
              }
            }}
          >
            <FolderSearch size={13} />
            {adopting ? "Scanning…" : "Adopt existing models"}
          </button>
        </div>
        {adoptResult && (
          <StatusBanner
            tone="success"
            title={`Adopted ${adoptResult.adoptedRuntimes} runtime(s) and ${adoptResult.adoptedModels} model(s)`}
            message={adoptResult.warnings.join(" ") || "Models registered locally."}
          />
        )}
      </SettingTile>

      {/* Hugging Face policy */}
      <SettingTile
        icon={<Download size={17} className="ow-ic-slate" />}
        title="When a model is missing from this computer"
        description="Controls whether OpenWhisper prompts before downloading weights from Hugging Face."
      >
        <div id="ow-hf-policy" tabIndex={-1}>
          <SegmentedControl<HuggingFaceAccessPolicy>
            fullWidth
            value={settings.hfAccessPolicy}
            onChange={(p) => void onUpdateSettings({ hfAccessPolicy: p })}
            options={[
              { value: "ask", label: "Ask before downloading" },
              { value: "always", label: "Always allow downloads" },
              { value: "offline", label: "Never connect" },
            ]}
          />
        </div>
      </SettingTile>
    </>
  );
}

// ---------------------------------------------------------------------------
// 23. Save Folders (`storage`)
// ---------------------------------------------------------------------------

const SAVE_FOLDER_ROWS: ReadonlyArray<{ kind: SaveFolderInfo["kind"]; name: string }> = [
  { kind: "recordings", name: "Dictation recordings" },
  { kind: "meetings", name: "Meeting recordings" },
  { kind: "captures", name: "Walkthroughs & screenshots" },
];

export function StoragePage({ ctx }: { ctx: SettingsSharedContext }) {
  const { onNavigate, onNotify } = ctx;
  const [state, setState] = useKept<SaveFoldersState | null>("save_folders", null);
  const [busy, setBusy] = useState(false);
  // The folder change waiting for the user to say whether files move with it.
  const [pending, setPending] = useState<{ kind: SaveFolderKind; path: string } | null>(null);

  useEffect(() => {
    getSaveFolders()
      .then(setState)
      .catch((err) => onNotify("error", `Could not read the save folders: ${String(err)}`));
  }, [onNotify]);

  const choose = async (kind: SaveFolderKind) => {
    try {
      const path = await pickFolder();
      if (path) setPending({ kind, path });
    } catch (err) {
      onNotify("error", String(err));
    }
  };

  const apply = async (moveExisting: boolean) => {
    if (!pending) return;
    setBusy(true);
    try {
      const next = await setSaveFolder(pending.kind, pending.path, moveExisting);
      setState(next);
      setPending(null);
      const moved = next.moved.recordings + next.moved.meetings + next.moved.captures;
      onNotify("success", moved > 0 ? `Save folder changed. Moved ${moved} items.` : "Save folder changed.");
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setBusy(false);
    }
  };

  const actions = (kind: SaveFolderKind, custom: boolean) => (
    <div className="ow-row" style={{ gap: "6px" }}>
      {custom && (
        <button
          type="button"
          className="ow-btn ow-btn--ghost ow-btn--sm"
          disabled={busy}
          onClick={() => setPending({ kind, path: "" })}
        >
          Use default
        </button>
      )}
      <button
        type="button"
        className="ow-btn ow-btn--neutral ow-btn--sm"
        disabled={busy}
        onClick={() => void choose(kind)}
      >
        Change…
      </button>
    </div>
  );

  return (
    <>
      <SettingTile
        icon={<FolderOpen size={17} className="ow-ic-blue" />}
        title="Main save folder"
        description="Recordings, meetings and walkthroughs go into folders here. Settings, history and models stay in the app's data folder."
        trailing={actions("main", Boolean(state?.main))}
      >
        <div className="ow-sd-code-box">{state?.main || state?.dataRoot || "…"}</div>
      </SettingTile>

      <SettingTile
        icon={<HardDrive size={17} className="ow-ic-slate" />}
        title="Individual folders"
        description="Keep one kind of file somewhere else."
        fullWidthBody
      >
        <div className="ow-list">
          {SAVE_FOLDER_ROWS.map(({ kind, name }) => {
            const folder = state?.folders.find((f) => f.kind === kind);
            return (
              <div key={kind} className="ow-row ow-row--between ow-row--wrap ow-sd-subcard">
                <div style={{ minWidth: 0 }}>
                  <div className="ow-row" style={{ gap: "6px" }}>
                    <strong style={{ fontSize: "13px" }}>{name}</strong>
                    {folder?.source === "custom" && <Badge size="sm">Custom</Badge>}
                    {folder && (
                      <span className="ow-muted" style={{ fontSize: "11.5px" }}>
                        {folder.items} items · {formatBytes(folder.bytes)}
                      </span>
                    )}
                  </div>
                  <div
                    className="ow-mono ow-muted ow-selectable"
                    style={{ fontSize: "11.5px", marginTop: "2px", overflowWrap: "anywhere" }}
                  >
                    {folder?.path ?? "…"}
                  </div>
                </div>
                {actions(kind, folder?.source === "custom")}
              </div>
            );
          })}
        </div>
      </SettingTile>

      {!ctx.clientOnly && <SettingTile
        icon={<Server size={17} className="ow-ic-blue" />}
        title="Host Mode client folders"
        description="Manage what this computer keeps for paired computers."
        trailing={
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            onClick={() => onNavigate("host_mode")}
          >
            Open Host Mode
          </button>
        }
      />}

      <Modal
        open={pending !== null}
        title="Move the files you already have?"
        onClose={() => !busy && setPending(null)}
        footer={
          <>
            <button
              type="button"
              className="ow-btn ow-btn--ghost"
              disabled={busy}
              onClick={() => setPending(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              disabled={busy}
              onClick={() => void apply(false)}
            >
              Leave them
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary"
              disabled={busy}
              onClick={() => void apply(true)}
            >
              {busy ? "Moving…" : "Move them"}
            </button>
          </>
        }
      >
        <p>New files will be saved in {pending?.path || "the default folder"}.</p>
        <p className="ow-muted">
          Files you leave behind stay where they are. Saved recordings and meetings still open, but
          walkthroughs left in the old folder no longer appear in the list.
        </p>
      </Modal>
    </>
  );
}

// ---------------------------------------------------------------------------
// 24. Host Mode (`host_mode`)
// ---------------------------------------------------------------------------

export function HostModePage({ ctx }: { ctx: SettingsSharedContext }) {
  if (ctx.clientOnly) return <ClientHostCard ctx={ctx} page="hosting" />;
  const { remoteStatus, diagnostics, onNotify } = ctx;
  const clients = remoteStatus?.connectedClients ?? [];

  return (
    <>
      <div className="ow-sd-grid-2">
        <div className="ow-sd-subcard">
          <div className="ow-muted" style={{ fontSize: "11.5px" }}>
            Host sharing status
          </div>
          <div style={{ fontSize: "16px", fontWeight: 700, marginTop: "3px" }}>
            {remoteStatus?.hostModeEnabled ? "Active" : "Stopped"}
          </div>
          <div className="ow-muted ow-mono" style={{ fontSize: "11.5px", marginTop: "2px" }}>
            Port :{remoteStatus?.hostBindPort ?? 47821}
          </div>
        </div>
        <div className="ow-sd-subcard">
          <div className="ow-muted" style={{ fontSize: "11.5px" }}>
            Connected clients · Local DB
          </div>
          <div style={{ fontSize: "16px", fontWeight: 700, marginTop: "3px" }}>
            {clients.length} client(s) · {diagnostics?.dbSizeMb ?? 1.4} MB
          </div>
          <div className="ow-muted" style={{ fontSize: "11.5px", marginTop: "2px" }}>
            Schema v{diagnostics?.schemaVersion ?? 23}
          </div>
        </div>
      </div>

      <SettingTile title="Primarily use this computer as a host"
        description="Open the Host Mode dashboard by default. Sharing is controlled separately in Remote engine."
        checked={!!ctx.hostMode} onCheckedChange={ctx.onToggleHostMode}
        trailing={<button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
          onClick={ctx.onOpenHostStats ?? ctx.onOpenStats}>View host stats</button>} />
      <HostStorageTile ctx={ctx} />
      <HideNamesTile ctx={ctx} />

      <SettingTile
        icon={<Server size={17} className="ow-ic-green" />}
        title="Paired clients"
        description="Devices authorized to transcribe through this computer."
        fullWidthBody
      >
        {clients.length === 0 ? (
          <div className="ow-muted" style={{ fontSize: "12.5px" }}>
            No paired clients connected. Enable sharing on the Remote engine page to pair another
            device.
          </div>
        ) : (
          <div className="ow-list">
            {clients.map((c) => (
              <div key={c.id} className="ow-row ow-row--between ow-sd-subcard">
                <div>
                  <strong>{c.name}</strong>
                  <div className="ow-muted ow-mono" style={{ fontSize: "11.5px" }}>
                    {c.address}
                  </div>
                </div>
                <button
                  type="button"
                  className="ow-btn ow-btn--danger-outline ow-btn--sm"
                  onClick={async () => {
                    const next = await revokeRemoteClient(c.id);
                    ctx.setRemoteStatus(next);
                    onNotify("info", `Revoked client ${c.name}`);
                  }}
                >
                  Revoke
                </button>
              </div>
            ))}
          </div>
        )}
      </SettingTile>
    </>
  );
}

// ---------------------------------------------------------------------------
// 25. Backup & Data (`backup`) — 1:1 with Interactive BackupCalendar Month Grid
// ---------------------------------------------------------------------------

function dayNumber(date: Date) {
  return Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / 86400000;
}

/** Local calendar days avoid a one-hour shift at daylight-saving boundaries. */
export function backupDates(today: Date, latest: Date | null, due: Date | null, schedule: BackupSchedule) {
  const interval = schedule === "daily" ? 1 : schedule === "weekly" ? 7 : 0;
  const first = due && dayNumber(due);
  const counts = new Map<number, number>();
  if (latest && Number.isFinite(latest.getTime())) counts.set(monthKey(latest), 1);
  if (first !== null && Number.isFinite(first) && interval > 0) {
    const end = dayNumber(today) + 366;
    for (let day = first; day <= end; day += interval) {
      const date = new Date(day * 86400000);
      const key = date.getUTCFullYear() * 12 + date.getUTCMonth();
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
  }
  return {
    counts,
    planned: (day: Date) => first !== null && interval > 0 && dayNumber(day) >= first &&
      (dayNumber(day) - first) % interval === 0,
  };
}

export function BackupCalendar({
  schedule,
  lastBackupIso,
  nextBackupAt,
}: {
  schedule: BackupSchedule;
  lastBackupIso: string | null;
  nextBackupAt: number | null;
}) {
  const today = useMemo(() => new Date(), []);
  const [selected, setSelected] = useState(today);
  const [pickerOpen, setPickerOpen] = useState(false);
  const grid = useRef<HTMLDivElement>(null);
  const viewYear = selected.getFullYear();
  const viewMonth = selected.getMonth();

  const lastBackupDate = useMemo(
    () => (lastBackupIso ? new Date(lastBackupIso) : null),
    [lastBackupIso]
  );
  const dates = useMemo(() => backupDates(today, lastBackupDate,
    nextBackupAt === null ? null : new Date(nextBackupAt * 1000), schedule),
    [today, lastBackupDate, nextBackupAt, schedule]);

  const restoreFocus = useRef(false);
  useLayoutEffect(() => {
    if (!restoreFocus.current) return;
    restoreFocus.current = false;
    grid.current?.querySelector<HTMLButtonElement>('[aria-pressed="true"]')?.focus();
  }, [selected]);
  const choose = (date: Date) => {
    restoreFocus.current = true;
    setSelected(new Date(date));
    setPickerOpen(false);
  };
  const chooseMonth = (year: number, month: number) => {
    const date = new Date(year, month, 1);
    choose(monthKey(date) === monthKey(selected) ? selected : monthKey(date) === monthKey(today) ? today : date);
  };
  function navigate(event: KeyboardEvent) {
    if (event.altKey || event.ctrlKey || event.metaKey || pickerOpen) return;
    const key = event.key.toLowerCase();
    const steps: Record<string, number> = {arrowleft:-1, arrowright:1, arrowup:-7, arrowdown:7};
    if (steps[key]) choose(new Date(viewYear, viewMonth, selected.getDate() + steps[key]));
    else if (key === "pageup" || key === "pagedown") chooseMonth(viewYear, viewMonth + (key === "pageup" ? -1 : 1));
    else if (key === "t" || key === "home") choose(today);
    else if (key === "m") setPickerOpen(true);
    else return;
    event.preventDefault();
    event.stopPropagation();
  }

  const monthLabel = new Date(viewYear, viewMonth, 1).toLocaleDateString(undefined, {
    month: "long",
    year: "numeric",
  });

  // Build Monday-first 6-week calendar grid
  const cells = useMemo(() => {
    const first = new Date(viewYear, viewMonth, 1);
    const startOffset = (first.getDay() + 6) % 7; // Mon=0 .. Sun=6
    const startDate = new Date(viewYear, viewMonth, 1 - startOffset);
    const list: Array<{
      date: Date;
      key: string;
      inMonth: boolean;
      isLatest: boolean;
      isPlanned: boolean;
    }> = [];

    for (let i = 0; i < 42; i++) {
      const d = new Date(startDate.getFullYear(), startDate.getMonth(), startDate.getDate() + i);
      const key = `${d.getFullYear()}-${d.getMonth() + 1}-${d.getDate()}`;
      const isLatest = Boolean(
        lastBackupDate &&
          d.getFullYear() === lastBackupDate.getFullYear() &&
          d.getMonth() === lastBackupDate.getMonth() &&
          d.getDate() === lastBackupDate.getDate()
      );
      const isPlanned = dates.planned(d);
      list.push({
        date: d,
        key,
        inMonth: d.getMonth() === viewMonth,
        isLatest,
        isPlanned,
      });
    }
    return list;
  }, [viewYear, viewMonth, lastBackupDate, dates]);

  const selectedCell = cells.find(c => dayNumber(c.date) === dayNumber(selected));
  const detail = (cell: typeof cells[number]) =>
    [cell.isLatest && "Latest backup saved", cell.isPlanned && "Automatic backup planned"]
      .filter(Boolean).join(" · ") || "No backup shown for this date";

  return (
    <div className="ow-sd-cal" role="group" aria-label="Backup calendar" onKeyDown={navigate}>
      <div className="ow-sd-cal__head">
        <div className="ow-cal-month-wrap">
          <button type="button" className="ow-sd-cal__month ow-cal-month-trigger"
            title="Choose a month or year (M)" aria-haspopup="dialog" aria-expanded={pickerOpen}
            onClick={() => setPickerOpen(value => !value)}>
            {monthLabel}<ChevronDown size={15} />
          </button>
          {pickerOpen && <CalendarMonthPicker year={viewYear} month={viewMonth} counts={dates.counts}
            onClose={() => setPickerOpen(false)} onChoose={chooseMonth} />}
        </div>
        <div className="ow-row" style={{ gap: "4px" }}>
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            title="Go to today (T)" onClick={() => choose(today)}
          >
            Today
          </button>
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--icon"
            aria-label="Previous month"
            onClick={() => chooseMonth(viewYear, viewMonth - 1)}
          >
            <ChevronLeft size={14} />
          </button>
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--icon"
            aria-label="Next month"
            onClick={() => chooseMonth(viewYear, viewMonth + 1)}
          >
            <ChevronRight size={14} />
          </button>
        </div>
      </div>

      <div className="ow-sd-cal__weekdays">
        {["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map((w) => (
          <span key={w}>{w}</span>
        ))}
      </div>

      <div className="ow-sd-cal__grid" ref={grid}>
        {cells.map((cell) => (
          <button
            key={cell.key}
            type="button"
            className={[
              "ow-sd-cal__cell",
              !cell.inMonth ? "ow-sd-cal__cell--muted" : "",
              cell.isPlanned ? "ow-sd-cal__cell--planned" : "",
              cell.isLatest ? "ow-sd-cal__cell--latest" : "",
              selectedCell === cell ? "ow-sd-cal__cell--selected" : "",
            ]
              .filter(Boolean)
              .join(" ")}
            aria-pressed={selectedCell === cell}
            tabIndex={selectedCell === cell ? 0 : -1}
            aria-label={cell.date.toLocaleDateString(undefined, {dateStyle:"long"})}
            title={cell.date.toLocaleDateString(undefined, {dateStyle:"full"}) + " · " + detail(cell)}
            onClick={() => choose(cell.date)}
          >
            <span>{cell.date.getDate()}</span>
            {(cell.isLatest || cell.isPlanned) && (
              <span className="ow-sd-cal__dot" />
            )}
          </button>
        ))}
      </div>

      <div className="ow-row" style={{ gap: "12px", fontSize: "11.5px", color: "var(--ow-text-secondary)" }}>
        <span className="ow-row" style={{ gap: "5px" }}>
          <span className="ow-sd-dot ow-sd-dot--local" />
          Latest backup
        </span>
        <span className="ow-row" style={{ gap: "5px" }}>
          <span
            style={{
              width: 10,
              height: 0,
              borderTop: "1.5px dashed var(--ow-accent-soft)",
              display: "inline-block",
            }}
          />
          Planned
        </span>
      </div>

      {selectedCell && (
        <div className="ow-muted" aria-label="Selected backup date" role="status" style={{ fontSize: "11.5px" }}>
          {selectedCell.date.toLocaleDateString(undefined, { month: "short", day: "numeric" })} —{" "}
          {detail(selectedCell)}
        </div>
      )}
    </div>
  );
}

export function BackupPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { backup, setBackup, onResetSettings, onNotify } = ctx;
  const [includeRecordings, setIncludeRecordings] = useState(true);
  const [creating, setCreating] = useState(false);
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState("");
  const [draftCount, setDraftCount] = useState<string | null>(null);
  const latest = backup?.lastBackup;
  const saveSchedule = async (frequency: BackupSchedule, choose = false, count?: number) => {
    if (!backup || saving) return;
    setSaving(true);
    setFeedback("");
    try {
      let folder = backup.destination;
      if (choose || (frequency !== "off" && !folder)) {
        const picked = await pickFolder();
        if (!picked) return;
        folder = picked;
      }
      setBackup(await setBackupSchedule(frequency, count ?? backup.retentionCount, folder));
    } catch (err) {
      setFeedback(String(err));
    } finally {
      setSaving(false);
    }
  };

  const [restorePath, setRestorePath] = useState("");
  const [inspected, setInspected] = useState<BackupArchiveInfo | null>(null);
  const [restoreConfirmOpen, setRestoreConfirmOpen] = useState(false);
  const [restoreStagedMsg, setRestoreStagedMsg] = useState<string | null>(null);

  const [resetConfirmOpen, setResetConfirmOpen] = useState(false);

  return (
    <>
      {/* 1. Back up local data */}
      <SettingTile
        icon={<FolderArchive size={17} className="ow-ic-blue" />}
        title="Back up local data"
        description="Keep a local copy of your settings, transcripts, meetings, and walkthroughs."
        fullWidthBody
      >
        <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
          <div style={{ fontSize: "13px", fontWeight: 600 }}>
            Last backup:{" "}
            {latest ? new Date(latest.createdAt).toLocaleString() : backup ? "No backup created yet" : "Loading…"}
          </div>
          {latest && <div className="ow-muted" style={{ overflowWrap: "anywhere" }}>
            {formatBytes(latest.sizeBytes)} · {latest.filePath}
          </div>}
          <div className="ow-row ow-row--between ow-row--wrap" style={{ gap: "10px" }}>
            <label className="ow-row" style={{ gap: "8px", fontSize: "13px", cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={includeRecordings}
                disabled={creating}
                onChange={(e) => setIncludeRecordings(e.target.checked)}
              />
              <span>Include saved recordings and captures</span>
            </label>
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              disabled={creating}
              onClick={async () => {
                setCreating(true);
                try {
                  const created = await saveBackupArchive(includeRecordings);
                  if (!created) return;
                  setInspected(created);
                  setRestorePath(created.filePath || created.fileName);
                  onNotify("success", `Created backup ${created.fileName}`);
                } catch (err) {
                  onNotify("error", `Backup failed: ${String(err)}`);
                } finally {
                  setCreating(false);
                }
              }}
            >
              <FolderArchive size={13} />
              {creating ? "Creating…" : "Create backup…"}
            </button>
          </div>
          <div className="ow-muted" style={{ fontSize: "11.5px", lineHeight: 1.45 }}>
            Speech models, API keys, and paired device credentials are excluded. Backup files are
            not encrypted — keep them in a private location.
          </div>
        </div>
      </SettingTile>

      {/* 2. Schedule + Calendar */}
      <SettingTile
        icon={<FolderArchive size={17} className="ow-ic-blue" />}
        title="Schedule"
        description="Plan automatic backups and see the dates at a glance."
        fullWidthBody
      >
        <div className="ow-sd-backup-sched">
          <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
            <label className="ow-field">
              <span className="ow-field__label">Frequency</span>
              <select
                className="ow-select"
                value={backup?.frequency ?? "off"}
                disabled={!backup || saving || creating}
                onChange={e => void saveSchedule(e.target.value as BackupSchedule)}
              >
                <option value="off">Off</option>
                <option value="daily">Daily</option>
                <option value="weekly">Weekly</option>
              </select>
            </label>

            <label className="ow-field">
              <span className="ow-field__label">Save to</span>
              <div className="ow-row" style={{ gap: 6 }}>
                <input className="ow-input ow-mono" readOnly style={{ flex: 1, minWidth: 0 }}
                  placeholder="Choose a folder" value={backup?.destination ?? ""} title={backup?.destination} />
                <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                  disabled={!backup || saving || creating} aria-label="Choose automatic backup folder"
                  onClick={() => backup && void saveSchedule(backup.frequency, true)}>
                  <FolderOpen size={15} /> Browse…
                </button>
              </div>
            </label>

            <label className="ow-field">
              <span className="ow-field__label">Keep latest</span>
              <input
                type="number"
                min={1}
                max={100}
                className="ow-input"
                value={draftCount ?? backup?.retentionCount ?? ""}
                disabled={!backup || saving || creating}
                onChange={e => setDraftCount(e.target.value)}
                onKeyDown={e => { if (e.key === "Enter") e.currentTarget.blur(); }}
                onBlur={e => {
                  setDraftCount(null);
                  if (!backup || draftCount === null) return;
                  const count = e.target.valueAsNumber;
                  if (!Number.isInteger(count) || count < 1 || count > 100) {
                    setFeedback("Keep between 1 and 100 automatic backups.");
                  } else if (count !== backup.retentionCount) {
                    void saveSchedule(backup.frequency, false, count);
                  }
                }}
              />
            </label>

            {(feedback || backup?.lastError) && <div role="alert" className="ow-muted">{feedback || backup?.lastError}</div>}
            {backup?.nextBackupAt && <div className="ow-muted">
              Next backup · {new Date(backup.nextBackupAt * 1000).toLocaleString()}
            </div>}
            <div className="ow-muted" style={{ fontSize: "11.5px", lineHeight: 1.45 }}>
              Runs while OpenWhisper is open and idle, with saved recordings included. Only older
              automatic backups in the selected folder are removed.
            </div>
          </div>

          <BackupCalendar
            schedule={backup?.frequency ?? "off"}
            lastBackupIso={latest?.createdAt ?? null}
            nextBackupAt={backup?.nextBackupAt ?? null}
          />
        </div>
      </SettingTile>

      {/* 3. Inspect and restore */}
      <SettingTile
        icon={<RotateCcw size={17} className="ow-ic-blue" />}
        title="Inspect and restore"
        description="Review an .owbackup or legacy .fvbackup archive before staging a sanitized restore."
        fullWidthBody
      >
        <div className="ow-row ow-row--wrap" style={{ gap: "8px" }}>
          <input
            className="ow-input ow-mono"
            style={{ flex: "1 1 240px" }}
            placeholder="path/to/archive.owbackup or .fvbackup"
            value={restorePath}
            onChange={(e) => setRestorePath(e.target.value)}
          />
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            disabled={!restorePath.trim()}
            onClick={async () => {
              try {
                const info = await inspectBackupArchive(restorePath);
                setInspected(info);
                setRestoreStagedMsg(null);
              } catch (err) {
                onNotify("error", `Inspect failed: ${String(err)}`);
              }
            }}
          >
            Inspect backup…
          </button>
          <button
            type="button"
            className="ow-btn ow-btn--primary ow-btn--sm"
            disabled={!inspected || !inspected.checksumValid}
            onClick={() => setRestoreConfirmOpen(true)}
          >
            Restore and restart
          </button>
        </div>

        {inspected && (
          <div className="ow-sd-subcard" style={{ marginTop: "8px", display: "flex", flexDirection: "column", gap: "6px" }}>
            <div className="ow-row ow-row--between ow-row--wrap">
              <div className="ow-row" style={{ gap: "6px" }}>
                <strong className="ow-mono" style={{ fontSize: "12.5px" }}>
                  {inspected.fileName}
                </strong>
                <Badge size="sm" tone={inspected.format === "owbackup" ? "accent" : "purple"}>
                  .{inspected.format}
                </Badge>
                <Badge size="sm" tone={inspected.checksumValid ? "success" : "danger"}>
                  {inspected.checksumValid ? "SHA-256 Valid" : "Invalid Checksum"}
                </Badge>
              </div>
              <span className="ow-muted" style={{ fontSize: "12px" }}>
                {formatBytes(inspected.sizeBytes)} · Schema v{inspected.schemaVersion}
              </span>
            </div>
            <div className="ow-muted" style={{ fontSize: "12px" }}>
              {inspected.entryCount} transcripts · {inspected.meetingCount} meetings ·{" "}
              {inspected.dictionaryCount} dictionary words
            </div>
            {(inspected.sanitizerNotes ?? []).length > 0 && (
              <ul style={{ margin: "2px 0 0 18px", padding: 0, fontSize: "11.5px", color: "var(--ow-text-secondary)" }}>
                {inspected.sanitizerNotes.map((n) => (
                  <li key={n}>{n}</li>
                ))}
              </ul>
            )}
          </div>
        )}

        {restoreStagedMsg && (
          <StatusBanner tone="success" title="Restore staged" message={restoreStagedMsg} />
        )}
      </SettingTile>

      {/* 4. Import OpenWhisper data */}
      <SettingTile
        icon={<FolderInput size={17} className="ow-ic-purple" />}
        title="Import OpenWhisper data"
        description="Bring over your history, meetings, dictionary and settings. Close the old app before importing."
      >
        <ProfileImport notify={onNotify} />
      </SettingTile>

      {/* 5. Reset all settings */}
      <SettingTile
        icon={<RotateCcw size={17} className="ow-ic-amber" />}
        title="Reset all settings"
        description="Restore all OpenWhisper preferences to factory defaults without deleting your history database."
        trailing={
          <button
            type="button"
            className="ow-btn ow-btn--danger-outline ow-btn--sm"
            onClick={() => setResetConfirmOpen(true)}
          >
            Reset all settings
          </button>
        }
      />

      {/* Restore Confirmation Modal */}
      <Modal
        open={restoreConfirmOpen}
        title="Stage sanitized restore?"
        subtitle="Your current data will be preserved for rollback until restart completes."
        onClose={() => setRestoreConfirmOpen(false)}
        footer={
          <>
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              onClick={() => setRestoreConfirmOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary"
              onClick={async () => {
                if (!inspected) return;
                setRestoreConfirmOpen(false);
                try {
                  const res = await stageBackupRestore(inspected.filePath || inspected.fileName);
                  setRestoreStagedMsg(res.message);
                  onNotify("success", "Sanitized restore staged for next restart");
                } catch (err) {
                  onNotify("error", `Stage restore failed: ${String(err)}`);
                }
              }}
            >
              Stage restore
            </button>
          </>
        }
      >
        <StatusBanner
          tone="warning"
          message="Restore sanitizer strips machine-specific paths, stale tokens, and paired remote bindings before applying atomically on next launch."
        />
      </Modal>

      {/* Reset All Settings Confirmation Modal */}
      <Modal
        open={resetConfirmOpen}
        title="Reset all settings to defaults?"
        subtitle="Preferences return to defaults. Your History, Meetings, and Walkthroughs stay untouched."
        onClose={() => setResetConfirmOpen(false)}
        footer={
          <>
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              onClick={() => setResetConfirmOpen(false)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--danger"
              onClick={async () => {
                setResetConfirmOpen(false);
                try {
                  await onResetSettings();
                  onNotify("success", "Settings restored to defaults");
                } catch (err) {
                  onNotify("error", `Reset failed: ${String(err)}`);
                }
              }}
            >
              Reset settings
            </button>
          </>
        }
      >
        <p className="ow-muted" style={{ fontSize: "13px" }}>
          Theme, hotkeys, speech engine defaults, and overlay settings will be reset.
        </p>
      </Modal>
    </>
  );
}
