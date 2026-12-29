import { useCallback, useEffect, useRef, useState, type PointerEvent } from "react";
import { Check, Copy, Magnet, Monitor, Pencil, X } from "lucide-react";
import { chooseSnapScreen, closeSnap, snapReady, getCoreSettings, getSnapFrame, patchCoreSettings,
  subscribeEvent, type CaptureRegion as Rect, type SnapFrame } from "../lib/ipc";
import { imageRect, inBounds, selection, snapPoint, type Point } from "../lib/snapSelection";
import { screenshotTime } from "../lib/format";
import { SnapCanvas } from "./SnapCanvas";
import "./SnapPicker.css";

const grips = ["nw", "n", "ne", "e", "se", "s", "sw", "w"];
type Drag = { start: Point; original?: Rect; handle?: string };

export function SnapPicker() {
  const [frame, setFrame] = useState<SnapFrame>();
  const [bounds, setBounds] = useState<Rect>({ x: 0, y: 0, width: innerWidth, height: innerHeight });
  const [selectionBox, setSelectionBox] = useState<Rect>();
  const [snapping, setSnapping] = useState(true);
  const [editing, setEditing] = useState("");
  const [dragging, setDragging] = useState(false);
  const [error, setError] = useState("");
  const [loaded, setLoaded] = useState(false);
  const busy = useRef(false);
  const drag = useRef<Drag | null>(null);
  const image = useRef<HTMLImageElement>(null);
  const initial = useRef<Promise<SnapFrame> | null>(null);
  const save = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    // A native picker owns a single-use frame. Strict Mode mounts twice.
    initial.current ??= getSnapFrame();
    void initial.current.then(setFrame).catch((err) => setError(String(err)));
    void getCoreSettings().then((s) => setSnapping(s.snap_to_edges !== false));
    const measure = () => setBounds({ x: 0, y: 0, width: innerWidth, height: innerHeight });
    window.addEventListener("resize", measure);
    const off = subscribeEvent("snap:clear", () => {
      drag.current = null;
      setDragging(false);
      setEditing("");
      setSelectionBox(undefined);
    });
    return () => {
      window.removeEventListener("resize", measure);
      void off.then((stop) => stop());
    };
  }, []);

  const viewportTargets = () => {
    if (!frame || !image.current?.naturalWidth) return [bounds];
    const sx = bounds.width / frame.width, sy = bounds.height / frame.height;
    return [bounds, ...frame.targets.map((r) => ({ x: r.x * sx, y: r.y * sy, width: r.width * sx, height: r.height * sy }))];
  };

  function position(event: PointerEvent, magnetic = true) {
    const p = { x: event.clientX, y: event.clientY };
    return inBounds(magnetic && snapping && !event.altKey ? snapPoint(p, viewportTargets()) : p, bounds);
  }

  function begin(event: PointerEvent<HTMLDivElement>) {
    if (event.button !== 0 || !loaded || !(event.target instanceof HTMLElement)) return;
    const handle = event.target.dataset.grip;
    const original = handle ? selectionBox : undefined;
    const start = position(event, !handle);
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = { start, original, handle };
    setDragging(true);
    if (!original) setSelectionBox(selection(start, start));
    void chooseSnapScreen();
  }

  function update(event: PointerEvent<HTMLDivElement>) {
    if (!drag.current) return;
    const { start, original, handle } = drag.current;
    const p = position(event, handle !== "move");
    let box: Rect;
    if (!original || !handle) {
      box = selection(start, p);
    } else if (handle === "move") {
      box = { ...original,
        x: Math.max(0, Math.min(bounds.width - original.width, original.x + p.x - start.x)),
        y: Math.max(0, Math.min(bounds.height - original.height, original.y + p.y - start.y)) };
    } else {
      box = selection(
        { x: handle.includes("w") ? p.x : original.x, y: handle.includes("n") ? p.y : original.y },
        { x: handle.includes("e") ? p.x : original.x + original.width, y: handle.includes("s") ? p.y : original.y + original.height },
      );
    }
    setSelectionBox(box);
    return box;
  }

  function end(event: PointerEvent<HTMLDivElement>) {
    const box = update(event);
    if (box && (box.width < 6 || box.height < 6)) setSelectionBox(drag.current?.original);
    drag.current = null;
    setDragging(false);
  }

  const selected = selectionBox ?? bounds;
  const pixels = loaded && image.current ? imageRect(selected, bounds, image.current.naturalWidth, image.current.naturalHeight) : null;
  function crop() {
    if (!image.current || !pixels?.width || !pixels.height) throw Error("Select a larger area.");
    const canvas = document.createElement("canvas");
    canvas.width = pixels.width;
    canvas.height = pixels.height;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw Error("Could not prepare this image.");
    ctx.drawImage(image.current, pixels.x, pixels.y, pixels.width, pixels.height, 0, 0, pixels.width, pixels.height);
    return canvas.toDataURL("image/png");
  }

  async function keep(url?: string) {
    if (!frame || !loaded || busy.current) return;
    if (editing && !url) { save.current?.click(); return; }
    busy.current = true;
    try {
      const data = url ?? crop();
      if (frame.walkthrough || frame.meetingSeconds != null) await closeSnap(data, pixels);
      else {
        const bytes = Uint8Array.from(atob(data.split(",")[1]), (c) => c.charCodeAt(0));
        const png = new Blob([bytes], { type: "image/png" });
        await navigator.clipboard.write([new ClipboardItem({ "image/png": png })]);
        await closeSnap();
      }
    } catch (err) {
      busy.current = false;
      setError(String(err));
    }
  }

  const toggle = useCallback(() => {
    setSnapping(!snapping);
    void patchCoreSettings({ snap_to_edges: !snapping }).catch((err) => setError(String(err)));
  }, [snapping]);

  const doKeep = useRef(keep);
  doKeep.current = keep;
  useEffect(() => {
    if (!loaded) return;
    let active = true;
    const off = subscribeEvent("snap:keep", () => { if (active) void doKeep.current(); });
    void off.then(() => { if (active) void snapReady().catch((err) => setError(String(err))); });
    return () => { active = false; void off.then((stop) => stop()); };
  }, [loaded]);

  useEffect(() => {
    const keyboard = (e: KeyboardEvent) => {
      if (e.repeat || e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
      if (e.key === "Escape") {
        if (editing) setEditing("");
        else void closeSnap();
      } else if (e.key === "Enter" && !(e.target instanceof HTMLButtonElement)) {
        void doKeep.current();
      } else if (!editing && e.key.toLowerCase() === "s" && !e.ctrlKey && !e.metaKey) {
        toggle();
      } else if (!editing && (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
        e.preventDefault();
        void chooseSnapScreen();
        setSelectionBox(bounds);
      }
    };
    window.addEventListener("keydown", keyboard);
    return () => window.removeEventListener("keydown", keyboard);
  }, [editing, toggle, bounds]);

  const meeting = frame?.meetingSeconds != null;
  const label = meeting ? "Save with recording" : frame?.walkthrough ? "Keep screenshot" : "Copy image";
  const cancel = <button type="button" aria-label="Cancel screenshot" title="Cancel (Esc)" onClick={() => void closeSnap()}><X size={16}/></button>;
  return <div className="ow-picker">
    <div className="ow-picker-image" onPointerDown={begin} onPointerMove={update} onPointerUp={end}
      onPointerCancel={() => { setSelectionBox(drag.current?.original); drag.current = null; setDragging(false); }}
      onDoubleClick={() => { if (!selectionBox) setSelectionBox(bounds); }}
      onContextMenu={(e) => { e.preventDefault(); void closeSnap(); }}>
      {frame && <img src={frame.imageUrl} draggable={false} alt="Frozen screen" ref={image}
        onLoad={() => setLoaded(true)} onError={() => setError("Could not open the screenshot.")}/>}
      {selectionBox && <div className="ow-picker-box" data-grip="move" style={{ left: selected.x, top: selected.y, width: selected.width, height: selected.height }}>
        {pixels && <span>{pixels.width} × {pixels.height}</span>}
        {grips.map((handle) => <i key={handle} data-grip={handle} style={{
          cursor: `${handle}-resize`, left: handle.includes("w") ? 0 : handle.includes("e") ? "100%" : "50%",
          top: handle.includes("n") ? 0 : handle.includes("s") ? "100%" : "50%",
        }}/>)}
      </div>}
    </div>
    {editing ? <div className="ow-picker-editor">
      <div className="ow-picker-editor-head">
        <button onClick={() => setEditing("")}>Back to selection</button>
        <strong>{pixels?.width} × {pixels?.height}</strong>{cancel}
      </div>
      <SnapCanvas key={editing} standalone title="Annotate screenshot" initialImageUrl={editing}
        saveRef={save} onSave={({ dataUrl }) => keep(dataUrl)} saveLabel={label}/>
    </div> : !dragging && <div className={`ow-picker-strip ${selectionBox && selected.y < 90 && selected.height < bounds.height - 110 ? "at-bottom" : ""}`}>
      {frame?.meetingSeconds != null
        ? <p>Meeting · {screenshotTime(frame.meetingSeconds)} · {selectionBox ? "Save with recording" : "Drag to select a region"}</p>
        : !selectionBox && <p>Drag to select a region{frame?.walkthrough ? " · Walkthrough recording" : ""}</p>}
      <div role="toolbar" aria-label="Screenshot tools">
        <button aria-label="Snap to edges" title="Snap to edges (S)" aria-pressed={snapping} onClick={toggle}><Magnet size={16}/></button>
        <button title="Select the whole screen" onClick={() => { void chooseSnapScreen(); setSelectionBox(bounds); }}><Monitor size={16}/> Whole screen</button>
        <button disabled={!loaded} onClick={() => { void chooseSnapScreen(); setEditing(crop()); }}><Pencil size={15}/> Annotate</button>
        <button className="ow-picker-keep" disabled={!loaded} onClick={() => void keep()}>
          {meeting || frame?.walkthrough ? <Check size={16}/> : <Copy size={16}/>}{label}<kbd>Enter</kbd>
        </button>
        {cancel}
      </div>
    </div>}
    {error && <div role="alert" className="ow-picker-error">{error}</div>}
  </div>;
}
