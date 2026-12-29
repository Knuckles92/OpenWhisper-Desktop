import { useEffect, useRef, useState } from "react";
import { Copy } from "lucide-react";
import { copyWalkthroughScreenshot, getWalkthroughScreenshot } from "../lib/ipc";
import { Modal } from "./Modal";

interface CopyProps {
  version: number;
  disabled: boolean;
  onNotify: (kind: "success" | "error", message: string) => void;
}

export function ScreenshotCopy({ id, version, shotId, disabled, onNotify }: CopyProps & {
  id: string; shotId: string;
}) {
  const [copying, setCopying] = useState(false);
  const copy = async () => {
    setCopying(true);
    try {
      await copyWalkthroughScreenshot(id, version, shotId);
      onNotify("success", "Screenshot copied.");
    } catch (error) {
      onNotify("error", `Couldn't copy the screenshot. ${String(error)}`);
    } finally {
      setCopying(false);
    }
  };
  return <button type="button" className="ow-wt-preview-corner ow-wt-copy-shot"
    aria-label="Copy screenshot" title="Copy this screenshot" disabled={disabled || copying}
    onClick={() => void copy()}>
    <Copy size={16} />
  </button>;
}

export interface ScreenshotSelection {
  id: string;
  name: string;
  background?: string;
}

export function ScreenshotViewer({ guide, version, shot, onClose }: {
  guide: string; version: number; shot: ScreenshotSelection; onClose: () => void;
}) {
  const [src, setSrc] = useState<string>();
  const [error, setError] = useState("");
  const viewport = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const previous = document.activeElement;
    viewport.current?.focus({ preventScroll: true });
    return () => { if (previous instanceof HTMLElement) previous.focus({ preventScroll: true }); };
  }, []);
  useEffect(() => {
    let active = true;
    void getWalkthroughScreenshot(guide, version, shot.id).then(value => {
      if (active) setSrc(value);
    }).catch(err => { if (active) setError(String(err)); });
    return () => { active = false; };
  }, [guide, version, shot.id]);

  return <Modal open wide title={shot.name} onClose={onClose}>
    <div ref={viewport} className="ow-wt-full-image" tabIndex={0} aria-label="Full-size screenshot">
      {error ? <p role="alert">Couldn't open screenshot. {error}</p>
        : src === undefined ? <p role="status">Loading screenshot…</p>
        : src ? <img src={src} alt={shot.name} onError={() => setError("Invalid image.")} />
        : <div style={{ background: shot.background, aspectRatio: "16 / 9" }} />}
    </div>
  </Modal>;
}
