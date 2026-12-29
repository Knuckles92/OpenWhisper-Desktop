import { Fragment, memo, useEffect, useLayoutEffect, useReducer, useRef, useState } from "react";
import { ArrowDown, ArrowUp, Check, GripHorizontal, Pause, Play, StickyNote, Undo2, X } from "lucide-react";
import { dragFloatingWindow, walkthroughFlightTarget, subscribeEvent, type LiveBoardEdit, type WalkthroughDetail, type WalkthroughSnapMode } from "../lib/ipc";
import { formatDurationSec, shortcutLabel } from "../lib/format";
import { useWalkthroughPreviews } from "./useWalkthroughPreviews";
import { useWalkthroughCancel } from "./useWalkthroughCancel";
import { WalkthroughSnapButton } from "./WalkthroughSnapButton";
import type { WritingState } from "./useWalkthroughWriting";
import { WalkthroughWritingStatus } from "./WalkthroughWritingStatus";
import { WalkthroughNote } from "./WalkthroughNote";
import { WalkthroughVoice, tickInterval, type VoiceLine } from "../lib/walkthroughVoice";

export interface WalkthroughColumnProps {
  detail: WalkthroughDetail;
  autoMode?: boolean;
  snapMode?: WalkthroughSnapMode;
  snapKey?: string;
  finishKey?: string;
  busy?: boolean;
  writing?: WritingState;
  error?: string;
  onSnap: (mode?: WalkthroughSnapMode) => void;
  onEdit: (edit: LiveBoardEdit) => void;
  onTogglePause: () => void;
  onCancel: () => void;
  onFinish: () => void;
}

export function WalkthroughCancelActions({ cancel, disabled, wide, icon }: {
  cancel: ReturnType<typeof useWalkthroughCancel>; disabled?: boolean; wide?: boolean; icon?: boolean;
}) {
  const style = wide ? { flex: 1, minHeight: 44 } : undefined;
  const warning = wide ? "ow-cta-warning" : "ow-btn ow-btn--danger-outline";
  return <>
    <button type="button" className={cancel.confirming ? "ow-btn ow-btn--neutral" : warning}
      style={style} disabled={disabled} onClick={cancel.confirming ? cancel.keep : cancel.request}
      title={cancel.confirming ? "Keep this recording" : "Cancel the walkthrough"}>
      {!cancel.confirming && icon && <X size={14}/>}
      {cancel.confirming ? "Keep" : "Cancel"}
    </button>
    {cancel.confirming && <button type="button" className="ow-btn ow-btn--danger-outline"
      style={style} disabled={disabled} onClick={cancel.discard}
      title="Discard this recording and its screenshots">
      <X size={14}/>Discard
    </button>}
  </>;
}

export function WalkthroughShotTools({ id, index, count, disabled, onEdit }: {
  id: string; index: number; count: number; disabled?: boolean; onEdit: (edit: LiveBoardEdit) => void;
}) {
  return <div className="ow-shot-tools">
    <button aria-label={`Move screenshot ${index + 1} up`} title="Move up" disabled={disabled || index === 0}
      onClick={() => onEdit({ action: "up", shotId: id })}><ArrowUp size={15}/></button>
    <button aria-label={`Move screenshot ${index + 1} down`} title="Move down" disabled={disabled || index === count - 1}
      onClick={() => onEdit({ action: "down", shotId: id })}><ArrowDown size={15}/></button>
    <button aria-label={`Remove screenshot ${index + 1}`} title="Remove screenshot" disabled={disabled}
      onClick={() => onEdit({ action: "remove", shotId: id })}><X size={15}/></button>
  </div>;
}

// Once a row is full, one SVG path replaces dozens of little elements.
// Only the last row needs to animate when a new syllable arrives.
const TickRow = memo(function TickRow({ ticks, offset, count }: {
  ticks: number[]; offset: number; count: number;
}) {
  const d = ticks.slice(offset, offset + count).map((h, i) =>
    `M${1 + i * 4},${(10 - h / 2).toFixed(1)}v${(h - 2).toFixed(1)}`
  ).join("");
  return <svg width={count * 4} height="18" aria-hidden="true">
    <path d={d} fill="none" stroke="currentColor" strokeLinecap="round" strokeWidth="2" />
  </svg>;
});

