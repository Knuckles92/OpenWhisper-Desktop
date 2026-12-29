import {
  downloadComponent, listComponents, subscribeEvent,
  type ComponentInfo, type DownloadProgressEvent, type DownloadProfile, type SpeechModelInfo,
} from "./ipc";
import { LOCAL_ENGINES } from "./speechEngines";
import { formatBytes } from "./format";

export function modelStorage(models: SpeechModelInfo[]) {
  const catalog = models.filter(m => m.backend !== "remote" && m.backend !== "openai_api");
  const byEngine = new Map<string, number>();
  let bytes = 0, installed = 0;
  for (const model of catalog) {
    if (!model.installed) continue;
    const size = model.storageBytes ?? model.sizeMb * 1024 * 1024;
    const label = LOCAL_ENGINES.find(engine => engine.id === model.backend)?.label || model.family;
    byEngine.set(label, (byEngine.get(label) ?? 0) + size);
    bytes += size;
    installed++;
  }
  const engines = Array.from(byEngine, ([name, size]) => ({name, size}));
  return {bytes, engines, installed, total: catalog.length};
}

export function modelRailCaption(models: SpeechModelInfo[], progress: Record<string, DownloadProgressEvent>) {
  const active = models.find(m => ["downloading", "extracting", "verifying"].includes(progress[m.id]?.status));
  if (active) {
    const item = progress[active.id];
    return "Downloading " + active.name + (item.totalBytes ? " · " + Math.round(item.percent) + "%" : "…");
  }
  const {bytes, installed, total} = modelStorage(models);
  return total ? `${installed} of ${total} · ${formatBytes(bytes)}` : "Checking downloaded models…";
}

type Model = SpeechModelInfo;
export function isUsableComponent(item: ComponentInfo) {
  return ["installed", "external", "update_available"].includes(item.status);
}

export function componentActions(c: ComponentInfo) {
  const staged = c.restartRequired || c.status === "staged" || c.status === "pending_removal";
  const install: Record<string, string> = {
    available:"Install", update_available:"Update", incompatible:"Reinstall", broken:"Repair",
  };
  const labels: Record<string, string> = {
    available:"Not installed", installed:"Installed", external:"Available", update_available:"Update available",
    incompatible:"Update required", broken:"Damaged", staged:"Staged", pending_removal:"Pending removal",
    unavailable:"Unavailable",
  };
  return {
    staged,
    install: staged ? "" : (install[c.status] ?? ""),
    remove: !staged && ["installed","broken","incompatible","update_available"].includes(c.status),
    label: labels[c.status] ?? c.status,
    warning: staged || ["broken","incompatible","update_available"].includes(c.status),
  };
}
export const modelOrders = {
  recommended: "Recommended", downloaded: "Downloaded first", size: "Smallest first",
  name: "Name A–Z", family: "By family", engine: "By engine",
};
export type ModelOrder = keyof typeof modelOrders;
export type ModelStatus = "all" | "downloaded" | "missing";

export function downloadTarget(target = "") {
  const components = target.startsWith("component:") || target === "Components & runtimes";
  const inspector = /^(?:model|component):(.+)$/.exec(target)?.[1];
  const engine = LOCAL_ENGINES.find(e => target === "engine:" + e.id)?.id ?? "";
  return {tab: components ? "components" as const : "models" as const, inspector, engine};
}

export function visibleModels(models: Model[], family: string, query: string, status: ModelStatus, sort: ModelOrder,
  profiles?: Map<string, DownloadProfile>, backend = "") {
  const q = query.trim().toLowerCase();
  const families = [...new Set(models.map(m => m.family))];
  const engine = (m: Model) => LOCAL_ENGINES.findIndex(e => e.id === m.backend);
  const size = (m: Model) => m.sizeMb > 0 ? m.sizeMb : Infinity;
  return models.filter(m => {
    if (backend && m.backend !== backend) return false;
    if (family === "installed" ? !m.installed : family !== "all" && m.family !== family) return false;
    if (status !== "all" && m.installed !== (status === "downloaded")) return false;
    if (!q) return true;
    const repo = profiles?.get(m.id)?.facts.find(([label]) => label === "Repository")?.[1];
    return [m.id, m.name, m.family, m.backend, m.languages, m.description, repo].join(" ").toLowerCase().includes(q);
  }).sort((a, b) => {
    const byName = a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
    const byInstalled = Number(b.installed) - Number(a.installed);
    const bySize = size(a) - size(b);
    if (sort === "size") return bySize || byName;
    if (sort === "downloaded") return byInstalled || byName;
    if (sort === "name") return byName;
    const group = sort === "family" ? families.indexOf(a.family) - families.indexOf(b.family)
      : sort === "engine" ? engine(a) - engine(b) : 0;
    return group || byInstalled || bySize || byName;
  });
}

