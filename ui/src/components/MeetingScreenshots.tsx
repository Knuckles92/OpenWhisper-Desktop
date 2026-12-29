import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Camera, Check, Copy, Download, Images, X } from "lucide-react";
import {
  listMeetingScreenshots, readMeetingScreenshot, requestMeetingSnap, saveMeetingScreenshotAs,
  subscribeEvent, type MeetingScreenshot,
} from "../lib/ipc";
import { screenshotTime } from "../lib/format";
import "./MeetingScreenshots.css";

interface Props {
  meetingId: string;
  live?: boolean;
  paused?: boolean;
}

export function MeetingScreenshots(props: Props) {
  // A reader can switch records without unmounting. Never reuse another meeting's selection.
  return <ScreenshotControls key={props.meetingId} {...props} />;
}

function ScreenshotControls({ meetingId, live, paused }: Props) {
  const [shots, setShots] = useState<MeetingScreenshot[]>([]);
  const [open, setOpen] = useState(false);
  const [error, setError] = useState("");
  const [starting, setStarting] = useState(false);

  useEffect(() => {
    let active = true;
    const off = live && subscribeEvent("meeting:screenshot", (event) => {
      if (!active || event.meetingId !== meetingId) return;
      setShots(prev => prev.some(s => s.id === event.shot.id) ? prev : [...prev, event.shot]);
      setError("");
    });
    void listMeetingScreenshots(meetingId).then(saved => {
      if (!active) return;
      setShots(prev => {
        const known = new Set(saved.map(s => s.id));
        return [...saved, ...prev.filter(s => !known.has(s.id))];
      });
    }, err => { if (active) setError(String(err)); });
    return () => {
      active = false;
      if (off) void off.then(dispose => dispose());
    };
  }, [meetingId, live]);

  async function snap() {
    if (paused || starting) return;
    setStarting(true);
    setError("");
    try {
      await requestMeetingSnap(meetingId);
    } catch (err) {
      setError(String(err));
    } finally {
      setStarting(false);
    }
  }

  const latest = shots.at(-1);
  return <>
    {live && <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm ow-meeting-snap"
      aria-label="Take a meeting screenshot" disabled={paused || starting}
      title={paused ? "Resume recording to take a screenshot" :
        "Select and mark up a region. Screenshots stay with the recording and are hidden from guests."}
      onClick={() => void snap()}>
      <Camera size={16} /> <span>Snap screenshot</span>
    </button>}
    {latest && <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm ow-meeting-shots"
      onClick={() => setOpen(true)} aria-label="View meeting screenshots"
      title={"View screenshots · Last captured at " + screenshotTime(latest.seconds)}>
      <Images size={15}/>{live ? shots.length : "Screenshots (" + shots.length + ")"}
    </button>}
    {error && <small role="alert" className="ow-shot-error">{error}</small>}
    {open && latest && createPortal(
      <Gallery meetingId={meetingId} shots={shots} close={() => setOpen(false)} />, document.body,
    )}
  </>;
}

function Gallery({ meetingId, shots, close }: {
  meetingId: string; shots: MeetingScreenshot[]; close: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [index, setIndex] = useState(shots.length - 1);
  const shot = shots[index];
  const [picture, setPicture] = useState<{ id: string; blob: Blob; url: string }>();
  const [action, setAction] = useState<"save" | "copy" | null>(null);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const current = picture?.id === shot.id ? picture : undefined;
  const stamp = screenshotTime(shot.seconds);

  useEffect(() => {
    const element = dialog.current!;
    element.showModal();
    return () => element.close();
  }, []);

  useEffect(() => {
    const item = dialog.current?.querySelector<HTMLButtonElement>('[aria-selected="true"]');
    item?.focus({ preventScroll: true });
    item?.scrollIntoView({ block: "nearest" });
    let active = true;
    let url: string | undefined;
    setPicture(undefined);
    setNotice("");
    setError("");
    void readMeetingScreenshot(meetingId, shot.id).then(blob => {
      if (!active) return;
      url = URL.createObjectURL(blob);
      setPicture({ id: shot.id, blob, url });
    }, () => { if (active) setError("This screenshot could not be opened."); });
    return () => {
      active = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [meetingId, shot.id]);

  async function deliver(kind: "save" | "copy") {
    if (!current || action) return;
    setAction(kind);
    setNotice("");
    setError("");
    try {
      if (kind === "copy") {
        await navigator.clipboard.write([new ClipboardItem({ "image/png": current.blob })]);
        setNotice("Image copied");
      } else if (await saveMeetingScreenshotAs(meetingId, shot.id)) {
        setNotice("Image saved");
      }
    } catch (err) {
      setError(String(err));
    } finally {
      setAction(null);
    }
  }

  return <dialog ref={dialog} aria-label="Meeting screenshots" className="ow-shot-gallery"
    onKeyDown={e => {
      // Escape closes this gallery only, leaving its parent reader open.
      e.stopPropagation();
      if (e.key === "Escape") { e.preventDefault(); close(); }
    }}
    onCancel={e => { e.preventDefault(); close(); }}
    onClick={e => e.stopPropagation()}>
    <header>
      <div><h2>Screenshots by recording time</h2><small>Saved with this meeting · Hidden from guests</small></div>
      <button type="button" className="ow-btn ow-btn--ghost ow-btn--icon" aria-label="Close screenshots"
        onClick={close}><X size={17} /></button>
    </header>
    <div className="ow-shot-body">
      <div role="listbox" aria-label="Screenshot time" onKeyDown={e => {
        const next = { ArrowDown: index + 1, ArrowUp: index - 1, Home: 0, End: shots.length - 1 }[e.key];
        if (next === undefined) return;
        e.preventDefault();
        if (!action) setIndex(Math.max(0, Math.min(shots.length - 1, next)));
      }}>
        {shots.map((entry, i) => <button type="button" key={entry.id} role="option"
          aria-selected={i === index} tabIndex={i === index ? 0 : -1}
          disabled={!!action} onClick={() => setIndex(i)}>
          <span>{i + 1}</span>{screenshotTime(entry.seconds)}
        </button>)}
      </div>
      <div className="ow-shot-image">
        {current ? <img key={shot.id} src={current.url} alt={"Screenshot at " + stamp}
          onError={() => { setPicture(undefined); setError("This screenshot could not be opened."); }} />
          : <span>{error || "Loading screenshot…"}</span>}
      </div>
    </div>
    <footer>
      <button type="button" className="ow-btn ow-btn--neutral" disabled={!current || !!action}
        onClick={() => void deliver("copy")}><Copy size={15}/> Copy image</button>
      <button type="button" className="ow-btn ow-btn--neutral" disabled={!current || !!action}
        onClick={() => void deliver("save")}><Download size={15}/> Save as…</button>
      {notice && <span role="status"><Check size={14}/> {notice}</span>}
      {error && current && <span role="alert" className="ow-shot-error">{error}</span>}
      <button type="button" className="ow-btn ow-btn--primary" onClick={close}>Close</button>
    </footer>
  </dialog>;
}