function VoiceBars({ line, live = false }: { line: VoiceLine; live?: boolean }) {
  const columns = live ? 44 : line.note ? 58 : 60;
  const ticks = line.ticks;
  const tail = live ? Math.floor((ticks.length - 1) / columns) * columns : ticks.length;
  const rows = [];
  for (let start = 0; start < tail; start += columns) {
    rows.push(<TickRow key={start} ticks={ticks} offset={start} count={Math.min(columns, tail - start)}/>);
  }
  return <div className={`ow-live-ticks${line.note ? " is-note" : ""}`} aria-hidden="true">
    {rows}
    {live && <div className="ow-writing-row">
      {ticks.slice(tail).map((height, i) => <i key={tail + i} style={{ height }}/>)}
    </div>}
  </div>;
}

const ClosedSpeech = memo(function ClosedSpeech({ lines }: { lines: VoiceLine[] }) {
  return <div className="ow-closed-speech">
    {lines.map((line, index) => line.note
      ? <div key={index} className="ow-voice-note">
          <strong><StickyNote size={12}/>Note for the agent · {formatDurationSec(line.duration)} · not in the document</strong>
          <VoiceBars line={line}/>
        </div>
      : <VoiceBars key={index} line={line}/>)}
  </div>;
});

function OpenSpeech({ voice, id, paused, autoMode, number, seconds, lastStamp }: {
  voice: WalkthroughVoice; id: string; paused: boolean; autoMode?: boolean; number: number; seconds: number; lastStamp: number;
}) {
  const [, refresh] = useReducer((value) => value + 1, 0);
  useEffect(() => {
    let active = true;
    const notes = subscribeEvent("walkthrough:note", ({ walkthroughId, held, atSec }) => {
      if (!active || walkthroughId !== id) return;
      voice.hold(held, atSec);
      refresh();
    });
    return () => { active = false; void notes.then((off) => off()); };
  }, [voice, id]);
  useEffect(() => {
    if (paused) return;
    let active = true;
    const levels = subscribeEvent("audio:level", ({ level, source }) => {
      if (active && (!source || source === "mic")) voice.hear(level);
    });
    const timer = window.setInterval(() => {
      if (voice.tick()) refresh();
    }, tickInterval);
    return () => {
      active = false;
      window.clearInterval(timer);
      void levels.then((off) => off());
    };
  }, [voice, paused]);
  return <div className={`ow-live-slot${paused ? " is-paused" : ""}${voice.holding ? " is-note" : ""}`}>
    <span>{number}</span>
    <div className="ow-writing">
      {voice.open.map((line, i) => <VoiceBars key={i} line={line} live/>)}
    </div>
    <time><Elapsed paused={paused} seconds={seconds} offset={lastStamp}/></time>
    <div className="ow-slot-hint">{paused ? "Paused · Resume to keep talking" :
      voice.holding ? "Note for the agent · not in the document" :
      autoMode ? "Auto Mode · captures clicks and drawings" : "Talking… Snap to close this section"}</div>
  </div>;
}

function Elapsed({ paused, seconds, offset = 0 }: { paused: boolean; seconds: number; offset?: number }) {
  const [elapsed, setElapsed] = useState(seconds);
  const time = useRef(seconds * 1000);
  useEffect(() => {
    time.current = Math.max(time.current, seconds * 1000);
    setElapsed(time.current / 1000);
    if (paused) return;
    const start = performance.now();
    const timer = window.setInterval(() => setElapsed((time.current + performance.now() - start) / 1000), 500);
    return () => {
      window.clearInterval(timer);
      time.current += performance.now() - start;
    };
  }, [paused, seconds]);
  return <>{formatDurationSec(elapsed - offset)}</>;
}

