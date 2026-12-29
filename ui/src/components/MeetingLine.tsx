import { useState } from "react";
import { Edit3 } from "lucide-react";
import type { MeetingSpeakerSegment, MeetingUpdatePatch } from "../lib/ipc";
import { formatDurationSec } from "../lib/format";

/** One line of a finished meeting. Its words and speaker can be corrected. */
export function MeetingLine({
  line,
  readOnly,
  speakers,
  onRenameSpeaker,
  onSave,
}: {
  line: MeetingSpeakerSegment;
  readOnly?: boolean;
  speakers: string[];
  onRenameSpeaker: (name: string) => void;
  /** Resolves to whether the change was saved. */
  onSave: (edit: NonNullable<MeetingUpdatePatch["editLine"]>) => Promise<boolean>;
}) {
  const [draft, setDraft] = useState<{ text: string; speaker: string } | null>(null);

  const save = async () => {
    if (!draft) return;
    const text = draft.text.trim();
    const speaker = draft.speaker.trim();
    const edit = {
      id: line.id,
      ...(text !== line.text ? { text } : {}),
      ...(speaker && speaker !== line.speaker ? { speaker } : {}),
    };
    const unchanged = !("text" in edit) && !("speaker" in edit);
    if (unchanged || (await onSave(edit))) setDraft(null);
  };

  return (
    <div className="ow-mtg-segment">
      <div className="ow-mtg-segment-head">
        {readOnly ? <strong>{line.speaker}</strong> : <button
          type="button"
          className="ow-mtg-speaker-btn"
          style={{ color: line.speakerColor || "var(--ow-accent-soft)" }}
          title="Rename this speaker across the meeting"
          onClick={() => onRenameSpeaker(line.speaker)}
        >
          <span>{line.speaker}</span>
          <Edit3 size={11} style={{ opacity: 0.7 }} />
        </button>}
        <span className="ow-mono ow-muted">{formatDurationSec(line.startSec)}</span>
        {!readOnly && !draft && (
          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--sm"
            onClick={() => setDraft({ text: line.text, speaker: line.speaker })}
          >
            Edit
          </button>
        )}
      </div>
      {draft ? (
        <div style={{ display: "flex", flexDirection: "column", gap: "6px" }}>
          <input
            className="ow-input"
            aria-label="Who said it"
            list={`speakers-${line.id}`}
            value={draft.speaker}
            onChange={(e) => setDraft({ ...draft, speaker: e.target.value })}
          />
          <datalist id={`speakers-${line.id}`}>
            {speakers.map((s) => (
              <option key={s} value={s} />
            ))}
          </datalist>
          <textarea
            className="ow-textarea"
            aria-label="What was said"
            rows={3}
            value={draft.text}
            onChange={(e) => setDraft({ ...draft, text: e.target.value })}
          />
          <div className="ow-row" style={{ gap: "8px", justifyContent: "flex-end" }}>
            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--sm"
              onClick={() => setDraft(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              disabled={!draft.text.trim()}
              onClick={() => void save()}
            >
              Save
            </button>
          </div>
        </div>
      ) : (
        <div className="ow-selectable" style={{ fontSize: "0.9rem" }}>
          {line.text}
        </div>
      )}
    </div>
  );
}
