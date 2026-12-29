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
import { usesTranscribeCpp } from "../lib/speechEngines";
import { formatBytes } from "../lib/format";

export function speechPackages(settings: AppSettings, catalog: ComponentInfo[]) {
  const device = settings.computeDevice;
  const installed = catalog.find((c) => c.id.startsWith("asr-nvidia-") && c.status === "installed");
  const runtime = usesTranscribeCpp(settings.selectedBackend)
    ? "asr-transcribe"
    : device === "auto" ? installed?.id ?? "asr-nvidia-cpu" : "asr-nvidia-" + device;
  return [runtime, settings.selectedModelId].map((id) => {
    const pkg = catalog.find((c) => c.id === id);
    if (!pkg || pkg.status === "unavailable") throw new Error("Unavailable on this platform — " + id);
    if (pkg.restartRequired) throw new Error("Restart OpenWhisper to finish installing " + pkg.name);
    return pkg;
  }).filter((pkg) => pkg.status !== "installed");
}

// Subscribe before starting a download. The command returns before verification,
// extraction and the post-install runtime reload have completed.
export async function installSpeechPackage(pkg: ComponentInfo, report: (message: string) => void) {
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
        const result = await downloadComponent(pkg.id, true);
        if (!result.started) reject(new Error(result.message));
      }).catch(reject);
    });
    await done;
  } finally {
    unsubscribe?.();
  }
}

export function SpeechSetup({ settings, onSettings }: {
  settings: AppSettings;
  onSettings: () => void;
}) {
  const [packages, setPackages] = useState<ComponentInfo[] | null>(null);
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    setPackages(null);
    void listComponents().then((catalog) => {
      if (active) setPackages(speechPackages(settings, catalog));
    }).catch((err) => { if (active) setMessage(String(err)); });
    return () => { active = false; };
  }, [settings, attempt]);

  const offline = settings.hfAccessPolicy === "offline" && packages?.some((pkg) => pkg.kind === "model");
  const run = async () => {
    if (busy || offline || !packages) return;
    setBusy(true);
    try {
      for (const pkg of packages) await installSpeechPackage(pkg, setMessage);
      // Native installs reload the selected runtime before emitting "installed".
      const status = packages.length ? await getRuntimeStatus() : await reloadRuntime();
      setMessage(status.message);
      if (!status.ready) setAttempt((n) => n + 1);
    } catch (err) {
      setMessage(String(err));
      setAttempt((n) => n + 1);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="ow-speech-setup">
      <div role="status">
        {offline ? "Model downloads are disabled in Settings." : message}
        {!busy && !offline && packages?.map((pkg) => (
          <div key={pkg.id}>{pkg.name} · {formatBytes(pkg.sizeBytes)} · {pkg.kind === "model" ? "Hugging Face" : "GitHub"}</div>
        ))}
      </div>
      <div className="ow-row">
        {packages && !offline && (
          <button type="button" className="ow-btn ow-btn--primary ow-btn--sm" disabled={busy} onClick={() => void run()}>
            {busy ? "Installing…" : packages.length ? "Download and install" : "Reload speech engine"}
          </button>
        )}
        <button type="button" className="ow-studio-link" disabled={busy} onClick={onSettings}>Manage downloads</button>
      </div>
    </div>
  );
}
