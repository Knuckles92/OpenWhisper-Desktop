import { useCallback, useEffect, useRef, useState, type PointerEvent } from "react";
import {
  AppWindow, Camera, Clock3, Eraser, Magnet, PaintBucket, Pin, Redo2, Scan, Undo2, X,
} from "lucide-react";
import {
  getLiveDrawing, liveDrawingAction, liveRedactionBackdrop, subscribeEvent, type CaptureRegion as Rect,
  type DrawingAction, type LiveDrawing, type LiveCanvas, type LiveMark,
} from "../lib/ipc";
import { inBounds, selection, snapPoint } from "../lib/snapSelection";
import { arrowControl, fitEndpoint, meaningfulMark, tagInk } from "../lib/snapMarkup";
import { constrainSnapPoint, TOOL_ITEMS } from "./SnapCanvas";
import "./LiveDrawingWindow.css";
import { ScreenshotFlight } from "./ScreenshotFlight";
import { LiveRedaction, RedactionStyles } from "./Redaction";

const swatches = ["#ff4f3a", "#f5a524", "#3a7bfd", "#1fa463"];
const colors = ["Coral", "Amber", "Blue", "Green"];
type Send = (action: DrawingAction) => void;

function Countdown({ ms }: { ms: number }) {
  const [left, setLeft] = useState(Math.ceil(ms / 1000));
  useEffect(() => {
    const until = performance.now() + ms;
    const update = () => setLeft(Math.max(0, Math.ceil((until - performance.now()) / 1000)));
    update();
    const timer = window.setInterval(() => { update(); if (performance.now() >= until) clearInterval(timer); }, 200);
    return () => clearInterval(timer);
  }, [ms]);
  return <>{left}s</>;
}

function Bar({ state: s, send }: { state: LiveDrawing; send: Send }) {
  return <fieldset className="ink-bar" aria-label="Live drawing toolbar" disabled={s.busy}>
    <div>
      {TOOL_ITEMS.map(({ id, icon: Icon, label, shortcut }) =>
        <button key={id} type="button" aria-label={label} aria-pressed={s.tool === id}
          title={`${label} (${shortcut}) · Hold Ctrl or Cmd to pin${["box","ellipse","arrow"].includes(id) ? " · Shift to align" : ""}`}
          onClick={() => send({ kind: "tool", tool: id })}><Icon/></button>)}
    </div>
    {!s.autoMode && <div>
      <button title="Undo (Ctrl+Z)" aria-label="Undo" disabled={!s.canUndo} onClick={() => send({kind:"undo"})}><Undo2/></button>
      <button title="Redo (Ctrl+Shift+Z)" aria-label="Redo" disabled={!s.canRedo} onClick={() => send({kind:"redo"})}><Redo2/></button>
    </div>}
    {s.tool === "redact" ?
      <RedactionStyles value={s.redactStyle} onChange={style => send({ kind: "redact_style", style })}/> :
      <div>
        {swatches.map((color,index) => <button key={color} className="ink-color"
          aria-label={colors[index]} aria-pressed={s.color === index} title={`${colors[index]} (${index+1})`}
          onClick={() => send({ kind:"color", index })}><span style={{background:color}}/></button>)}
      </div>}
    <div>
      <button aria-label="Infill" aria-pressed={s.infill} title="Fill new boxes and ellipses with a light tint"
        onClick={() => send({kind:"infill",enabled:!s.infill})}><PaintBucket/><span>Infill</span></button>
      <button aria-label="Snap to edges" aria-pressed={s.snapEdges} title="Snap to corners and window edges (S)"
        onClick={() => send({kind:"snap_edges",enabled:!s.snapEdges})}><Magnet/></button>
      <button aria-label="Region" aria-pressed={s.tool==="region"} title="Drag a capture region"
        onClick={() => send({kind:"tool",tool:"region"})}><Scan/><span>Region</span></button>
      <button aria-label="Window" aria-pressed={s.tool==="window"} title="Select a window to capture"
        onClick={() => send({kind:"tool",tool:"window"})}><AppWindow/><span>Window</span></button>
    </div>
    <div>
      {s.autoMode && <label title="Screenshot delay">{s.countdownMs ? <Countdown ms={s.countdownMs}/> : <Clock3/>}<select aria-label="Screenshot delay" value={s.delay}
        onChange={e => send({kind:"delay",seconds:Number(e.target.value)})}>
        {[0,1,2,3,5,10].map(n=><option key={n} value={n}>{n ? `${n}s` : "Instant"}</option>)}
      </select></label>}
      <button aria-label="Keep marks" aria-pressed={s.keep} title={s.shortcuts[0] ? "Keep new marks after capture (F8 or K)" : "Keep new marks after capture (K)"}
        onClick={() => send({kind:"keep",enabled:!s.keep})}><Pin/><span>Keep marks</span></button>
      <button aria-label="Clear marks" title={s.shortcuts[1] ? "Clear marks (F9 or C)" : "Clear marks (C)"} onClick={() => send({kind:"clear"})}>
        <Eraser/><span>Clear</span></button>
    </div>
    <div>
      <button title="Put down the tool and cancel a pending capture (Esc)" aria-label="Put down tool"
        disabled={!s.tool && !s.countdownMs} onClick={() => send({kind:"drop"})}><X/></button>
      {!s.autoMode && <button className="ink-snap" aria-label="Snap"
        title="Save this screenshot with the drawings (Enter)" onClick={() => send({kind:"capture"})}>
        <Camera/>{s.countdownMs ? <Countdown ms={s.countdownMs}/> : "Snap"}
      </button>}
    </div>
  </fieldset>;
}

