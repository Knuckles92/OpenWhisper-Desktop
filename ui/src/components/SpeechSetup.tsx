import { useEffect, useState } from "react";
import {
  downloadComponent,
  getRuntimeStatus,
  listComponents,
  reloadRuntime,
  subscribeEvent,
  type AppSettings,
  type ComponentInfo,
} from "../lib/ipc";
import { speechDownloadPlan, type SpeechDownloadPlan } from "../lib/runtimeChoice";
import { isUsableComponent } from "../lib/modelDownloads";
import { useSpeechDownload } from "./SpeechDownloadPrompt";
import { formatBytes } from "../lib/format";

function setupPlan(settings: AppSettings, catalog: ComponentInfo[]) {
  const model = catalog.find(c => c.id === settings.selectedModelId);
  if (!model || model.status === "unavailable") throw new Error("Unavailable on this platform — " + settings.selectedModelId);
  if (model.restartRequired) throw new Error("Restart RustyWhisper to finish installing " + model.name);
  const plan = speechDownloadPlan(model, catalog, settings);
  if (plan.problem) throw new Error(plan.problem);
  return plan;
}

function missing({model, runtime}: SpeechDownloadPlan) {
  return [...(runtime ? [runtime] : []), ...(isUsableComponent(model) ? [] : [model])];
}

export function speechPackages(settings: AppSettings, catalog: ComponentInfo[]) {
  return missing(setupPlan(settings, catalog));
}

// Subscribe before starting a download. The command returns before verification,
// extraction and the post-install runtime reload have completed.
export async function installSpeechPackage(pkg: ComponentInfo, report: (message: string) => void, onceOfflineModel?: string) {
  let unsubscribe: (() => void) | undefined;
  try {
    const done = new Promise<void>((resolve, reject) => {
      subscribeEvent("download:progress", (event) => {
        if (event.id !== pkg.id) return;
        report(event.message);
        if (event.status === "installed") resolve();
        if (["error", "staged", "canceled"].includes(event.status)) reject(new Error(event.message));
      }, { requireNativeListener: true }).then(async (off) => {
        unsubscribe = off;
        const result = await downloadComponent(pkg.id, true, onceOfflineModel);
        if (!result.started) reject(new Error(result.message));
      }).catch(reject);
    });
    await done;
  } finally {
    unsubscribe?.();
  }
}

export function SpeechSetup({ settings, onSettings, onUpdateSettings }: {
  settings: AppSettings;
  onSettings: () => void;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
}) {
  const [plan, setPlan] = useState<SpeechDownloadPlan>();
  const packages = plan && missing(plan);
  const [message, setMessage] = useState("");
  const [pending, setPending] = useState(0);
  const busy = pending > 0;
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    setPlan(undefined);
    void listComponents().then((catalog) => {
      if (active) setPlan(setupPlan(settings, catalog));
    }).catch((err) => { if (active) setMessage(String(err)); });
    return () => { active = false; };
  }, [settings, attempt]);

  const run = async (pkg?: ComponentInfo, onceOfflineModel?: string) => {
    setPending(n => n + 1);
    try {
      if (pkg) await installSpeechPackage(pkg, setMessage, onceOfflineModel);
      // Native installs reload the selected runtime before emitting "installed".
      const status = pkg ? await getRuntimeStatus() : await reloadRuntime();
      setMessage(status.message);
      if (!status.ready) setAttempt((n) => n + 1);
    } catch (err) {
      setMessage(String(err));
      setAttempt((n) => n + 1);
    } finally {
      setPending(n => n - 1);
    }
  };
  const {review, prompt} = useSpeechDownload({settings, onUpdateSettings, onSettings, download:run});
  return (
    <div className="ow-speech-setup">
      <div role="status">
        {message}
        {!busy && packages?.map((pkg) => (
          <div key={pkg.id}>{pkg.name} · {formatBytes(pkg.sizeBytes)} · {pkg.kind === "model" ? "Hugging Face" : "GitHub"}</div>
        ))}
      </div>
      <div className="ow-row">
        {plan && packages && (
          <button type="button" className="ow-btn ow-btn--primary ow-btn--sm" disabled={busy}
            onClick={() => packages.length ? review(plan) : void run()}>
            {busy ? "Installing…" : packages.length ? "Download and install" : "Reload speech engine"}
          </button>
        )}
        <button type="button" className="ow-studio-link" disabled={busy} onClick={onSettings}>Manage downloads</button>
      </div>
      {prompt}
    </div>
  );
}
