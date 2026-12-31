import { useEffect, useRef, useState } from "react";
import { isTauriRuntime, restartUpdatedApp, updatedAppNeedsRestart } from "../lib/ipc";
import { Modal } from "./Modal";

export function UpdateRestartOffer({ enabled, disable, onError }: {
  enabled: boolean;
  disable: () => Promise<void>;
  onError: (message: string) => void;
}) {
  const offered = useRef(false);
  const [open, setOpen] = useState(false);
  const [mute, setMute] = useState(false);
  useEffect(() => {
    if (!enabled || offered.current || !isTauriRuntime()) return;
    let active = true;
    const timer = window.setInterval(async () => {
      if (document.hidden || document.querySelector('[aria-modal="true"]')) return;
      const ready = await updatedAppNeedsRestart().catch(() => false);
      if (ready && active && !offered.current && !document.hidden && !document.querySelector('[aria-modal="true"]')) {
        window.clearInterval(timer);
        offered.current = true;
        setOpen(true);
      }
    }, 10_000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [enabled]);

  const respond = async (restart: boolean) => {
    setOpen(false);
    try {
      if (mute) await disable();
      if (restart) await restartUpdatedApp();
    } catch (err) { onError(String(err)); }
  };
  return <Modal open={open} title="Restart RustyWhisper" onClose={() => void respond(false)}
    footer={<>
      <button type="button" className="ow-btn ow-btn--neutral" onClick={() => void respond(false)}>Later</button>
      <button type="button" className="ow-btn ow-btn--primary" onClick={() => void respond(true)}>Restart now</button>
    </>}>
    <p>RustyWhisper was updated while it was running. Restart to finish the update.</p>
    <label className="ow-row">
      <input type="checkbox" checked={mute} onChange={event => setMute(event.target.checked)} />
      Don’t show this again
    </label>
  </Modal>;
}