function Frame({ rect }: { rect: Rect }) {
  return <rect {...rect} fill="#4399ff11" stroke="#59afff" strokeWidth="2" strokeDasharray="7 4" />;
}

function Ink({ mark, canvas, source }: { mark: LiveMark; canvas: LiveCanvas; source?: HTMLImageElement }) {
  const {tool, points, step, fill, text} = mark;
  const a=points[0], b=points[points.length-1], rect=selection(a,b);
  const color=swatches[mark.color];
  const outline={stroke:color,strokeWidth:3,fill:fill ? color : "none",fillOpacity:.095};
  switch (tool) {
    case "arrow": {
      const ctrl=arrowControl(a,b);
      const angle=Math.atan2(b.y-ctrl.y,b.x-ctrl.x)*180/Math.PI;
      return <g stroke={color} strokeWidth={4} strokeLinecap="round" strokeLinejoin="round">
        <path d={`M${a.x},${a.y} Q${ctrl.x},${ctrl.y} ${b.x},${b.y}`} fill="none"/>
        <path d="M-14,-7 L0,0 L-14,7 Z" fill={color} transform={`translate(${b.x} ${b.y}) rotate(${angle})`}/>
      </g>;
    }
    case "box": return <rect {...rect} rx={6} {...outline}/>;
    case "ellipse": return <ellipse cx={(a.x+b.x)/2} cy={(a.y+b.y)/2} rx={rect.width/2} ry={rect.height/2} {...outline}/>;
    case "highlight":
    case "pen": return points.length === 1
      ? <circle cx={a.x} cy={a.y} r={tool==="pen"?2:9} fill={color} opacity={tool==="pen"?1:.47}/>
      : <polyline points={points.map(p=>`${p.x},${p.y}`).join(" ")}
      stroke={color} strokeWidth={tool==="pen"?4:18} opacity={tool==="pen"?1:.47} strokeLinecap="round" strokeLinejoin="round" fill="none"/>;
    case "redact": return <LiveRedaction rect={rect} style={mark.redactStyle} source={source}
      scale={canvas.scale} screenWidth={canvas.width} screenHeight={canvas.height}/>;
    case "step": return <g><circle cx={a.x} cy={a.y} r={13} fill={color} stroke="white" strokeWidth={2}/>
      <text x={a.x} y={a.y+5} textAnchor="middle" fontWeight={700} fontSize={step>=100?11:14} fill={tagInk(color)}>{step}</text></g>;
    case "text": return <g><rect x={a.x} y={a.y} width={text.length*10+16} height={24} rx={6} fill={color}/>
      <text x={a.x+8} y={a.y+17} fontSize="16" fontWeight={600} fill={tagInk(color)}>{text}</text></g>;
    case "region": return <Frame rect={rect}/>;
    case "window": return null;
  }
}

