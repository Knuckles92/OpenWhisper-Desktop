import { useEffect, useRef, useState } from "react";
import {
  editWalkthroughPrompt,
  type WalkthroughPromptEdit,
  type WalkthroughPromptState,
  type WalkthroughStyle,
} from "../lib/ipc";
import { Modal } from "./Modal";

export function styleFor(instructions: string, styles: WalkthroughStyle[]) {
  return instructions.trim() ? styles.find((s) => s.instructions === instructions.trim()) : styles[0];
}

export function StyleOptions({ styles }: { styles: WalkthroughStyle[] }) {
  return <>{styles.map((s) => <option key={s.id} value={`style:${s.id}`}>
    {s.name === "Your own" ? "Your own (saved)" : s.name}
  </option>)}</>;
}

interface Props {
  mode: "edit" | "new" | "redo";
  styles: WalkthroughStyle[];
  instructions: string;
  onSaved: (value: WalkthroughPromptState) => void;
  onClose: () => void;
  onRun?: (style: string, prompt: string) => void;
}

export function WalkthroughPrompt({ mode, styles, instructions, onSaved, onClose, onRun }: Props) {
  const initial = mode === "new" ? "" : instructions || styles[0]?.instructions || "";
  const [text, setText] = useState(initial);
  const [name, setName] = useState("");
  const [namedDraft, setNamedDraft] = useState<string | null>(mode === "new" ? "" : null);
  const naming = namedDraft !== null;
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState("");
  const [working, setWorking] = useState(false);
  const [saving, setSaving] = useState(false);
  const [own, setOwn] = useState(() => styleFor(initial, styles) ? "" : initial);
  const timer = useRef<number | undefined>(undefined);
  const queue = useRef(Promise.resolve());
  const last = useRef(initial.trim());
  const current = styleFor(text, styles);
  const oneOff = mode === "redo";
  const selected = current ? `style:${current.id}` : "own";

  // Serialise writes so a slow disk cannot restore an earlier keystroke
  // after a newer choice, close, or named-style save.
  const persist = (edit: WalkthroughPromptEdit) => {
    window.clearTimeout(timer.current);
    setSaving(true);
    setError("");
    const next = queue.current.then(async () => {
      if (edit.action === "use" && edit.instructions.trim() === last.current) return true;
      try {
        const state = await editWalkthroughPrompt(edit);
        last.current = (state.instructions || state.styles[0]?.instructions || "").trim();
        onSaved(state);
        return true;
      } catch (err) {
        setError(String(err));
        return false;
      }
    });
    const finished = next.then(() => { if (queue.current === finished) setSaving(false); });
    queue.current = finished;
    return next;
  };

  useEffect(() => () => window.clearTimeout(timer.current), []);

  const changeText = (words: string, immediate = false) => {
    setText(words);
    setError("");
    setDeleting(false);
    if (words.trim() && !styleFor(words, styles)) setOwn(words);
    if (mode !== "edit") return;
    window.clearTimeout(timer.current);
    const save = () => void persist({ action: "use", instructions: words });
    if (immediate) save();
    else timer.current = window.setTimeout(save, 400);
  };

  const close = async () => {
    if (working) return;
    if (deleting) { setDeleting(false); return; }
    if (mode === "edit" && naming) {
      setNamedDraft(null);
      setName("");
      setError("");
      return;
    }
    if (mode === "edit") {
      setWorking(true);
      const saved = await persist({ action: "use", instructions: text });
      setWorking(false);
      if (!saved) return;
    }
    onClose();
  };

  const submit = async () => {
    if (working) return;
    const words = (namedDraft ?? text).trim();
    if (!words && (naming || oneOff)) { setError("Enter instructions for the write-up."); return; }
    if (naming && !name.trim()) { setError("Give the style a name."); return; }
    if (mode === "edit" && !naming) { await close(); return; }
    setWorking(true);
    if (name.trim() && !await persist({ action: "save", name, instructions: words, preserve_prompt: oneOff })) {
      setWorking(false);
      return;
    }
    if (oneOff) onRun?.(name.trim() || current?.name || "Your own", words);
    onClose();
  };

  const deleteStyle = async () => {
    if (!current || working) return;
    setWorking(true);
    if (await persist({ action: "delete", id: current.id })) {
      setOwn(text);
      setDeleting(false);
    }
    setWorking(false);
  };

  return <Modal open title={oneOff ? "Redo write-up" : naming ? "Save as write-up style" : "Walkthrough write-up prompt"}
    subtitle={oneOff ? "Use these instructions once. Your prompt for future walkthroughs stays the same." :
      naming ? "A name already saved will replace that style." : "Tell the writer how to organize your screenshots and narration."}
    onClose={() => void close()}
    footer={<div className="ow-row ow-row--wrap ow-row--between" style={{ width: "100%", gap: 8 }}>
      <span className="ow-muted" style={{ fontSize: "0.82rem" }} role="status">
        {saving ? "Saving…" : mode === "edit" && !naming && !deleting ? "Saved as you type." : ""}
      </span>
      <div className="ow-row" style={{ gap: 8 }}>
        {(naming || deleting || oneOff) && <button type="button" className="ow-btn ow-btn--neutral" disabled={working}
          onClick={() => void close()}>Cancel</button>}
        <button type="button" className={deleting ? "ow-btn ow-btn--danger" : "ow-btn ow-btn--primary"}
          disabled={working} onClick={() => void (deleting ? deleteStyle() : submit())}>
          {deleting ? "Delete style" : oneOff ? "Redo write-up" : naming ? "Save style" : "Save"}
        </button>
      </div>
    </div>}>
    <div className="ow-wt-prompt">
      {deleting ? <p>Delete the style “{current?.name}”? Its words will stay in your prompt.</p> : <>
        {!naming && <label className="ow-qr-field">
          <span className="ow-qr-field-label">Start from style</span>
          <select className="ow-select" value={selected} disabled={working}
            onChange={(event) => {
              const picked = styles.find((s) => `style:${s.id}` === event.target.value);
              changeText(picked?.instructions ?? own, true);
            }}>
            <StyleOptions styles={styles}/>
            {(own || !current) && <option value="own">Your own</option>}
          </select>
        </label>}
        {naming && <label className="ow-qr-field">
          <span className="ow-qr-field-label">Style name</span>
          <input autoFocus className="ow-input" value={name} disabled={working} maxLength={60} onChange={(e) => setName(e.target.value)}/>
        </label>}
        <label className="ow-qr-field">
          <span className="ow-qr-field-label">{oneOff ? "What should the write-up be?" : "Instructions"}</span>
          <textarea autoFocus={!naming} className="ow-textarea" rows={6} disabled={working} value={namedDraft ?? text}
            placeholder={styles[0]?.instructions}
            onChange={(e) => naming ? setNamedDraft(e.target.value) : changeText(e.target.value)}/>
        </label>
        {oneOff && <label className="ow-qr-field">
          <span className="ow-qr-field-label">Name it to keep it as a style (optional)</span>
          <input className="ow-input" value={name} disabled={working} maxLength={60} onChange={(e) => setName(e.target.value)}/>
        </label>}
        {mode === "edit" && !naming && current && current !== styles[0] && <button type="button"
          className="ow-studio-link" disabled={working || saving} onClick={() => setDeleting(true)}>Delete style…</button>}
        {mode === "edit" && !naming && !current && text.trim() && <button type="button"
          className="ow-studio-link" disabled={working} onClick={() => setNamedDraft(text)}>Save as style…</button>}
      </>}
      {error && <p role="alert">{error}</p>}
    </div>
  </Modal>;
}
