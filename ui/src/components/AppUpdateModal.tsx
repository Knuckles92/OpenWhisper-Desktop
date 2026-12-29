import { useCallback, useEffect, useState } from "react";
import { RefreshCw, X } from "lucide-react";
import {
  checkForUpdates,
  downloadAndApplyUpdate,
  type AppSettings,
  type UpdateCheckResult,
} from "../lib/ipc";

export interface AppUpdateModalProps {
  open: boolean;
  settings: AppSettings;
  initialResult?: UpdateCheckResult | null;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onResultChange?: (result: UpdateCheckResult | null) => void;
  onClose: () => void;
  onNotify?: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

export function AppUpdateModal({
  open,
  settings,
  initialResult = null,
  onUpdateSettings,
  onResultChange,
  onClose,
  onNotify,
}: AppUpdateModalProps) {
  const [result, setResult] = useState<UpdateCheckResult | null>(initialResult);
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [progress, setProgress] = useState(0);
  const [error, setError] = useState<string | null>(null);

  const runCheck = useCallback(async () => {
    setChecking(true);
    setError(null);
    try {
      const res = await checkForUpdates();
      setResult(res);
      onResultChange?.(res);
    } catch (err) {
      setError(String(err));
    } finally {
      setChecking(false);
    }
  }, [onResultChange]);

  useEffect(() => {
    if (!open) return;
    if (initialResult) {
      setResult(initialResult);
    } else {
      void runCheck();
    }
  }, [open, initialResult, runCheck]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !installing) {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, installing, onClose]);

  if (!open) return null;

  const handleInstall = async () => {
    if (!result || installing) return;
    setInstalling(true);
    setProgress(25);
    setError(null);
    try {
      const out = await downloadAndApplyUpdate(
        result.downloadUrl ?? "",
        result.sha256 ?? "",
        result.latestVersion
      );
      setProgress(100);
      onNotify?.(
        "success",
        out.message || (out.started ? "Update staged — restart to finish" : "Update applied")
      );
    } catch (err) {
      setError(String(err));
      onNotify?.("error", `Update failed: ${String(err)}`);
    } finally {
      setInstalling(false);
    }
  };

  const titleText = checking
    ? "Checking for updates..."
    : error
      ? "Couldn't check for updates"
      : result && !result.sourceConfigured
        ? "No update source configured"
        : result?.updateAvailable
          ? `OpenWhisper ${result.latestVersion} is available`
          : "OpenWhisper is up to date";

  const subtitleText = checking
    ? "Contacting release channel…"
    : error
      ? error
      : result
        ? `You have ${result.currentVersion} (${result.channel} channel).`
        : "Checking installed version…";

  return (
    <div className="ow-modal-backdrop" role="dialog" aria-modal="true" aria-label="Software Updates" onClick={() => !installing && onClose()}>
      <div className="ow-update-dialog" onClick={(e) => e.stopPropagation()}>
        <div className="ow-update-dialog__head">
          <div>
            <h2 className="ow-update-dialog__title">{titleText}</h2>
            <p className="ow-update-dialog__sub">{subtitleText}</p>
          </div>
          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--icon"
            disabled={installing}
            onClick={onClose}
            aria-label="Close update dialog"
          >
            <X size={16} />
          </button>
        </div>

        {/* WHAT'S NEW scrollable card */}
        <div className="ow-update-notes">
          <div className="ow-update-notes__kicker">WHAT&apos;S NEW</div>
          <div className="ow-update-notes__body ow-selectable">
            {result?.releaseNotes
              ? result.releaseNotes
              : checking
                ? "Fetching release notes…"
                : "Performance, stability, and desktop parity improvements across dictation, walkthroughs, and Meeting Mode."}
          </div>
        </div>

        {/* Download progress panel */}
        {installing && (
          <div className="ow-update-progress">
            <div className="ow-row ow-row--between" style={{ fontSize: "12px" }}>
              <span>Downloading &amp; verifying update…</span>
              <span>{progress}%</span>
            </div>
            <div className="ow-update-progress__track">
              <div className="ow-update-progress__fill" style={{ width: `${progress}%` }} />
            </div>
          </div>
        )}

        {/* Preference checkboxes matching app_update_dialog/available PNG */}
        <div className="ow-update-checks">
          <label className="ow-update-check">
            <input
              type="checkbox"
              checked={!settings.notifyUpdates}
              onChange={(e) => void onUpdateSettings({ notifyUpdates: !e.target.checked })}
            />
            <span>Don&apos;t notify me again</span>
          </label>
          <label className="ow-update-check">
            <input
              type="checkbox"
              checked={!settings.checkForUpdates}
              onChange={(e) => void onUpdateSettings({ checkForUpdates: !e.target.checked })}
            />
            <span>Don&apos;t check automatically</span>
          </label>
        </div>

        <hr className="ow-divider" />

        {/* Footer */}
        <div className="ow-update-dialog__foot">
          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--sm"
            disabled={checking || installing}
            onClick={() => void runCheck()}
          >
            <RefreshCw size={13} />
            Check again
          </button>

          <div className="ow-row" style={{ gap: "10px" }}>
            <button
              type="button"
              className="ow-btn"
              disabled={installing}
              onClick={onClose}
            >
              {result?.updateAvailable ? "Later" : "Close"}
            </button>
            {result?.updateAvailable && (
              <button
                id="primaryButton"
                type="button"
                className="ow-btn ow-btn--primary"
                disabled={installing}
                onClick={() => void handleInstall()}
              >
                {installing ? "Downloading..." : "Download and install"}
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
