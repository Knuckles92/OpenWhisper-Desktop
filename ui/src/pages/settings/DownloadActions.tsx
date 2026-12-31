import { useLayoutEffect, useRef, useState } from "react";
import { AlertTriangle, Download, Trash2 } from "lucide-react";
import { cancelComponentDownload, type ComponentInfo } from "../../lib/ipc";
import { componentActions } from "../../lib/modelDownloads";
import type { SettingsSharedContext } from "./destinations";

export function DownloadActions({ component, ctx, modelBusy, onRemove }: {
  component: ComponentInfo;
  ctx: SettingsSharedContext;
  modelBusy: boolean;
  onRemove: (c: ComponentInfo) => void;
}) {
  const { id, status, kind } = component;
  const progress = ctx.downloadProgress[id];
  const downloading = Boolean(component.downloading || ["downloading", "verifying", "extracting"].includes(progress?.status));
  const [stopping, setStopping] = useState(false);
  const [guarded, setGuarded] = useState(false);
  const previous = useRef({status, downloading});
  const controls = componentActions(component);
  const busy = ctx.componentBusy[id] || (kind === "model" && modelBusy);
  const loaded = kind === "model" && ctx.runtime?.loadedModelId === id;
  // Remove can appear under the pointer when a fast install finishes.
  // Do not delay actions for components that were already installed on entry.
  useLayoutEffect(() => {
    const before = previous.current;
    previous.current = {status, downloading};
    if (!downloading) setStopping(false);
    if (!downloading && (before.downloading || (status === "installed" && before.status !== status))) {
      setGuarded(true);
      const timeout = window.setTimeout(() => setGuarded(false), 600);
      return () => window.clearTimeout(timeout);
    }
    setGuarded(false);
  }, [downloading, status]);

  if (controls.staged) return <button type="button" disabled className="ow-btn ow-btn--neutral ow-btn--sm"
    title="Restart RustyWhisper to apply the pending change."><AlertTriangle size={13}/>Restart needed</button>;
  if (downloading && kind !== "model") return <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
    disabled={stopping} onClick={async () => {
      setStopping(true);
      try {
        if (!await cancelComponentDownload(id)) {
          setStopping(false);
          await ctx.refreshAll();
        }
      } catch (err) {
        setStopping(false);
        ctx.onNotify("error", String(err));
      }
    }}>{stopping ? "Canceling…" : "Cancel"}</button>;

  return <>
    {controls.install && <button type="button" className="ow-btn ow-btn--primary ow-btn--sm"
      disabled={busy} onClick={() => ctx.onRequestComponentDownload(component)}>
      <Download size={13}/>{controls.install}
    </button>}
    {controls.remove && <button type="button" className="ow-btn ow-btn--danger-outline ow-btn--sm"
      disabled={busy || guarded || loaded}
      title={loaded ? "Switch models before removing the loaded model" : undefined}
      onClick={() => onRemove(component)}>
      <Trash2 size={13}/>{kind === "model" ? "Delete" : "Remove"}
    </button>}
  </>;
}
