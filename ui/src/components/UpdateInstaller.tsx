import { useEffect, useRef, useState } from "react";
import {
  appUpdateProgress, cancelAppUpdate, downloadAndApplyUpdate, subscribeEvent, windowClose,
  type AppUpdateProgress, type UpdateCheckResult,
} from "../lib/ipc";

export function installChoice(result?: UpdateCheckResult | null) {
  if (!result?.sourceConfigured || !result.updateAvailable || !result.packageKind ||
      !result.downloadUrl || !result.sha256 || !/^[0-9a-f]{64}$/i.test(result.sha256)) return;
  return {
    downloadUrl: result.downloadUrl,
    sha256: result.sha256,
    label: { archive: "Download and install", setup: "Download and open setup", disk_image: "Download and open disk image" }[result.packageKind],
  };
}

export function UpdateInstaller({ result, checking, onBusy }: {
  result?: UpdateCheckResult | null;
  checking: boolean;
  onBusy: (busy: boolean) => void;
}) {
  const [progress, setProgress] = useState<AppUpdateProgress | null>(null);
  const [starting, setStarting] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [error, setError] = useState("");
  const [listening, setListening] = useState(false);
  const lastEvent = useRef(0);
  const active = !!progress && ["downloading", "verifying", "preparing", "handoff"].includes(progress.status);
  const handoff = progress?.status === "applying" || progress?.status === "opened";
  const choice = installChoice(result);

  useEffect(() => { onBusy(starting || active); }, [starting, active, onBusy]);
  useEffect(() => {
    let mounted = true;
    let unlisten: (() => void) | undefined;
    void subscribeEvent("download:progress", event => {
      if (mounted && event.id === "app-update" && event.transactionId) {
        lastEvent.current++;
        setProgress({ ...event, transactionId: event.transactionId });
      }
    }, {requireNativeListener: true}).then(async stop => {
      if (!mounted) return stop();
      unlisten = stop;
      const before = lastEvent.current;
      const current = await appUpdateProgress();
      if (!mounted) return;
      if (before === lastEvent.current) setProgress(current);
      setListening(true);
    }).catch(err => { if (mounted) setError(String(err)); });
    return () => { mounted = false; unlisten?.(); };
  }, []);

  const start = async (asset: { downloadUrl: string; sha256: string }) => {
    if (starting || active || !result || !listening) return;
    setError("");
    setStarting(true);
    setStopping(false);
    setProgress(null);
    try {
      const out = await downloadAndApplyUpdate(asset.downloadUrl, asset.sha256, result.latestVersion);
      if (!out.started || !out.transactionId) {
        setError(out.message || "Could not start the update.");
        return;
      }
      const transactionId = out.transactionId;
      setProgress(current => current?.transactionId === transactionId ? current : {
        id: "app-update", transactionId, bytesDownloaded: 0, totalBytes: 0, percent: 0,
        status: "downloading", message: out.message,
      });
    } catch (err) {
      setError(String(err));
    } finally { setStarting(false); }
  };

  const stop = async () => {
    if (!progress || stopping) return;
    setStopping(true);
    try {
      if (!await cancelAppUpdate(progress.transactionId)) {
        setStopping(false);
        const before = lastEvent.current;
        const current = await appUpdateProgress();
        if (before === lastEvent.current) setProgress(current);
      }
    } catch (err) {
      setStopping(false);
      setError(String(err));
    }
  };

  if (!progress && !error && !result?.updateAvailable) return null;
  return <div className="ow-update-progress">
    {error && <p role="alert">{error}</p>}
    {progress && <div role={progress.status === "error" ? "alert" : "status"}>
      {active && stopping ? "Canceling update…" : progress.message}
      {active && progress.status === "downloading" && progress.totalBytes > 0 && <> {progress.percent}%</>}
    </div>}
    {active && progress && <div className="ow-row" style={{gap: 12}}>
      <progress aria-label="Update download" max={100} value={progress.totalBytes ? progress.percent : undefined} />
      {progress.status !== "handoff" && <button type="button" className="ow-btn" disabled={stopping} onClick={() => void stop()}>Stop</button>}
    </div>}
    {handoff && <button type="button" className="ow-btn ow-btn--primary" onClick={() => void windowClose(true).catch(err => setError(String(err)))}>
      Quit to finish update
    </button>}
    {!active && !handoff && result?.updateAvailable && (choice
      ? <div className="ow-row" style={{gap: 8, flexWrap: "wrap"}}>
          <button type="button" className="ow-btn ow-btn--primary" disabled={starting || checking || !listening}
            onClick={() => void start(choice)}>{choice.label}</button>
          {progress?.status === "error" && result.setupFallback &&
            <button type="button" className="ow-btn" disabled={starting || checking || !listening}
              onClick={() => void start(result.setupFallback!)}>Use verified setup instead</button>}
        </div>
      : <p>No verified package is available for this installation. Use the installer or your package manager.</p>)}
  </div>;
}
