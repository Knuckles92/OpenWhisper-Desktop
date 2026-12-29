import { Fragment, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { X } from "lucide-react";
import { finishLogReview, updateLogReview, type LogKind, type LogPreview, type LogReviewOptions } from "../lib/ipc";
import { sizeText } from "../lib/logFilters";
import { Switch } from "./Switch";

const titles: Record<LogKind, string> = {
  secret: "Keys and passwords", user: "Your user name", file: "File names",
  computer: "Computer names", device: "Microphones and speakers",
  address: "Email and network addresses", custom: "Words you added",
};
const kinds = Object.keys(titles) as LogKind[];

function PreviewText({ value }: { value: LogPreview }) {
  const box = useRef<HTMLPreElement>(null);
  useLayoutEffect(() => {
    if (box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [value.options.markedOnly]);
  const parts: ReactNode[] = [];
  let at = 0;
  for (const { start, end, kind } of value.marks) {
    parts.push(<Fragment key={start}>{value.text.slice(at, start)}
      <mark title={titles[kind]} data-hidden={value.options.hidden.includes(kind)}>{value.text.slice(start, end)}</mark>
    </Fragment>);
    at = end;
  }
  return <pre tabIndex={0} className="log-preview" aria-label="What the file will say" ref={box}>
    {parts}{value.text.slice(at)}
  </pre>;
}

interface Props {
  value: LogPreview;
  busy: boolean;
  setBusy: (busy: boolean) => void;
  onChange: (preview: LogPreview) => void;
  onClose: (saved?: string) => void;
}

export function LogShare({ value, busy, setBusy, onChange, onClose }: Props) {
  const [word, setWord] = useState("");
  const [error, setError] = useState("");
  const [copied, setCopied] = useState(false);
  const { counts, options } = value;
  const { hidden, words, markedOnly } = options;
  const found = kinds.filter(k => counts[k]);
  const count = (list: LogKind[]) => list.reduce((sum, k) => sum + (counts[k] ?? 0), 0);
  const n = count(found);
  const gone = count(hidden);
  const clean = n > 0 && gone === n;
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 1800);
    return () => clearTimeout(timer);
  }, [copied]);

  async function change(patch: Partial<LogReviewOptions>) {
    if (busy) return;
    setBusy(true);
    setError("");
    setCopied(false);
    try {
      const next = await updateLogReview(value.id, { ...options, ...patch });
      if (patch.words) setWord("");
      onChange(next);
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }

  async function finish(action: "save" | "copy") {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      const name = await finishLogReview(value.id, action);
      if (action === "copy") setCopied(true);
      else if (name) onClose(name);
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }

  return <div className="log-share">
    <aside className="log-privacy">
      <h2>Check before you share</h2>
      <p>Hidden details are replaced in the copy. The original log stays on this computer.</p>
      {found.map(k => <div key={k} className="log-kind">
        <div><b>{titles[k]}</b><small>{counts[k] === 1 ? "Found once" : `Found ${counts[k]?.toLocaleString()} times`}</small></div>
        <span className={hidden.includes(k) ? "" : "is-shown"}>{hidden.includes(k) ? "Hidden" : "Shown"}</span>
        <Switch label={titles[k]} checked={hidden.includes(k)} disabled={busy}
          onChange={on => void change({ hidden: on ? [...hidden, k] : hidden.filter(x => x !== k) })} />
      </div>)}
      <form onSubmit={event => {
        event.preventDefault();
        if (word.trim()) void change({ words: [...words, word.trim()] });
      }}>
        <label htmlFor="log-word">Hide something else</label>
        <div className="log-row">
          <input value={word} onChange={e => setWord(e.target.value)} id="log-word" className="ow-input"
            placeholder="A name, a project, an address" disabled={busy} />
          <button className="log-btn" disabled={busy || !word.trim()}>Hide</button>
        </div>
        {words.map(w => <button type="button" key={w} className="log-btn log-word" disabled={busy}
          aria-label={`Stop hiding ${w}`} onClick={() => void change({ words: words.filter(x => x !== w) })}>
          <span>{w}</span><X size={13} />
        </button>)}
      </form>
      <p className="log-advice">Automatic checks can miss personal details, especially in error messages. Read through the file before sharing it.</p>
    </aside>
    <div className="log-check">
      <div className="log-row">
        <strong role="status">{!n ? "Nothing private was recognized" :
          `${clean ? "" : gone.toLocaleString() + " of "}${n.toLocaleString()} ${n === 1 ? "place" : "places"} hidden`}</strong>
        <button className="log-icon" aria-label="Close review" disabled={busy} onClick={() => onClose()}><X size={18} /></button>
      </div>
      <div className="log-row log-views">
        <button className="log-btn" aria-pressed={markedOnly} disabled={busy || !n}
          onClick={() => void change({ markedOnly: true })}>Marked entries</button>
        <button className="log-btn" aria-pressed={!markedOnly} disabled={busy}
          onClick={() => void change({ markedOnly: false })}>Whole file</button>
        {!!n && <button className="log-btn log-all" disabled={busy} onClick={() => void change({ hidden: clean ? [] : kinds })}>
          {clean ? "Show all" : "Hide all"}
        </button>}
      </div>
      <PreviewText value={value} />
      {error && <div role="alert">{error}</div>}
      <footer className="log-row">
        <small>{sizeText(value.bytes)}{value.truncated &&
          ` · Preview limited to the end of the file (${value.shown.toLocaleString()} of ${value.total.toLocaleString()} entries)`}</small>
        <button className="log-btn" disabled={busy} onClick={() => void finish("copy")}>
          {copied ? "Copied" : clean ? "Copy clean text" : "Copy to clipboard"}
        </button>
        <button className="log-btn log-primary" disabled={busy} onClick={() => void finish("save")}>
          {clean ? "Save clean copy…" : "Save…"}
        </button>
      </footer>
    </div>
  </div>;
}
