import { useCallback, useEffect, useState } from "react";
import { RefreshCw, X } from "lucide-react";
import { UpdateInstaller } from "./UpdateInstaller";
import {
  checkForUpdates,
  updateReleasePage,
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
}: AppUpdateModalProps) {
  const [result, setResult] = useState<UpdateCheckResult | null>(initialResult);
  const [checking, setChecking] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [hasReleasePage, setHasReleasePage] = useState(false);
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
    void updateReleasePage(false).then(setHasReleasePage).catch(() => setHasReleasePage(false));
    if (initialResult) {
      setResult(initialResult);
      setError(null);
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
                : "No release notes available."}
          </div>
        </div>

        <UpdateInstaller result={result} checking={checking} onBusy={setInstalling} />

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
          {hasReleasePage && <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm"
            onClick={() => void updateReleasePage(true).catch(err => setError(String(err)))}>View releases</button>}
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
          </div>
        </div>
      </div>
    </div>
  );
}
