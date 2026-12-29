import { useEffect, useRef, useState } from "react";
import { Pen, Camera, Check, ChevronDown, Clock } from "lucide-react";
import { cancelSnapCountdown, subscribeEvent, type WalkthroughSnapMode } from "../lib/ipc";
import { shortcutLabel } from "../lib/format";

const choices: [WalkthroughSnapMode, string][] = [
  ["region", "Region"], ["window", "Window under the pointer"],
  ["screen", "Whole screen"], ["delayed", "In 3 seconds"],
];

export function WalkthroughSnapButton({ id, draw, compact, mode, shortcut, disabled, onSnap }: {
  id: string; draw?: boolean; compact?: boolean; mode: WalkthroughSnapMode; shortcut?: string; disabled?: boolean;
  onSnap: (choice?: WalkthroughSnapMode) => void;
}) {
  const [countdown, setCountdown] = useState(0);
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    setCountdown(0);
    const listener = subscribeEvent("snap:countdown", (event) => {
      if (event.id === id) setCountdown(event.seconds);
    });
    return () => { void listener.then((stop) => stop()); };
  }, [id]);
  useEffect(() => {
    if (!open) return;
    const outside = (e: PointerEvent) => { if (!root.current?.contains(e.target as Node)) setOpen(false); };
    const escape = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(false); };
    const close = () => setOpen(false);
    document.addEventListener("pointerdown", outside);
    document.addEventListener("keydown", escape);
    window.addEventListener("blur", close);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("keydown", escape);
      window.removeEventListener("blur", close);
    };
  }, [open]);
  const key = shortcut ? shortcutLabel(shortcut) : "";
  const current = choices.find(([value]) => value === mode)?.[1] ?? "Region";
  const take = (choice?: WalkthroughSnapMode) => {
    setOpen(false);
    onSnap(choice);
  };
  return <div ref={root} className={`ow-snap-split ${compact ? "is-compact" : ""}`}>
    <button type="button" className="ow-btn ow-btn--primary" disabled={disabled}
      title={countdown ? "Cancel countdown" : draw ? "Draw on the live desktop. Release to capture." : `${current}${key ? " (" + key + ")" : ""}`}
      onClick={() => countdown ? void cancelSnapCountdown(id) : take()}>
      {countdown ? <><Clock size={14}/>{compact ? `${countdown}s ×` : `Cancel · ${countdown}s`}</>
        : draw ? <><Pen size={15}/>Draw</> : <><Camera size={15}/>{compact ? "Snap" : "Take screenshot"}</>}
    </button>
    <button type="button" className="ow-btn ow-btn--primary" disabled={disabled} title="Choose what to capture"
      aria-label="Choose what to capture" aria-expanded={open} aria-haspopup="menu" onClick={() => setOpen(!open)}>
      <ChevronDown size={14}/>
    </button>
    {open && !disabled && <div role="menu" aria-label="Screenshot mode">
      {choices.map(([value, text]) => <button key={value} type="button" role="menuitemradio"
        aria-checked={value === mode} onClick={() => take(value)}>
        <Check size={14} visibility={value === mode ? "visible" : "hidden"}/>{text}
        {key && value === mode && <kbd>{key}</kbd>}
      </button>)}
    </div>}
  </div>;
}
