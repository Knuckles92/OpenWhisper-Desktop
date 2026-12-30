import { useEffect, useRef, useState } from "react";
import { ListChecks, Mic, Plus, Square } from "lucide-react";
import { Modal, SettingTile } from "../../components";
import {
  dictateCleanupRule, polishCleanupRule, stopCleanupRule, upsertCleanupRule,
  type CleanupRule, type RuleProgress,
} from "../../lib/ipc";
import type { SettingsSharedContext } from "./destinations";

type Review = { raw: string; dictated: boolean; suggestion: string | null; text: string };
type Activity = RuleProgress | { phase: "starting" | "polishing" };
type Take = { id: string; discard?: boolean };

// The Settings window unmounts on close. Preserve only the unsaved source
// wording in this window's memory, never in settings, History or localStorage.
let pendingInstruction = "";

export function RuleComposer({ ctx, rules, onSaved }: {
  ctx: SettingsSharedContext;
  rules: CleanupRule[];
  onSaved: (id: string) => Promise<void>;
}) {
  const { settings } = ctx;
  const [draft, setDraft] = useState(pendingInstruction);
  const [activity, setActivity] = useState<Activity | null>(null);
  const [levels, setLevels] = useState<number[]>([]);
  const [notice, setNotice] = useState("");
  const [review, setReview] = useState<Review | null>(null);
  const [saving, setSaving] = useState(false);
  const take = useRef<Take | null>(null);
  const mounted = useRef(true);
  const running = useRef(false);
  const source = useRef<HTMLInputElement>(null);
  const agent = /^installed[-_]agent$/i.test(settings.cleanupProvider);
  const destination = [settings.cleanupProvider, settings.cleanupModel].filter(Boolean).join(" · ");
  const listening = activity?.phase === "listening" || activity?.phase === "starting";
  const blocked = !settings.cleanupEnabled || !!activity || !!review;

  function updateDraft(text: string) {
    pendingInstruction = text;
    setDraft(text);
    setNotice("");
  }

  function stop(discard: boolean) {
    const current = take.current;
    if (!current) return;
    current.discard = discard;
    void stopCleanupRule(current.id, discard).catch(err => {
      if (mounted.current) setNotice(String(err));
    });
  }

  useEffect(() => {
    mounted.current = true;
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && take.current) {
        event.preventDefault();
        event.stopImmediatePropagation();
        stop(true);
      }
    };
    window.addEventListener("keydown", escape, true);
    return () => {
      window.removeEventListener("keydown", escape, true);
      mounted.current = false;
      stop(true);
    };
  }, []);

  function problem(text: string) {
    if (rules.some(rule => rule.instruction.trim().toLowerCase() === text.trim().toLowerCase())) {
      return "That rule already exists.";
    }
    return rules.length >= 50 ? "Rule limit reached (50)." : "";
  }

  async function start(dictated: boolean) {
    if (running.current || blocked) return;
    running.current = true;
    setNotice("");
    try {
      let raw = draft.trim();
      if (dictated) {
        if (rules.length >= 50) { setNotice("Rule limit reached (50)."); return; }
        const request: Take = { id: crypto.randomUUID() };
        take.current = request;
        setActivity({ phase: "starting" });
        setLevels([]);
        const text = await dictateCleanupRule(request.id, event => {
          // Stop or close may have raced a worker that was still opening the mic.
          if (!mounted.current || request.discard !== undefined) {
            void stopCleanupRule(request.id, !mounted.current || !!request.discard).catch(() => {});
          }
          if (!mounted.current || take.current !== request) return;
          setActivity(event);
          if (event.phase === "listening") setLevels(old => [...old.slice(-27), event.level]);
        });
        take.current = null;
        if (!text || !mounted.current || request.discard) return;
        raw = [raw, text.trim()].filter(Boolean).join(" ");
        updateDraft(raw);
      }
      if (!raw) return;
      const reason = problem(raw);
      if (reason) { setNotice(reason); return; }
      setActivity({ phase: "polishing" });
      const suggestion = await polishCleanupRule(raw, settings.cleanupProvider, settings.cleanupModel);
      if (mounted.current) setReview({ raw, dictated, suggestion, text: suggestion || raw });
    } catch (err) {
      if (mounted.current) setNotice(String(err));
    } finally {
      take.current = null;
      running.current = false;
      if (mounted.current) setActivity(null);
    }
  }

  function closeReview() {
    if (saving) return;
    setReview(null);
    setNotice("");
    source.current?.focus();
  }

  async function save() {
    const instruction = review?.text.trim();
    if (!instruction || saving) return;
    const reason = problem(instruction);
    if (reason) { setNotice(reason); return; }
    setSaving(true);
    try {
      const rule = await upsertCleanupRule({
        name: instruction.length > 48 ? instruction.slice(0, 48) + "…" : instruction,
        instruction, source: "user", enabled: true,
      });
      updateDraft("");
      setReview(null);
      await onSaved(rule.id);
    } catch (err) {
      setNotice(String(err));
    } finally { setSaving(false); }
  }

  return <>
    <SettingTile icon={<ListChecks size={17} className="ow-ic-blue" />}
      title="Teach a new rule"
      description={agent
        ? "Installed agents do not receive learned rules. Choose a text model for polishing and automatic use."
        : `Type or dictate an instruction. Review the suggestion from ${destination || "your cleanup model"} before saving.`}
      fullWidthBody>
      <div className="ow-row ow-row--wrap" style={{ gap: 8 }}>
        <input ref={source} className="ow-input" style={{ flex: "1 1 235px" }}
          placeholder='Try: Always spell my name "Alex Rivera"' aria-label="New rule instruction"
          disabled={blocked} value={draft} onChange={e => updateDraft(e.target.value)}
          onKeyDown={e => { if (e.key === "Enter" && !e.nativeEvent.isComposing) void start(false); }} />
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
          title={listening ? "Stop and transcribe. Press Esc to discard." : "Speak your instruction"}
          disabled={blocked && !listening} onClick={() => listening ? stop(false) : void start(true)}>
          {listening ? <><Square size={13} />Stop</> : <><Mic size={13} />Dictate</>}
        </button>
        <button type="button" className="ow-btn ow-btn--primary ow-btn--sm"
          disabled={blocked || !draft.trim()} onClick={() => void start(false)}>
          <Plus size={13} />Add rule
        </button>
      </div>
      {settings.selectedBackend === "openai_api" && <small>{settings.speechDestination}</small>}
      {settings.selectedBackend === "remote" && <small>Audio goes to {settings.remotePairedHost || "your paired computer"}.</small>}
      {activity && <div className="ow-row ow-row--wrap ow-sd-subcard" style={{ gap: 8, overflowWrap: "anywhere" }}>
        {activity.phase === "starting" && <span role="status">Opening microphone…</span>}
        {activity.phase === "listening" && <>
          <strong>Listening</strong>
          <span>{activity.mic}</span>
          <span aria-hidden="true" className="ow-row" style={{ height: 24, gap: 2, minWidth: 110 }}>
            {levels.map((value, i) => <span key={i} style={{ width: 2, borderRadius: 2,
              height: 2 + Math.min(1, Math.max(0, value)) * 22, background: "currentColor" }} />)}
          </span>
          <span>{Math.max(0, 60 - activity.seconds)}s left</span>
          <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm"
            onClick={() => stop(true)}>Discard take</button>
        </>}
        {activity.phase === "transcribing" && <span role="status">Transcribing with {ctx.runtime?.loadedModelName || settings.selectedModelId}…</span>}
        {activity.phase === "polishing" && <span role="status">Polishing with {destination}…</span>}
      </div>}
      {notice && !review && <div role="alert">{notice}</div>}
    </SettingTile>
    <Modal open={!!review} title="Review your new rule" onClose={closeReview} footer={<>
      <button type="button" className="ow-btn ow-btn--neutral" disabled={saving} onClick={closeReview}>Cancel</button>
      <button type="button" className="ow-btn ow-btn--primary" disabled={!review?.text.trim() || saving}
        onClick={() => void save()}>Save rule</button>
    </>}>
      {review && <div style={{ display:"grid", gap:12, overflowWrap:"anywhere" }}>
        <span>{review.dictated ? "You said" : "You typed"} · “{review.raw}”</span>
        {!review.suggestion && <div role="status">AI polish unavailable. Review your {review.dictated ? "transcription" : "original wording"} before saving.</div>}
        {review.suggestion && review.suggestion.toLowerCase() !== review.raw.toLowerCase() &&
          <div className="ow-row ow-row--wrap" style={{gap:6}}>
            <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => { setNotice(""); setReview({ ...review, text: review.suggestion || review.raw }); }}>Use polished</button>
            <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => { setNotice(""); setReview({ ...review, text: review.raw }); }}>Use {review.dictated ? "as transcribed" : "as typed"}</button>
          </div>}
        <label className="ow-field">
          <span className="ow-field__label">Rule instruction</span>
          <textarea autoFocus className="ow-textarea" rows={4} value={review.text}
            onChange={e => { setNotice(""); setReview({ ...review, text: e.target.value }); }} />
        </label>
        {notice && <div role="alert">{notice}</div>}
      </div>}
    </Modal>
  </>;
}