function Surface({state:s, canvas:c, send}: {state:LiveDrawing;canvas:LiveCanvas;send:Send}) {
  const [draft,setDraft]=useState<LiveMark>();
  const [hover,setHover]=useState<Rect>();
  const [source, setSource] = useState<HTMLImageElement>();
  const needsImage = (m: LiveMark) => m.tool === "redact" && m.redactStyle !== "blackout";
  const preview = Boolean(draft && needsImage(draft)) || c.marks.some(needsImage);
  useEffect(() => {
    if (!preview) {
      setSource(undefined);
      return;
    }
    let current = true;
    void liveRedactionBackdrop().then(async url => {
      if (!current) return;
      const image = new Image();
      image.src = url;
      await image.decode();
      if (current) setSource(image);
    }).catch(() => {
      // The opaque SVG mask still covers the selection.
    });
    return () => { current = false; };
  }, [preview]);
  const active=useRef<LiveMark | null>(null);
  const editor=useRef<HTMLInputElement>(null);
  const bounds={x:0,y:0,width:c.width/c.scale,height:c.height/c.scale};
  const logical=(r:Rect)=>({x:r.x/c.scale,y:r.y/c.scale,width:r.width/c.scale,height:r.height/c.scale});
  const pointer=(e:PointerEvent)=> {
    const p={x:e.clientX*bounds.width/innerWidth,y:e.clientY*bounds.height/innerHeight};
    const magnetic=s.snapEdges && !e.altKey && ["box","ellipse","arrow"].includes(s.tool ?? "");
    return inBounds(magnetic ? snapPoint(p,[bounds,...c.targets.map(logical)]) : p,bounds);
  };
  const reset=useCallback(()=>{
    active.current=null;
    setDraft(undefined);
    setHover(undefined);
  },[]);
  useEffect(reset,[s.tool, reset]);
  useEffect(() => {
    if (s.finishText) editor.current?.blur();
  }, [s.finishText]);

  const abort=useCallback(()=>{
    reset();
    send({kind:"abort"});
  },[reset,send]);
  const commit=(m:LiveMark)=>{
    reset();
    send({kind:"draw",tool:m.tool,points:m.points,text:m.text,pinned:m.pinned});
  };
  function begin(e:PointerEvent<SVGSVGElement>){
    if(e.button!==0 || !s.tool || s.busy || active.current) return;
    // Keep the SVG's default mouse-down from stealing focus immediately
    // after React opens the inline text editor.
    if(s.tool==="text") e.preventDefault();
    const point=pointer(e);
    const next={tool:s.tool,redactStyle:s.redactStyle, points:[point],pinned:e.ctrlKey || e.metaKey,step:c.step,color:s.color,fill:s.infill,text:""};
    if(s.tool==="step" || s.tool==="window") {commit(next);return;}
    if(s.tool!=="text") e.currentTarget.setPointerCapture(e.pointerId);
    active.current=next;
    send({kind:"begin"});
    setDraft(next);
  }
  function move(e:PointerEvent<SVGSVGElement>) {
    const m=active.current;
    const p=pointer(e);
    if(!m) {
      if(s.tool==="window") setHover(c.targets.map(logical).find(r=>p.x>=r.x && p.x<r.x+r.width && p.y>=r.y && p.y<r.y+r.height));
      return;
    }
    if(m.tool==="text" || m.tool==="window") return;
    const a=m.points[0];
    if(m.tool==="pen" || m.tool==="highlight") {
      const prev=m.points[m.points.length-1];
      if(Math.hypot(prev.x-p.x,prev.y-p.y)<1.5) return;
      m.points.push(p);
    } else {
      m.points=[a,m.tool==="region" ? p : fitEndpoint(a,constrainSnapPoint(m.tool,a,p,e.shiftKey),bounds)];
    }
    setDraft({...m});
  }
  function end(e:PointerEvent<SVGSVGElement>) {
    const m=active.current;
    if(!m || m.tool==="text" || m.tool==="window") return;
    move(e);
    const a=m.points[0],b=m.points[m.points.length-1];
    if(m.tool==="region" ? Math.hypot(a.x-b.x,a.y-b.y)<4 : !meaningfulMark(m.tool,a,b)){abort();return;}
    m.pinned ||= e.ctrlKey || e.metaKey;
    commit(m);
  }
  function finishText() {
    const m=active.current;
    if(!m || m.tool!=="text") return;
    const text=editor.current?.value.trim();
    if(text) commit({...m,text}); else abort();
  }

  useEffect(()=>{
    function keys(e:KeyboardEvent) {
      if(e.target instanceof HTMLInputElement || e.repeat || e.altKey) return;
      const key=e.key.toLowerCase();
      if(e.ctrlKey || e.metaKey) {
        if(!s.autoMode && (key==="z" || (key==="y" && !e.shiftKey))) {
          e.preventDefault();
          send({kind:key==="y"||e.shiftKey?"redo":"undo"});
        }
        return;
      }
      if(e.shiftKey) return;
      if(key==="escape") {reset();send({kind:"drop"});return;}
      if(active.current) return;
      const item=TOOL_ITEMS.find(t=>t.shortcut.toLowerCase()===key);
      if(item && item.id!==s.tool) send({kind:"tool",tool:item.id});
      else if(s.tool !== "redact" && ["1","2","3","4"].includes(key)) send({kind:"color",index:Number(key)-1});
      else if(key==="k") send({kind:"keep",enabled:!s.keep});
      else if(key==="s") send({kind:"snap_edges",enabled:!s.snapEdges});
      else if(key==="c") send({kind:"clear"});
      else if(!s.autoMode && (key==="enter" || key===" ")) send({kind:"capture"});
    }
    window.addEventListener("keydown",keys);
    return ()=>window.removeEventListener("keydown",keys);
  },[s,reset,send]);
  return <div className="ink-surface" data-active={Boolean(s.tool)} onContextMenu={e=>{e.preventDefault();reset();send({kind:"drop"});}}>
    <svg viewBox={`0 0 ${bounds.width} ${bounds.height}`} preserveAspectRatio="none"
      onPointerDown={begin} onPointerMove={move} onPointerUp={end} onPointerCancel={abort} onPointerLeave={()=>setHover(undefined)}>
      {c.marks.map((mark,i)=><Ink key={i} mark={mark} canvas={c} source={source}/>)}
      {c.region && <Frame rect={logical(c.region)}/>}
      {hover && s.tool==="window" && <Frame rect={hover}/>}
      {draft && draft.tool!=="text" && <Ink mark={draft} canvas={c} source={source}/>}
    </svg>
    {s.flight && <ScreenshotFlight key={s.flight.shotId} flight={s.flight} canvas={c}/>}
    {(s.tool==="region" || s.tool==="window") && <div className="ink-tip">
      {s.tool==="region"?"Drag a capture region":"Click a window to capture"} · Esc to cancel
    </div>}
    {draft?.tool==="text" && <input ref={editor} autoFocus maxLength={200} className="ink-editor"
      aria-label="Text label" style={{left:`min(${100*draft.points[0].x/bounds.width}%, 100% - 220px)`,
        top:`min(${100*draft.points[0].y/bounds.height}%, 100% - 36px)`,borderColor:swatches[draft.color]}}
      onBlur={finishText} onKeyDown={e=>{
        if(e.nativeEvent.isComposing) return;
        if(!s.autoMode && (e.ctrlKey || e.metaKey) && ["z","y"].includes(e.key.toLowerCase())) {
          e.preventDefault();
          if(e.key.toLowerCase()==="z" && !e.shiftKey) abort();
          return;
        }
        if(e.key==="Tab")e.preventDefault();
        if(e.key==="Escape"){e.stopPropagation();reset();send({kind:"drop"});}
        if(e.key==="Enter" && !e.nativeEvent.isComposing){e.preventDefault();finishText();}
      }}/>}
  </div>;
}

