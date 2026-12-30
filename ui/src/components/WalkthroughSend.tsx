import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ChevronDown, ChevronLeft, ChevronRight, FolderOpen, Plus, Send } from "lucide-react";
import {
  pickFolder, sendWalkthroughToAgent, walkthroughSendOptions, walkthroughSendThreads,
  type WalkthroughDestination, type WalkthroughSendOptions, type WalkthroughThread,
} from "../lib/ipc";
import "./WalkthroughSend.css";

type Target = WalkthroughDestination["target"];
const names: Record<Target, string> = {
  t3: "T3 Code", codex: "Codex", claude_code: "Claude Code", opencode_cli: "OpenCode",
};

type Threads = { threads: WalkthroughThread[]; error?: string };
let cached: { expires: number; listing: Promise<Threads> } | undefined;

function recentThreads() {
  if (cached && Date.now() < cached.expires) return cached.listing;
  const listing = walkthroughSendThreads()
    .then(threads => ({ threads: threads.slice(0, 8) }))
    .catch(error => ({ threads: [], error: String(error) }))
    .finally(() => {
      if (cached?.listing === listing) cached.expires = Date.now() + 15_000;
    });
  cached = { expires: Infinity, listing };
  return listing;
}

export async function sendSelectedWalkthrough(id: string, version: number, destination: WalkthroughDestination) {
  try {
    return await sendWalkthroughToAgent(id, version, destination);
  } finally {
    cached = undefined;
  }
}

interface Props {
  disabled: boolean;
  inMenu?: boolean;
  inline?: boolean;
  onChoose: (destination: WalkthroughDestination, name: string) => void;
  onError: (message: string) => void;
  onDismiss?: () => void;
  onOpenChange?: (open: boolean) => void;
}

