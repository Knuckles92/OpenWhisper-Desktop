import { useEffect, useState } from "react";
import { closeStatsWindow, getAppInfo, getSettings, navigateFromStats, subscribeEvent,
  type AppEventMap } from "../lib/ipc";
import { StatsModal } from "./StatsModal";
import "./components.css";

export default function StatsWindow() {
  const [clientOnly, setClientOnly] = useState<boolean>();
  const [hostMode, setHostMode] = useState(false);
  const [retry, setRetry] = useState(0);
  const [notice, setNotice] = useState<{ message: string; error: boolean }>();
  const host = new URLSearchParams(window.location.search).get("scope") === "host";

  useEffect(() => {
    let active = true;
    let modeChanged = false;
    const listener = subscribeEvent("openwhisper://settings-updated", settings => {
      if (active && settings.desktopMode) {
        modeChanged = true;
        setHostMode(settings.desktopMode === "host");
      }
    });
    void Promise.all([getAppInfo(), getSettings()]).then(([info, settings]) => {
      if (!active) return;
      setClientOnly(Boolean(info.clientOnly));
      if (!modeChanged) setHostMode(settings.desktopMode === "host");
    }).catch(error => {
      if (active) setNotice({ message: String(error), error: true });
    });
    return () => {
      active = false;
      void listener.then(stop => stop());
    };
  }, [retry]);

  useEffect(() => {
    if (!notice || notice.error) return;
    const timer = window.setTimeout(() => setNotice(undefined), 3000);
    return () => window.clearTimeout(timer);
  }, [notice]);

  const failed = (error: unknown) => setNotice({ message: String(error), error: true });
  const navigate = (destination: AppEventMap["stats:feature"]) => void navigateFromStats(destination).catch(failed);
  return <>
    {clientOnly !== undefined && <StatsModal open standalone
      clientOnly={clientOnly} hostMode={hostMode} initialScope={host ? "host" : "local"}
      onOpenFeature={navigate} onToggleHostMode={() => navigate("toggle_host_mode")}
      onClose={() => void closeStatsWindow().catch(failed)}
      onNotify={(kind, message) => setNotice({ message, error: kind === "error" })} />}
    {notice && <div className="ow-reader-window__notice" role={notice.error ? "alert" : "status"}>
      {notice.message}
      <button type="button" className="ow-btn ow-btn--ghost" onClick={() => {
        setNotice(undefined);
        if (clientOnly === undefined) setRetry(count => count + 1);
      }}>{clientOnly === undefined ? "Try again" : "Dismiss"}</button>
    </div>}
  </>;
}