export function LiveDrawingWindow() {
  const [view,setView]=useState<LiveDrawing>();
  const [error,setError]=useState("");
  const queue=useRef(Promise.resolve());
  const send=useCallback((action:DrawingAction)=>{
    setError("");
    queue.current=queue.current.then(()=>liveDrawingAction(action)).catch(err=>setError(String(err)));
  },[]);
  useEffect(()=>{
    let active=true;
    const accept=(next:LiveDrawing)=>{
      if(active) setView(current=>!current || next.revision>=current.revision ? next : current);
    };
    const off=subscribeEvent("live:changed",accept,{requireNativeListener:true});
    void off.then(async()=>{ if(active) accept(await getLiveDrawing()); }).catch(err=>setError(String(err)));
    return ()=>{active=false;void off.then(stop=>stop());};
  },[]);
  if(!view) return null;
  if(view.close) return <button className="ink-close" aria-label="Close capture region"
    title="Close region · capture the whole screen" onClick={()=>send({kind:"clear_region"})}><X size={16}/></button>;
  if(error) return <button className="ink-tip" onClick={()=>send({kind:"drop"})}>{error} · Dismiss</button>;
  return view.canvas ? <Surface state={view} canvas={view.canvas} send={send}/> : <Bar state={view} send={send}/>;
}
