import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { macAccess, macAccessTrusted, type AppSettings, type MacAccessStatus } from "../lib/ipc";
import { permissionOffer } from "../lib/macPermissions";
import { Modal } from "./Modal";

export function MacPermissions({ settings, save, report }: {
  settings: AppSettings;
  save: (patch: Partial<AppSettings>) => Promise<void>;
  report: (message: string) => void;
}) {
  const [status, setStatus] = useState<MacAccessStatus>();
  const [notice, setNotice] = useState(false);
  const [open, setOpen] = useState(false);
  const [lost, setLost] = useState(false);
  const [repair, setRepair] = useState(false);
  const [cleared, setCleared] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const launch = useRef(settings);
  const error = useRef(report);
  error.current = report;

  useEffect(() => {
    let active = true;
    const show = () => setOpen(true);
    window.addEventListener("openwhisper:mac-access", show);
    void macAccess("inspect").then(result => {
      if (!active) return;
      const initial = launch.current;
      const offer = permissionOffer(initial, result);
      setStatus(result);
      setLost(offer.lost);
      setNotice(offer.notice);
      if (offer.setup) show();
      if (initial.macosAccessibilityGranted !== result.trusted || offer.markSigned) {
        void save({ macosAccessibilityGranted: result.trusted,
          ...(offer.markSigned ? { macosSigningNoticeSeen: true } : {}) });
      }
    }).catch(err => { if (active) error.current(String(err)); });
    return () => {
      active = false;
      window.removeEventListener("openwhisper:mac-access", show);
    };
  }, [save]);

  useEffect(() => {
    if (!open || !status) return;
    if (!settings.macosAccessibilityIntroSeen) void save({macosAccessibilityIntroSeen:true});
    let active = true;
    const timer = window.setInterval(() => {
      void macAccessTrusted().then(trusted => {
        if (!active || trusted === status.trusted) return;
        setStatus({ ...status, trusted });
        setMessage("");
        setRepair(false);
        void save({ macosAccessibilityGranted: trusted });
      }).catch(err => { if (active) setMessage(String(err)); });
    }, 1000);
    return () => { active = false; window.clearInterval(timer); };
  }, [open, status, settings.macosAccessibilityIntroSeen, save]);

  const act = async (action: "open_settings" | "repair" | "reveal") => {
    setBusy(true);
    setMessage("");
    try {
      const result = await macAccess(action);
      if (action === "repair" && !result.trusted) {
        setCleared(true);
        setMessage("Old entry removed. Use + in Accessibility to add this copy.");
      }
    } catch (err) { setMessage(String(err)); }
    finally { setBusy(false); setRepair(false); }
  };
  const copy = async (value: string) => {
    try { await navigator.clipboard.writeText(value); setMessage("Copied."); }
    catch { setMessage("Clipboard unavailable. Select the app path to copy it manually."); }
  };
  if (!status) return null;
  return <>
    {notice && <div className="ow-row ow-row--wrap ow-sd-intro-tile" role="status">
      <span>RustyWhisper is signed with Apple Developer ID. macOS may ask again for microphone or Accessibility access.</span>
      {!status.trusted && <button className="ow-btn ow-btn--sm ow-btn--neutral" onClick={() => setOpen(true)}>Set up auto-paste</button>}
      <button className="ow-btn ow-btn--sm ow-btn--neutral" onClick={() => {
        setNotice(false);
        void save({ macosSigningNoticeSeen: true });
      }}>Got it</button>
    </div>}
    {open && createPortal(<Modal open title="Set up auto-paste" onClose={() => {setOpen(false); setRepair(false);}}
      footer={<>
        <button type="button" className="ow-btn ow-btn--neutral" onClick={() => {setOpen(false); setRepair(false);}}>{status.trusted ? "Done" : "Later"}</button>
        {!status.trusted && <button type="button" className="ow-btn ow-btn--primary" disabled={busy} onClick={() => void act("open_settings")}>Open Accessibility Settings</button>}
      </>}>
      <p role="status">{status.trusted ? "Accessibility access detected. Auto-paste is available." :
        lost ? "This copy no longer has access. Turn on RustyWhisper in Privacy & Security → Accessibility." :
        "To paste dictation at your cursor, turn on RustyWhisper in Privacy & Security → Accessibility. You can still paste manually."}</p>
      <p className="ow-selectable" style={{overflowWrap:"anywhere"}}>{status.path}</p>
      <div className="ow-row ow-row--wrap">
        <button type="button" className="ow-btn ow-btn--neutral" onClick={() => void copy(status.path)}>Copy app path</button>
        <button type="button" className="ow-btn ow-btn--neutral" disabled={busy} onClick={() => void act("reveal")}>Show in Finder</button>
      </div>
      {!status.trusted && <details>
        <summary>Still having trouble?</summary>
        <p>Use + to add this copy. Press ⇧⌘G and paste the path in the file picker. For a development launch, check the app that started RustyWhisper.</p>
        <button type="button" className="ow-btn ow-btn--neutral" onClick={() => void copy(
          "Help me enable macOS Accessibility for RustyWhisper at " + status.path +
          ". Check that this exact copy is enabled, wait for me to authenticate if needed, and help me verify auto-paste in a scratch document."
        )}>Copy help prompt</button>
        {status.bundle && !cleared && (repair ? <div>
          <p>Remove this app’s old Accessibility entry? You’ll need to add this copy again.</p>
          <button type="button" className="ow-btn ow-btn--neutral" onClick={() => setRepair(false)}>Cancel</button>
          <button type="button" className="ow-btn ow-btn--danger" disabled={busy} onClick={() => void act("repair")}>Remove old entry</button>
        </div> : <button type="button" className="ow-btn ow-btn--neutral" onClick={() => setRepair(true)}>Repair access…</button>)}
      </details>}
      {message && <p role="status">{message}</p>}
    </Modal>, document.body)}
  </>;
}
