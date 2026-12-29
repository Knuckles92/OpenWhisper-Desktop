import { useCallback, useEffect, useRef, useState, type PointerEvent } from "react";
import { CheckCircle2, Copy, Ellipsis, FileText, FolderOpen, X } from "lucide-react";
import { ThemeProvider } from "../theme";
import { formatDurationSec } from "../lib/format";
import {
  copyWalkthrough, copyWalkthroughReference, dismissWalkthroughReady, dragWalkthroughDocument,
  getSettings, type AppSettings, getWalkthroughPreview, getWalkthroughReady, openWalkthroughDocument, resizeWalkthroughReady, subscribeEvent,
  type WalkthroughCopyFormat, type WalkthroughDocumentAction, type WalkthroughReady,
} from "../lib/ipc";
import { sendSelectedWalkthrough, WalkthroughSend } from "./WalkthroughSend";
import "./WalkthroughReadyWindow.css";

const copyFormats = [
  ["pdf", "PDF"], ["agent_task", "agent instructions"], ["docx", "Word document"], ["markdown", "Markdown"],
] as const;

function delivery(card: WalkthroughReady) {
  if (card.pasteStatus) return card.pasteStatus;
  if (card.pastePending) return "Preparing to paste the PDF, then the instructions…";
  if (card.copied === false) return "Copy failed. Open the file or try copying again.";
  if (!card.copied) return "Your files are saved in the Walkthrough library.";
  if (card.exportFormat === "agent_task") return "Paste the instructions, then attach the PDF to your chat.";
  if (card.writeUpError) return "Copied the as-spoken version.";
  return "Ready to paste into your app.";
}

type FileProps = {
  format: WalkthroughCopyFormat;
  disabled: boolean;
  open: (action: WalkthroughDocumentAction) => void;
  drag: (action: WalkthroughDocumentAction) => void;
};