/** The picker never receives the document. Rust resolves the version only on explicit selection. */
export function WalkthroughSend({ disabled, inMenu, inline, onChoose, onError, onDismiss, onOpenChange }: Props) {
  const [anchor, setAnchor] = useState<DOMRect>();
  const [options, setOptions] = useState<WalkthroughSendOptions>();
  const [threads, setThreads] = useState<Threads>();
  const [target, setTarget] = useState<Target>();
  const [error, setError] = useState("");
  const panel = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const dismiss = useRef(onDismiss);
  dismiss.current = onDismiss;

  const close = () => {
    setAnchor(undefined);
    dismiss.current?.();
  };

  useEffect(() => {
    if (!anchor) return;
    onOpenChange?.(true);
    let stale = false;
    void walkthroughSendOptions().then(async result => {
      if (stale) return;
      setOptions(result);
      if (result.t3) {
        const list = await recentThreads();
        if (!stale) setThreads(list);
      }
    }).catch(e => { if (!stale) setError(String(e)); });

    const outside = (e: PointerEvent) => {
      const node = e.target as Node;
      if (!panel.current?.contains(node) && !trigger.current?.contains(node)) close();
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      trigger.current?.focus();
      close();
    };
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("keydown", escape, true);
    if (!inline) window.addEventListener("resize", close);
    return () => {
      stale = true;
      onOpenChange?.(false);
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("keydown", escape, true);
      window.removeEventListener("resize", close);
    };
  }, [anchor, inline, onOpenChange]);

  useEffect(() => {
    if (anchor) {
      panel.current?.scrollTo(0, 0);
      panel.current?.focus({ preventScroll: true });
    }
  }, [target, anchor]);

  const choose = (dest: WalkthroughDestination) => {
    close();
    onChoose(dest, names[dest.target]);
  };
  const browse = async () => {
    if (!target || target === "t3") return;
    try {
      const folder = await pickFolder();
      if (folder && trigger.current?.isConnected) choose({ target, folder, remember: true });
    } catch (e) {
      close();
      onError(String(e));
    }
  };

  const menu = () => {
    if (error) return <p role="alert">{error}</p>;
    if (!options) return <p>Looking for coding agents…</p>;
    if (target) {
      const places = options.projects.map(({ title, folder }) => ({ title, folder }));
      if (target !== "t3") {
        for (const folder of options.recentFolders) {
          places.push({ title: folder.split(/[\\/]+/).filter(Boolean).at(-1) ?? folder, folder });
        }
      }
      return <>
        <button className="ow-send-back" onClick={() => setTarget(undefined)}><ChevronLeft size={15} />
          {target === "t3" ? "New T3 Code thread" : names[target]}</button>
        {places.map(({ title, folder }) => <button key={folder} title={folder} onClick={() => choose({ target, folder })}>
          <FolderOpen size={15} /><span>{title}</span>
        </button>)}
        {target !== "t3" && <button onClick={() => void browse()}><Plus size={15} />Choose a folder…</button>}
      </>;
    }
    if (!options.t3 && !options.agents.length) return <p>Install the T3 Code command, Claude Code, Codex or OpenCode to send a walkthrough.</p>;
    return <>
      {options.t3 && <>
        <h3>T3 Code</h3>
        {options.projects.length > 0
          ? <button onClick={() => setTarget("t3")}><Plus size={15} />New thread in<ChevronRight size={15} /></button>
          : <p>No T3 Code projects found on this computer.</p>}
        {!threads && <p>Looking for open threads…</p>}
        {threads && !threads.threads.length && <p>{threads.error || "No open threads."}</p>}
        {threads?.threads.map(thread => (
          <button key={thread.project.id + "/" + thread.id}
            title={thread.title + " · " + thread.state + " in " + thread.project.title}
            onClick={() => choose({ target: "t3", folder: thread.project.folder, threadId: thread.id, threadTitle: thread.title })}>
            <i data-state={thread.state} aria-label={thread.state} />
            <span>{thread.title} · {thread.project.title}</span>
          </button>
        ))}
      </>}
      {!!options.agents.length && <h3>New session</h3>}
      {options.agents.map(agent => <button key={agent} onClick={() => setTarget(agent)}>
        {names[agent]}<ChevronRight size={15} />
      </button>)}
    </>;
  };

  const above = anchor && anchor.top > window.innerHeight - anchor.bottom;
  const content = anchor && (
    <div ref={panel} className="ow-wt-send" role="dialog" aria-label="Send walkthrough to" tabIndex={-1}
      onClick={e => e.stopPropagation()}
      onKeyDown={event => {
        if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
        event.preventDefault();
        const buttons = Array.from(event.currentTarget.querySelectorAll("button"));
        const current = buttons.indexOf(document.activeElement as HTMLButtonElement);
        const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1
          : event.key === "ArrowDown" ? current + 1 : current < 0 ? buttons.length - 1 : current - 1;
        buttons.at(next % buttons.length)?.focus();
      }}
      style={inline ? undefined : {
        right: Math.max(8, Math.min(window.innerWidth - anchor.right, window.innerWidth - 372)),
        ...(above ? { bottom: window.innerHeight - anchor.top + 6 } : { top: anchor.bottom + 6 }),
        maxHeight: Math.max(100, (above ? anchor.top : window.innerHeight - anchor.bottom) - 16),
      }}>
      {menu()}
    </div>
  );
  return <>
    <button type="button" ref={trigger} disabled={disabled} title="Send this walkthrough to a coding agent"
      className={inMenu ? "ow-dropdown-item" : inline ? "ow-btn ow-btn--neutral ow-btn--sm" : "ow-wt-action-pill ow-send-trigger"}
      aria-haspopup="dialog" aria-expanded={!!anchor}
      onClick={event => {
        if (anchor) { close(); return; }
        setOptions(undefined); setTarget(undefined); setThreads(undefined); setError("");
        setAnchor(event.currentTarget.getBoundingClientRect());
      }}>
      {!inMenu && <Send size={13} />}Send to{inMenu ? <ChevronRight size={14} /> : <ChevronDown size={14} />}
    </button>
    {inline ? content : content && createPortal(content, trigger.current?.closest("dialog") ?? document.body)}
  </>;
}
