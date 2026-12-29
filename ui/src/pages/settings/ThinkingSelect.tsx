import { useEffect, useState } from "react";
import { cleanupThinkingLevels, nearestThinkingLevel, type CleanupThinking } from "../../lib/ipc";

const names: Record<CleanupThinking, string> = {
  off: "Off", minimal: "Minimal", low: "Low", medium: "Medium", high: "High",
  xhigh: "Extra high", max: "Max", ultra: "Ultra",
};

type ThinkingProps = {
  label: string;
  saved: CleanupThinking;
  levels: CleanupThinking[];
  onSave: (value: CleanupThinking) => void;
  hint?: string;
};

export function ThinkingSelect({ label, saved, levels, onSave, hint }: ThinkingProps) {
  const shown = nearestThinkingLevel(saved, levels);
  const explanation = shown && shown !== saved
    ? "Your " + names[saved] + " setting runs at " + names[shown] + " here." : "";
  return <label className="ow-field">
    <span className="ow-field__label">{label}</span>
    <select className="ow-select" aria-label={label} disabled={!shown} value={shown ?? ""}
      onChange={event => onSave(event.target.value as CleanupThinking)}>
      {!shown && <option value="">Provider default</option>}
      {levels.map(level => <option key={level} value={level}>{names[level]}</option>)}
    </select>
    {(explanation || hint) && <small className="ow-muted">{[hint, explanation].filter(Boolean).join(" ")}</small>}
  </label>;
}

export function CleanupThinkingSelect({ provider, model, saved, onSave, revision }: {
  provider: string; model: string; revision: number;
} & Pick<ThinkingProps, "saved" | "onSave">) {
  const [levels, setLevels] = useState<CleanupThinking[]>([]);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    setLevels([]);
    setError("");
    const timer = setTimeout(() => {
      void cleanupThinkingLevels(provider, model.trim())
        .then(values => { if (active) setLevels(values); })
        .catch(err => { if (active) setError(String(err)); });
    }, 120);
    return () => { active = false; clearTimeout(timer); };
  }, [provider, model, revision]);
  const hint = !levels.length ? "The model uses its provider’s default."
    : "Higher effort can make rewrites slower.";
  return <ThinkingSelect label="Thinking level" saved={saved} levels={levels} onSave={onSave} hint={error || hint} />;
}