/** Keep the native catalog's order and exact published sizes, regardless of visible sorting. */
export function missingModels(models: Model[], components: ComponentInfo[]) {
  const missing = new Set(models.filter(m => !m.installed && !m.id.startsWith("custom-")).map(m => m.id));
  return components.filter(c => c.kind === "model" && c.status === "available" && missing.has(c.id));
}

export function estimatedSize(items: ComponentInfo[]) {
  return items.every(c => c.sizeBytes > 0) ? items.reduce((n, c) => n + c.sizeBytes, 0) : null;
}

interface Batch {
  running: boolean;
  stopped: boolean;
  items: ComponentInfo[];
  current: number;
  completed: number;
  failures: string[];
  progress?: DownloadProgressEvent;
}

const native = {
  list: listComponents,
  listen: (listener: (event: DownloadProgressEvent) => void) =>
    subscribeEvent("download:progress", listener, {requireNativeListener:true}),
  start: downloadComponent,
};

/** A single queue continues across Settings page changes and dialog close/reopen. */
export class ModelDownloadQueue {
  private state: Batch = { running:false, stopped:false, items:[], current:0, completed:0, failures:[] };
  private listeners = new Set<() => void>();
  private readonly driver: typeof native;

  constructor(driver = native) { this.driver = driver; }
  snapshot = () => this.state;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };
  private set(change: Partial<Batch>) {
    this.state = {...this.state, ...change};
    for (const listener of this.listeners) listener();
  }
  stop = () => {
    if (this.state.running) this.set({stopped:true});
  };

  async run(plan: ComponentInfo[]) {
    if (this.state.running || !plan.length) return;
    const items = [...new Map(plan.map(item => [item.id, item])).values()];
    this.set({running:true, stopped:false, current:0, items, completed:0, failures:[], progress:undefined});
    try {
      for (const [current, item] of items.entries()) {
        if (this.state.stopped) break;
        this.set({current, progress:undefined});
        try {
          // Recheck before granting each item. Another window may have installed it already.
          const fresh = (await this.driver.list()).find(c => c.id === item.id && c.kind === "model");
          if (this.state.stopped) break;
          if (!fresh || fresh.modelsDir !== item.modelsDir || fresh.version !== item.version ||
              fresh.sizeBytes !== item.sizeBytes || fresh.hfOffline) {
            this.stop();
            throw new Error("The catalog or download policy changed. Review the models again.");
          }
          if (fresh.status !== "installed") {
            if (fresh.status !== "available") throw new Error("Unavailable for download.");
            await this.transfer(item.id);
          }
          this.set({completed:this.state.completed + 1});
        } catch (error) {
          this.set({failures:[...this.state.failures, `${item.name} · ${error instanceof Error ? error.message : String(error)}`]});
        }
      }
    } finally {
      this.set({running:false, progress:undefined});
    }
  }

  private async transfer(id: string) {
    let done!: (progress?: DownloadProgressEvent) => void;
    const terminal = new Promise<DownloadProgressEvent | undefined>(resolve => { done = resolve; });
    // A lost terminal event must not leave the Settings queue locked forever.
    // Stop the queue on silence, since a native transfer might still be running.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const resetTimer = () => {
      clearTimeout(timer);
      timer = setTimeout(() => done(), 10 * 60 * 1000);
    };
    // The worker can emit a terminal event before the start command returns.
    const off = await this.driver.listen(event => {
      if (event.id !== id) return;
      resetTimer();
      this.set({progress:event});
      if (["installed","error","canceled","staged"].includes(event.status)) done(event);
    });
    try {
      resetTimer();
      const response = await this.driver.start(id, true);
      if (!response.started) {
        if (["offline", "busy", "consent_required"].includes(response.status)) this.stop();
        throw new Error(response.message);
      }
      if (response.status === "installed") return;
      // 100% downloaded can precede verification. Only the terminal status advances the queue.
      const result = await terminal;
      if (!result) {
        this.stop();
        throw new Error("No progress received. Refresh the model list before trying again.");
      }
      if (result.status !== "installed") throw new Error(result.message || "Download failed.");
    } finally {
      clearTimeout(timer);
      off();
    }
  }
}

export const modelDownloads = new ModelDownloadQueue();