export function WalkthroughColumn({
  detail, autoMode, snapMode = "region", snapKey, finishKey, busy, writing, error, onSnap, onEdit, onTogglePause, onCancel, onFinish,
}: WalkthroughColumnProps) {
  const paused = !!writing || detail.status === "paused";
  const { shots } = detail;
  const cancel = useWalkthroughCancel(detail.id, !!busy || !!writing, onCancel);
  const [incoming, setIncoming] = useState<string>();
  useEffect(() => {
    const off = subscribeEvent("walkthrough:shot-kept", ({ id, shotId }) => {
      if (id === detail.id && !document.hidden && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
        setIncoming(shotId);
      }
    });
    return () => { void off.then(stop => stop()); };
  }, [detail.id]);
  const { previews } = useWalkthroughPreviews(detail, "thumbnail");
  const feed = useRef<HTMLDivElement>(null);
  const [voice] = useState(() => new WalkthroughVoice());
  const [, refresh] = useReducer((value) => value + 1, 0);
  useLayoutEffect(() => {
    if (voice.sync(shots)) refresh();
  }, [voice, shots]);
  useEffect(() => {
    const node = feed.current;
    if (!node) return;
    const scroll = () => { node.scrollTop = node.scrollHeight; };
    scroll();
    const observer = new ResizeObserver(scroll);
    if (node.lastElementChild) observer.observe(node.lastElementChild);
    return () => observer.disconnect();
  }, [shots.length, writing?.job?.operation]);
  // Measure after React has inserted the card and the feed has scrolled.
  useEffect(() => {
    if (!incoming || !shots.some(shot => shot.id === incoming)) return;
    const handle = requestAnimationFrame(() => {
      const card = feed.current?.querySelector<HTMLElement>(`figure[data-shot="${CSS.escape(incoming)}"]`);
      setIncoming(undefined);
      if (!card || document.hidden) return;
      // A desktop flight replaces the small in-panel entrance. Measure the
      // final card, not the translated and scaled first frames.
      for (const animation of card.getAnimations()) {
        if (animation instanceof CSSAnimation && animation.animationName === "ow-shot-arrive") {
          animation.finish();
        }
      }
      const rect = card.getBoundingClientRect();
      void walkthroughFlightTarget(incoming, {
        x: Math.round(rect.x), y: Math.round(rect.y),
        width: Math.round(rect.width), height: Math.round(rect.height),
      }).catch(() => { /* The shot has already been saved. */ });
    });
    return () => cancelAnimationFrame(handle);
  }, [incoming, shots]);
  const lastStamp = shots.reduce((stamp, shot) => Math.max(stamp, shot.timestampSec), 0);
  return <section className="ow-live-board" aria-label={writing ? "Walkthrough write-up" : "Walkthrough recording"}>
    <header onMouseDown={(event) => { if (event.button === 0) void dragFloatingWindow(); }}>
      <GripHorizontal size={19}/>
      <h2>Walkthrough</h2>
      <div className="ow-live-status">
        <i className={writing ? "is-writing" : paused ? "is-paused" : ""}/>{writing?.job?.section ? "Processing" : writing ? "Saved" : paused ? "Paused" : "Recording"}{" "}
        <Elapsed paused={paused} seconds={detail.durationSec}/> · {shots.length} {shots.length === 1 ? "shot" : "shots"}
      </div>
    </header>
    <div className="ow-live-feed" ref={feed}>
      {shots.map((shot, index) => {
        const image = shot.imageDataUrl || previews[shot.id];
        const lines = voice.forShot(shot.id);
        return <Fragment key={shot.id}>
          {!!lines?.length && <ClosedSpeech lines={lines}/>}
          <figure data-shot={shot.id} style={{ background: shot.aspectColor }}>
            {image && <img src={image} alt={shot.title} />}
            <figcaption>{index + 1} · {formatDurationSec(shot.timestampSec)}</figcaption>
            <WalkthroughShotTools id={shot.id} index={index} count={shots.length} disabled={busy} onEdit={onEdit}/>
          </figure>
        </Fragment>;
      })}
      {writing ? <ClosedSpeech lines={voice.open} /> : <OpenSpeech voice={voice} id={detail.id} number={shots.length + 1} paused={paused}
        seconds={detail.durationSec} lastStamp={lastStamp} autoMode={autoMode}/>}
    </div>
    {error && <div className="ow-live-error" role="alert">{error}</div>}
    <footer>
      {writing ? <WalkthroughWritingStatus writing={writing}/> : <>
      <div>
        <WalkthroughSnapButton compact draw={autoMode} id={detail.id} mode={snapMode} shortcut={snapKey} disabled={paused || busy} onSnap={onSnap}/>
        {detail.notesEnabled && <WalkthroughNote id={detail.id} disabled={!!busy || paused}/>}
        {!cancel.confirming && <button className="ow-btn ow-btn--neutral" disabled={busy || !shots.length}
          aria-label="Undo last capture" title="Undo last capture" onClick={() => onEdit({ action: "undo" })}>
          <Undo2 size={16}/>{!detail.notesEnabled && "Undo"}
        </button>}
      </div>
      <div>
        {!cancel.confirming && <button className="ow-btn ow-btn--neutral" disabled={busy} onClick={onTogglePause}>
          {paused ? <Play size={13}/> : <Pause size={13}/>}{paused ? "Resume" : "Pause"}
        </button>}
        <WalkthroughCancelActions cancel={cancel} disabled={busy}/>
        {!cancel.confirming && <button className="ow-btn ow-btn--success" disabled={busy} onClick={onFinish}
          title={finishKey ? `Done (${shortcutLabel(finishKey)})` : "Finish walkthrough"}><Check size={14}/>Done</button>}
      </div>
      </>}
    </footer>
  </section>;
}