function SavedFile({ format, disabled, open, drag }: FileProps) {
  const start = useRef<{ x: number; y: number } | null>(null);
  const dragged = useRef(false);
  const label = format === "docx" ? "Word" : format === "markdown" ? "Markdown" : "PDF";
  const action = format === "docx" ? "open_word" : format === "markdown" ? "open_markdown" : "open_pdf";

  const down = (e: PointerEvent<HTMLButtonElement>) => {
    dragged.current = false;
    if (e.button !== 0 || !e.isPrimary || e.pointerType !== "mouse") return;
    start.current = { x: e.clientX, y: e.clientY };
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const move = (e: PointerEvent<HTMLButtonElement>) => {
    if (!start.current || !(e.buttons & 1) || !e.isPrimary) return;
    if (Math.hypot(e.clientX - start.current.x, e.clientY - start.current.y) < 6) return;
    start.current = null;
    dragged.current = true;
    e.currentTarget.releasePointerCapture(e.pointerId);
    drag(action);
  };
  return <button className="ow-btn ow-btn--neutral ow-btn--sm ow-ready-file" disabled={disabled}
    title={"Open or drag the saved " + label + " file"}
    onPointerDown={down} onPointerMove={move} onLostPointerCapture={() => { start.current = null; }}
    onDragStart={e => e.preventDefault()}
    onClick={e => { if (!dragged.current || e.detail === 0) open(action); }}>
    <FileText size={15} />{label}
  </button>;
}

function ReadyCard({ card }: { card: WalkthroughReady }) {
  const { id, version } = card;
  const [thumb, setThumb] = useState<string>();
  const [format, setFormat] = useState(card.exportFormat);
  const [notice, setNotice] = useState<{ message: string; error?: boolean }>();
  const [busy, setBusy] = useState(false);
  const [more, setMore] = useState(false);
  const [sendingMenu, setSendingMenu] = useState(false);
  const [hover, setHover] = useState(false);
  const visited = useRef(false);
  const body = useRef<HTMLDivElement>(null);
  const disabled = busy || card.pastePending;
  const menuChange = useCallback((open: boolean) => {
    if (open) {
      setMore(false);
      setNotice(undefined);
    }
    setSendingMenu(open);
  }, []);

  const dismiss = useCallback((review = false) => dismissWalkthroughReady(id, version, review)
    .catch(error => setNotice({ message: String(error), error: true })), [id, version]);

  useEffect(() => {
    let live = true;
    void getWalkthroughPreview(id, undefined, true).then(shot => {
      if (live) setThumb(shot?.imageDataUrl);
    }).catch(() => { /* The files remain usable without a thumbnail. */ });
    return () => { live = false; };
  }, [id]);

  useEffect(() => {
    const node = body.current!;
    // Replacing the guide under a stationary pointer may not generate pointerenter.
    if (node.matches(":hover")) {
      visited.current = true;
      setHover(true);
    }
    const measure = () => {
      const height = Math.ceil(node.getBoundingClientRect().height);
      if (height) void resizeWalkthroughReady(height).catch(console.warn);
    };
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    // A paste result can show the window again at its default size.
    measure();
    return () => observer.disconnect();
  }, [card]);

  useEffect(() => {
    if (hover || more || sendingMenu || disabled) return;
    const timer = setTimeout(() => void dismiss(), visited.current ? 4000 : 14000);
    return () => clearTimeout(timer);
  }, [hover, more, sendingMenu, disabled, dismiss, card]);

  useEffect(() => {
    const escape = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || sendingMenu) return;
      if (more) setMore(false);
      else void dismiss();
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [more, sendingMenu, dismiss]);

  async function run(task: () => Promise<void | string>, pending?: string) {
    if (disabled) return;
    setMore(false);
    setBusy(true);
    setNotice(pending ? { message: pending } : undefined);
    try {
      const message = await task();
      setNotice(message ? { message } : undefined);
    } catch (error) {
      setNotice({ message: String(error), error: true });
    } finally {
      setBusy(false);
    }
  }
  const open = (action: WalkthroughDocumentAction) => void run(async () => {
    await openWalkthroughDocument(id, version, action);
    await dismiss();
  });

  return <main className="ow-ready" aria-label="Walkthrough ready">
    <div className="ow-ready-body" ref={body}
      onPointerEnter={() => { visited.current = true; setHover(true); }} onPointerLeave={() => setHover(false)}>
      <div className="ow-ready-header">
        <CheckCircle2 size={18} />
        <strong>{card.writtenUp ? "Write-up" : "Walkthrough"} {card.copied && !card.pasteStatus && !card.pastePending ? "copied" : "saved"}</strong>
        {card.reference && <button className="ow-btn ow-btn--sm ow-ready-ref" disabled={disabled}
          title={"Copy reference " + card.reference} onClick={() => void run(async () => {
            await copyWalkthroughReference(id, version);
            return "Reference copied.";
          })}>{card.reference}</button>}
        <button className="ow-btn ow-btn--ghost ow-btn--sm" aria-label="Dismiss" onClick={() => void dismiss()}><X size={16} /></button>
      </div>
      <div className="ow-ready-summary">
        {thumb && <img alt="" src={thumb} />}
        <div>
          <div title={card.title}>{card.title}</div>
          <span>{card.shotCount} screenshot{card.shotCount === 1 ? "" : "s"} · {formatDurationSec(card.durationSec)}</span>
        </div>
      </div>
      <p role="status" className={notice?.error ? "ow-ready-error" : ""}>{notice?.message ?? delivery(card)}</p>
      {card.writeUpError === "canceled" ? <p>AI write-up canceled.</p> :
        card.writeUpError && <p className="ow-ready-error">Write-up failed. {card.writeUpError}</p>}
      {more && !sendingMenu && <div className="ow-ready-more" role="group" aria-label="Document actions">
        <button onClick={() => open("open_pdf")}><FileText size={15} />Open PDF</button>
        <button onClick={() => open("open_word")}><FileText size={15} />Open Word document</button>
        <button onClick={() => open("reveal")}><FolderOpen size={15} />Show in folder</button>
        {copyFormats.map(([value, name]) => <button key={value} onClick={() => void run(async () => {
          await copyWalkthrough(id, value, version);
          setFormat(value);
          return "Copied " + name + ".";
        })}><Copy size={15} />Copy {name}</button>)}
      </div>}
      <div className="ow-ready-actions">
        <SavedFile disabled={disabled} format={format} open={open}
          drag={action => void run(() => dragWalkthroughDocument(id, version, action))} />
        <button className="ow-btn ow-btn--primary ow-btn--sm" disabled={disabled}
          onClick={() => void dismiss(true)}>Review</button>
        <WalkthroughSend disabled={disabled} inline onOpenChange={menuChange}
          onError={message => setNotice({ message, error: true })}
          onChoose={(destination, name) => void run(() => sendSelectedWalkthrough(id, version, destination), "Sending to " + name + "…")} />
        <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={disabled} aria-expanded={more && !sendingMenu}
          aria-label="More actions" onClick={() => setMore(!more)}><Ellipsis size={16} /></button>
      </div>
    </div>
  </main>;
}

export function WalkthroughReadyWindow() {
  const [card, setCard] = useState<WalkthroughReady | null>(null);
  const [theme, setTheme] = useState<Pick<AppSettings, "themeMode" | "accentColor" | "fontScale">>();
  useEffect(() => {
    if (!card) return;
    let live = true;
    void getSettings().then(({ themeMode, accentColor, fontScale }) => {
      if (live) setTheme({ themeMode, accentColor, fontScale });
    }).catch(console.warn);
    return () => { live = false; };
  }, [card?.id]);
  useEffect(() => {
    let live = true;
    let received = false;
    let stop: (() => void) | undefined;
    void subscribeEvent("walkthrough:ready", update => {
      received = true;
      if (live) setCard(update);
    }).then(async unlisten => {
      if (!live) return unlisten();
      stop = unlisten;
      const snapshot = await getWalkthroughReady();
      if (live && !received) setCard(snapshot);
    }).catch(console.warn);
    return () => { live = false; stop?.(); };
  }, []);
  return card && <ThemeProvider initialThemeMode={theme?.themeMode} initialAccent={theme?.accentColor}
    initialFontScale={theme?.fontScale}>
    <ReadyCard key={card.id + "/" + card.version} card={card} />
  </ThemeProvider>;
}
