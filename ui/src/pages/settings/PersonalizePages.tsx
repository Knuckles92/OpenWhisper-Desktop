import { useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  AppWindow,
  BookOpen,
  ChevronLeft,
  Copy,
  Edit3,
  FileCode,
  ListChecks,
  Palette,
  Plus,
  Sparkles,
  Star,
  Trash2,
  Wand2,
} from "lucide-react";
import {
  Badge,
  EmptyState,
  HotkeyCaptureInput,
  Modal,
  SegmentedControl,
  SettingTile,
  Switch,
} from "../../components";
import {
  DEFAULT_SETTINGS,
  deleteAppStyle,
  deleteCleanupProfile,
  deleteCleanupRule,
  deleteDictionaryEntry,
  deleteSnippetEntry,
  deleteTransform,
  dictionarySpellingRules,
  getAppBreakdownStats,
  keepDictionaryCorrections,
  listAppStyles,
  listCleanupProfiles,
  listCleanupRules,
  listDictionary,
  listSnippets,
  snippetHints,
  type SnippetHints,
  listTransforms,
  saveCleanupProfile,
  saveTransform,
  selectCleanupProfile,
  STANDARD_CLEANUP,
  setDictionaryStarred,
  undoDictionaryCorrection,
  type StyleToneChoice,
  upsertAppStyle,
  upsertCleanupRule,
  upsertDictionaryEntry,
  upsertSnippetEntry,
  type AppStyleRule,
  type CleanupProfile,
  type CleanupProfileLibrary,
  type CleanupRule,
  type DictionaryEntry,
  type SnippetEntry,
  type TextTransform,
} from "../../lib/ipc";
import type { SettingsSharedContext } from "./destinations";
import { ProfileAppearance, ProfileLibrary, ProfileTargets, ProfileTrial } from "./ProfileFields";
import { useKept } from "../../lib/useKept";
import { RuleComposer } from "./RuleComposer";
import {
  blankProfile, dirtyProfile, duplicateProfile, openProfile, PROFILE_APPS, PROFILE_IDEAS, profileToSave,
  refreshProfile, type ProfileEditor,
} from "./profileEditor";

// ---------------------------------------------------------------------------
// 6. Dictionary (`dictionary`)
// ---------------------------------------------------------------------------

function supportsCursorText(ctx: SettingsSharedContext) {
  return /^win/i.test(ctx.diagnostics?.platform || navigator.platform);
}

export function DictionaryPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onNavigate, onNotify } = ctx;
  const [entries, setEntries, entriesKnown] = useKept<DictionaryEntry[]>("dictionary", []);
  const [spellings, setSpellings] = useState(0);
  const [moving, setMoving] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [word, setWord] = useState("");
  const [soundsLike, setSoundsLike] = useState("");
  const [notes, setNotes] = useState("");
  const [search, setSearch] = useState("");
  const query = search.trim().toLowerCase();
  const fresh = entries.filter(entry => entry.learned && entry.new).length;
  const matches = entries.filter((item) =>
    [item.phrase, item.replacement, item.notes].some((s) => s?.toLowerCase().includes(query))
  );
  const supportsHints = ctx.runtime?.recognitionHints !== false;
  const canLearn = supportsCursorText(ctx) && ctx.core.app_context_enabled && ctx.core.app_context_read_text;

  const reload = async () => {
    try {
      setEntries(await listDictionary());
      setSpellings(await dictionarySpellingRules(false));
    } catch (err) {
      onNotify("error", `Could not load dictionary: ${String(err)}`);
    }
  };

  useEffect(() => {
    void reload();
  }, []);

  const handleSave = async () => {
    const cleanWord = word.trim();
    if (!cleanWord) return;
    const phrase = soundsLike.trim() || cleanWord.toLowerCase();
    try {
      await upsertDictionaryEntry({
        id: editingId ?? undefined,
        phrase,
        replacement: cleanWord,
        caseSensitive: false,
        notes: notes.trim() || undefined,
      });
      setEditingId(null);
      setWord("");
      setSoundsLike("");
      setNotes("");
      await reload();
      onNotify("success", editingId ? "Updated dictionary word" : "Added dictionary word");
    } catch (err) {
      onNotify("error", `Failed to save word: ${String(err)}`);
    }
  };

  return (
    <>
      {!settings.cleanupEnabled && (
        <div className="ow-sd-notice-tile">
          <div style={{ display: "flex", flexDirection: "column", gap: "3px" }}>
            <strong style={{ fontSize: "13px" }}>AI cleanup is currently turned off</strong>
            <span className="ow-muted" style={{ fontSize: "12px" }}>
              Your dictionary still applies deterministic replacements, and turning on AI cleanup
              unlocks context-aware spelling corrections.
            </span>
          </div>
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            onClick={() => onNavigate("cleanup")}
          >
            Open AI cleanup
          </button>
        </div>
      )}

      <SettingTile
        icon={<BookOpen size={17} className="ow-ic-blue" />}
        title={editingId ? "Edit a word" : "Add a word"}
        description="Ensure product names, teammates, and domain jargon always spell the way you expect."
      >
        <div className="ow-sd-grid-2">
          <label className="ow-field">
            <span className="ow-field__label">Word or name</span>
            <input
              className="ow-input"
              placeholder="e.g. NeMo-Speech.cpp"
              maxLength={64}
              value={word}
              onChange={(e) => setWord(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void handleSave();
              }}
            />
          </label>
          <label className="ow-field">
            <span className="ow-field__label">Sounds like (optional)</span>
            <input
              className="ow-input"
              placeholder="e.g. nemo speech, need more speech"
              value={soundsLike}
              onChange={(e) => setSoundsLike(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void handleSave();
              }}
            />
          </label>
        </div>
        <div className="ow-row ow-row--between ow-row--wrap" style={{ marginTop: "6px" }}>
          <input
            className="ow-input"
            style={{ flex: "1 1 220px" }}
            placeholder="Optional note (e.g. Product name)"
            value={notes}
            onChange={(e) => setNotes(e.target.value)}
          />
          <div className="ow-row" style={{ gap: "6px" }}>
            {editingId && (
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => {
                  setEditingId(null);
                  setWord("");
                  setSoundsLike("");
                  setNotes("");
                }}
              >
                Cancel
              </button>
            )}
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              disabled={!word.trim() || (!editingId && entries.length >= 500 &&
                !entries.some(entry => entry.replacement.toLowerCase() === word.trim().toLowerCase()))}
              onClick={() => void handleSave()}
            >
              <Plus size={13} />
              {editingId ? "Save" : "Add"}
            </button>
          </div>
        </div>
      </SettingTile>

      {fresh > 0 && <SettingTile
        icon={<BookOpen size={17} className="ow-ic-green" />}
        title="New from your corrections"
        description={`${fresh} new ${fresh === 1 ? "word" : "words"}. Undo any you don’t want.`}
      >
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
          title="Keep every new word and clear the New badges"
          onClick={async () => {
            try {
              await keepDictionaryCorrections();
              await reload();
            } catch (err) {
              onNotify("error", `Could not keep these words: ${String(err)}`);
            }
          }}>Keep all</button>
      </SettingTile>}

      {spellings > 0 && <SettingTile
        icon={<BookOpen size={17} className="ow-ic-blue" />}
        title="Spellings in Learned rules"
        description={spellings === 1
          ? "One rule only teaches a spelling. Move it here to use it in your dictionary."
          : `${spellings} rules only teach spellings. Move them here to use them in your dictionary.`}
      >
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
          disabled={moving || !!editingId} onClick={async () => {
            setMoving(true);
            try {
              const count = await dictionarySpellingRules(true);
              await reload();
              onNotify("success", `Moved ${count} spelling ${count === 1 ? "rule" : "rules"} to Dictionary`);
            } catch (err) {
              onNotify("error", String(err));
            } finally { setMoving(false); }
          }}>Move to dictionary</button>
        {(!supportsHints || !ctx.core.dictionary_steer_recognition) &&
          <span className="ow-muted">Without speech hints, words with no Sounds like spelling need AI cleanup.</span>}
      </SettingTile>}

      <SettingTile
        icon={<BookOpen size={17} className="ow-ic-slate" />}
        title="Your words"
        description="Star words to prioritize them in speech and cleanup hints."
        trailing={
          <Badge size="sm" tone="neutral">
            {entriesKnown ? entries.length : "…"} / 500
          </Badge>
        }
        fullWidthBody
      >
        {(entries.length >= 9 || search) && (
          <input type="search" className="ow-input" placeholder="Find a word or spelling"
            value={search} onChange={(e) => setSearch(e.target.value)} />
        )}
        {!entriesKnown ? null : entries.length === 0 ? (
          <EmptyState
            icon={<BookOpen size={20} />}
            title="No words yet"
            hint="Add names, acronyms, and jargon you dictate frequently."
          />
        ) : (
          <div className="ow-list">
            {!matches.length && <span className="ow-muted">No matching words</span>}
            {matches.map((entry) => (
              <div key={entry.id} className="ow-sd-word ow-sd-subcard">
                <div className="ow-row ow-row--wrap" style={{ gap: "8px" }}>
                  <strong style={{ color: "var(--ow-text-heading)", fontSize: "13px" }}>
                    {entry.replacement}
                  </strong>
                  {entry.phrase.toLowerCase() !== entry.replacement.toLowerCase() && (
                    <span className="ow-sd-word__variants ow-muted">{entry.phrase}</span>
                  )}
                  {entry.learned && <Badge size="sm" tone="neutral">Learned</Badge>}
                  {entry.new && <Badge size="sm" tone="purple">New</Badge>}
                  {entry.protected && <Badge size="sm" tone="neutral">Protected</Badge>}
                  {entry.notes && (
                    <span className="ow-muted" style={{ fontSize: "12px" }}>
                      ({entry.notes})
                    </span>
                  )}
                </div>
                <div className="ow-row" style={{ gap: "4px" }}>
                  <button
                    type="button"
                    className="ow-btn ow-btn--ghost ow-btn--icon"
                    aria-label={"Prioritize " + entry.replacement}
                    aria-pressed={entry.starred}
                    title="Give this word priority in speech and cleanup hints"
                    onClick={async () => {
                      try {
                        await setDictionaryStarred(entry.id, !entry.starred);
                        await reload();
                      } catch (err) {
                        onNotify("error", "Could not update priority. " + String(err));
                      }
                    }}
                  >
                    <Star size={14} fill={entry.starred ? "currentColor" : "none"} />
                  </button>
                  <button
                    type="button"
                    className="ow-btn ow-btn--ghost ow-btn--icon"
                    aria-label={`Edit ${entry.replacement}`}
                    onClick={() => {
                      setEditingId(entry.id);
                      setWord(entry.replacement);
                      setSoundsLike(entry.phrase === entry.replacement.toLowerCase() ? "" : entry.phrase);
                      setNotes(entry.notes ?? "");
                    }}
                  >
                    <Edit3 size={13} />
                  </button>
                  <button
                    type="button"
                    className={entry.new ? "ow-btn ow-btn--ghost ow-btn--sm" : "ow-btn ow-btn--ghost ow-btn--icon"}
                    aria-label={`${entry.new ? "Undo" : "Delete"} ${entry.replacement}`}
                    title={entry.new ? "Forget this learned word" : "Remove this word from your dictionary"}
                    onClick={async () => {
                      try {
                        const removed = entry.new
                          ? await undoDictionaryCorrection(entry.id)
                          : await deleteDictionaryEntry(entry.id);
                        await reload();
                        if (removed && editingId === entry.id) {
                          setEditingId(null);
                          setWord("");
                          setSoundsLike("");
                          setNotes("");
                        }
                        onNotify("info", removed
                          ? `${entry.new ? "Forgot" : "Removed"} "${entry.replacement}"`
                          : "This word has already changed. Review the updated dictionary.");
                      } catch (err) {
                        onNotify("error", `Failed to remove word: ${String(err)}`);
                      }
                    }}
                  >
                    {entry.new ? "Undo" : <Trash2 size={13} />}
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </SettingTile>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">How your dictionary is used</h3>
        <SettingTile
          icon={<Sparkles size={17} className="ow-ic-purple" />}
          title="Steer the speech model"
          description={supportsHints
            ? "Send up to 50 words to the active speech model, starred words first."
            : "This engine applies spellings after transcription. Choose a compatible engine to send vocabulary hints."}
          checked={ctx.core.dictionary_steer_recognition}
          disabled={!supportsHints}
          onCheckedChange={(value) => void ctx.onPatchCore({ dictionary_steer_recognition: value })}
        />
        <SettingTile
          icon={<BookOpen size={17} className="ow-ic-green" />}
          title="Learn from my corrections"
          description={canLearn
            ? "Check the text after pasting. Learn names you correct twice in the same session."
            : "Requires cursor text access in Apps & styles on Windows."}
          checked={ctx.core.dictionary_learn_enabled && canLearn}
          disabled={!canLearn}
          onCheckedChange={(value) => void ctx.onPatchCore({ dictionary_learn_enabled: value })}
        />
        {!canLearn && <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
          onClick={() => onNavigate("styles")}>Open Apps & styles</button>}
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 7. Snippets (`snippets`)
// ---------------------------------------------------------------------------

export function SnippetsPage({ ctx, leave }: {
  ctx: SettingsSharedContext;
  leave?: React.MutableRefObject<null | ((next: () => void) => void)>;
}) {
  const { onNotify } = ctx;
  const [snippets, setSnippets, snippetsKnown] = useKept<SnippetEntry[]>("snippets", []);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [trigger, setTrigger] = useState("");
  const [category, setCategory] = useState("General");
  const [expansion, setExpansion] = useState("");
  const editor = useRef<HTMLTextAreaElement>(null);
  const triggerInput = useRef<HTMLInputElement>(null);
  const pendingCursor = useRef<number | null>(null);
  useLayoutEffect(() => {
    const position = pendingCursor.current;
    if (position == null) return;
    pendingCursor.current = null;
    editor.current?.focus();
    editor.current?.setSelectionRange(position, position);
  }, [expansion]);
  const [allowClipboard, setAllowClipboard] = useState(false);
  const [formatted, setFormatted] = useState(false);
  const [enabled, setEnabled] = useState(true);
  const [hints, setHints] = useState<SnippetHints | null>(null);
  const [busy, setBusy] = useState(false);
  const [prompt, setPrompt] = useState<{ proceed: () => void; reason: string } | null>(null);
  const current = snippets.find(row => row.id === selectedId);
  const dirty = trigger.trim() !== (current?.trigger ?? "") || expansion !== (current?.expansion ?? "")
    || (category.trim() || "General") !== (current?.category ?? "General")
    || enabled !== (current?.enabled ?? true) || formatted !== (current?.formatted ?? false)
    || allowClipboard !== (current?.allowClipboard ?? false);

  useEffect(() => {
    let active = true;
    setHints(null);
    const timer = setTimeout(() => {
      void snippetHints({id: selectedId ?? "", trigger, text: expansion, formatted})
        .then(value => { if (active) setHints(value); })
        .catch(() => { /* The save command still validates the whole draft. */ });
    }, 120);
    return () => { active = false; clearTimeout(timer); };
  }, [selectedId, trigger, expansion, formatted, snippets]);

  const reload = async () => {
    try {
      const list = await listSnippets();
      setSnippets(list);
      if (list.length > 0 && !selectedId) {
        selectItem(list[0]);
      }
    } catch (err) {
      onNotify("error", `Could not load snippets: ${String(err)}`);
    }
  };

  useEffect(() => {
    void reload();
  }, []);

  const selectItem = (item: SnippetEntry) => {
    setSelectedId(item.id);
    setTrigger(item.trigger);
    setCategory(item.category);
    setExpansion(item.expansion);
    setEnabled(item.enabled);
    setFormatted(item.formatted);
    setAllowClipboard(item.allowClipboard);
  };

  const startNew = () => {
    setSelectedId(null);
    setTrigger("");
    setCategory("General");
    setExpansion("");
    setEnabled(true);
    setFormatted(false);
    setAllowClipboard(false);
    triggerInput.current?.focus();
  };

  const duplicate = () => {
    const triggers = new Set(snippets.map((item) => item.trigger.trim().toLowerCase()));
    const base = trigger.trim().slice(0, 56).trimEnd();
    let index = 2;
    while (triggers.has((base + " " + index).toLowerCase())) index++;
    setSelectedId(null);
    setTrigger(base + " " + index);
    setAllowClipboard(false);
    triggerInput.current?.focus();
  };

  const insertVariable = (name: string) => {
    const input = editor.current;
    if (!input || !name) return;
    const start = input.selectionStart;
    const token = "{{" + name + "}}";
    const value = input.value.slice(0, start) + token + input.value.slice(input.selectionEnd);
    if (value.length > 10000) {
      onNotify("error", "A snippet can contain up to 10,000 characters.");
      return;
    }
    const next = start + token.length;
    if (value === input.value) {
      input.focus();
      input.setSelectionRange(next, next);
      return;
    }
    pendingCursor.current = next;
    setExpansion(value);
  };

  const handleSave = async (next?: () => void) => {
    if (busy || prompt) return;
    if (next && !dirty) { next(); return; }
    setBusy(true);
    try {
      if (!trigger.trim() || !expansion.trim()) throw new Error("Enter both a trigger and text.");
      const saved = await upsertSnippetEntry({
        id: selectedId ?? undefined,
        trigger: trigger.trim(),
        category: category.trim() || "General",
        expansion,
        allowClipboard: allowClipboard && expansion.includes("{{clipboard}}"),
        formatted,
        enabled,
      });
      const list = await listSnippets();
      setSnippets(list);
      selectItem(saved);
      if (next) next();
      else onNotify("success", selectedId ? "Snippet updated" : "Snippet added");
    } catch (err) {
      if (next) setPrompt({ proceed: next, reason: String(err) });
      else onNotify("error", `Could not save snippet: ${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  useLayoutEffect(() => {
    if (!leave) return;
    leave.current = next => { void handleSave(next); };
    return () => { leave.current = null; };
  });

  return (
    <>
      <SettingTile
        icon={<FileCode size={17} className="ow-ic-green" />}
        title="Expand snippets as you dictate"
        description="Say a trigger alone or mid-sentence to insert saved text during live dictation. Uploaded files keep the spoken words."
        checked={ctx.core.snippets_enabled}
        onCheckedChange={(value) => void ctx.onPatchCore({ snippets_enabled: value })}
      />

      <SettingTile
        icon={<FileCode size={17} className="ow-ic-blue" />}
        title="Your snippets"
        description="Pick a snippet to edit, or create a new voice trigger."
        trailing={<Badge size="sm">{snippetsKnown ? snippets.length : "…"} / 200</Badge>}
        fullWidthBody
      >
        <div className="ow-sd-master-detail" inert={busy || !!prompt}>
          <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
            <div className="ow-list" style={{ maxHeight: "260px", overflowY: "auto" }}>
              {snippets.map((s) => (
                <button
                  key={s.id}
                  type="button"
                  className={`ow-sd-downloads-rail__btn ${
                    selectedId === s.id ? "ow-sd-downloads-rail__btn--active" : ""
                  }`}
                  onClick={() => { if (s.id !== selectedId) void handleSave(() => selectItem(s)); }}
                >
                  <div style={{ minWidth: 0, overflow: "hidden" }}>
                    <div
                      style={{
                        fontWeight: 600,
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {s.trigger}
                    </div>
                    <div className="ow-muted" style={{ fontSize: "11px" }}>
                      {s.category} · {s.enabled ? "On" : "Off"}
                    </div>
                  </div>
                </button>
              ))}
            </div>
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              onClick={() => void handleSave(startNew)}
              disabled={snippets.length >= 200}
            >
              <Plus size={13} />
              New snippet
            </button>
            {selectedId && (
              <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                disabled={snippets.length >= 200 || !trigger.trim()} onClick={() => void handleSave(duplicate)}>
                <Copy size={13} /> Duplicate
              </button>
            )}
          </div>

          <div className="ow-sd-subcard" style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
            <div className="ow-sd-grid-2">
              <label className="ow-field">
                <span className="ow-field__label">Spoken trigger</span>
                <input
                  className="ow-input"
                  placeholder="e.g. my calendar link"
                  ref={triggerInput}
                  maxLength={60}
                  value={trigger}
                  onChange={(e) => setTrigger(e.target.value)}
                />
              </label>
              <label className="ow-field">
                <span className="ow-field__label">Category</span>
                <input
                  className="ow-input"
                  placeholder="e.g. Scheduling"
                  value={category}
                  onChange={(e) => setCategory(e.target.value)}
                />
              </label>
            </div>
            {hints?.note && <span className="ow-muted" role="status"
              style={hints.duplicate ? {color:"var(--ow-danger-text)"} : undefined}>{hints.note}</span>}
            <div className="ow-field">
              <div className="ow-row ow-row--between ow-row--wrap">
                <label htmlFor="snippet-content" className="ow-field__label">Text to insert</label>
                <select className="ow-select ow-sd-variable-picker" value="" aria-label="Insert variable"
                  onChange={(event) => insertVariable(event.target.value)}>
                  <option value="" disabled>Insert variable</option>
                  <option value="date">Today's date</option>
                  <option value="time">Current time</option>
                  <option value="datetime">Date and time</option>
                  <option value="weekday">Day of the week</option>
                  <option value="tomorrow">Tomorrow's date</option>
                  <option value="app_name">Focused app or site</option>
                  <option value="clipboard">Clipboard text</option>
                  {snippets.filter((s) => s.id !== selectedId && s.enabled && !s.expansion.includes("{{"))
                    .map((s) => <option key={s.id} value={"snippet:" + s.trigger}>{s.trigger}</option>)}
                </select>
              </div>
              <textarea
                id="snippet-content"
                ref={editor}
                className="ow-textarea"
                style={{ minHeight: "110px" }}
                placeholder="Text inserted when you speak the trigger…"
                maxLength={10000}
                value={expansion}
                onChange={(e) => {
                  setExpansion(e.target.value);
                  if (!e.target.value.includes("{{clipboard}}")) setAllowClipboard(false);
                }}
              />
            </div>
            {expansion.includes("{{clipboard}}") && (
              <SettingTile title="Allow clipboard text in this snippet"
                description="Only for personal dictation. Inserted text can appear in history, connected tools and backups. Leave off to keep the placeholder."
                checked={allowClipboard} onCheckedChange={setAllowClipboard} />
            )}
            <label className="ow-row" style={{ gap: "8px", fontSize: "13px" }}>
              <Switch checked={formatted} onChange={setFormatted} label="Paste with formatting" />
              <span>Paste with formatting</span>
            </label>
            {formatted && <span className="ow-muted">Use Markdown for bold, italics, lists and links. Plain text apps receive the text without markup.</span>}
            <span className="ow-muted" role="status">
              {!trigger.trim() ? "Say the trigger on its own or inside a sentence."
                : !expansion.trim() ? `Add the text to insert when you say “${trigger.trim()}”.`
                : expansion.includes("{{") ? `Say “${trigger.trim()}” to fill in variables when you dictate.`
                : hints && `Say “${trigger.trim()}” to insert ${hints.characters.toLocaleString()} ${hints.characters === 1 ? "character" : "characters"}${formatted ? " with formatting" : ""}.`}
            </span>
            <div className="ow-row ow-row--between ow-row--wrap">
              <label className="ow-row" style={{ gap: "8px", fontSize: "13px", cursor: "pointer" }}>
                <Switch checked={enabled} onChange={setEnabled} label="Snippet enabled" />
                <span>Enabled</span>
              </label>
              <div className="ow-row" style={{ gap: "6px" }}>
                {selectedId && (
                  <button
                    type="button"
                    className="ow-btn ow-btn--danger-outline ow-btn--sm"
                    onClick={async () => {
                      try {
                        await deleteSnippetEntry(selectedId);
                        const list = await listSnippets();
                        setSnippets(list);
                        if (list[0]) selectItem(list[0]);
                        else startNew();
                        onNotify("info", "Snippet deleted");
                      } catch (err) {
                        onNotify("error", `Failed to delete snippet: ${String(err)}`);
                      }
                    }}
                  >
                    <Trash2 size={13} />
                    Delete
                  </button>
                )}
                <button
                  type="button"
                  className="ow-btn ow-btn--primary ow-btn--sm"
                  disabled={!trigger.trim() || !expansion.trim() || !!hints?.duplicate || busy}
                  onClick={() => void handleSave()}
                >
                  Save snippet
                </button>
              </div>
            </div>
          </div>
        </div>
      </SettingTile>
      <Modal open={!!prompt} title="Unsaved snippet" onClose={() => setPrompt(null)}
        footer={<>
          <button type="button" className="ow-btn ow-btn--neutral" autoFocus onClick={() => setPrompt(null)}>Keep editing</button>
          <button type="button" className="ow-btn ow-btn--danger" onClick={() => {
            const proceed = prompt?.proceed;
            setPrompt(null);
            proceed?.();
          }}>Discard changes</button>
        </>}>
        <p>{prompt?.reason}</p>
        <p>Discard this draft and continue?</p>
      </Modal>
    </>
  );
}

// ---------------------------------------------------------------------------
// 8. Apps & Styles (`styles`)
// ---------------------------------------------------------------------------


const STYLE_EXAMPLES: Record<string, Record<StyleToneChoice, string>> = {
  email: {
    formal: "Hi Alex, thank you for sending over the draft. I will review it before Thursday.",
    casual: "Hey Alex, thanks for sending the draft — I'll look it over before Thursday.",
    very_casual: "thanks for the draft! will check it out before thursday",
  },
  work: {
    formal: "The build pipeline passed all checks and is ready for review.",
    casual: "Build is green and ready for review whenever you have a minute.",
    very_casual: "build's green, ready for review",
  },
  personal: {
    formal: "Are you still available to meet for dinner at seven this evening?",
    casual: "Still on for dinner at 7 tonight?",
    very_casual: "still down for dinner at 7?",
  },
  other: {
    formal: "Complete the migration verification before tagging the release.",
    casual: "Finish checking the migration before we tag the release.",
    very_casual: "check migration before tagging release",
  },
};

export function StylesPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onNavigate, onNotify } = ctx;
  const [styles, setStyles] = useKept<AppStyleRule[]>("app_styles", []);
  const { core, onPatchCore } = ctx;
  const appAware = core.app_context_enabled;
  const neverReadApps = core.app_context_excluded_apps;
  const [newNeverApp, setNewNeverApp] = useState("");
  const canRead = supportsCursorText(ctx);
  const agent = /^installed[-_]agent$/i.test(settings.cleanupProvider);
  const canStyle = appAware && settings.cleanupEnabled && !agent;
  const addExclusion = () => {
    const app = newNeverApp.trim();
    if (!app || neverReadApps.length >= 100 || neverReadApps.some((name) => name.toLowerCase() === app.toLowerCase())) return;
    void onPatchCore({ app_context_excluded_apps: [...neverReadApps, app] });
    setNewNeverApp("");
  };

  const [newAppName, setNewAppName] = useState("");
  const [newAppCategory, setNewAppCategory] = useState<AppStyleRule["category"]>("work");
  const [newAppTone, setNewAppTone] = useState<AppStyleRule["tone"]>("inherit");
  const [newAppInstruction, setNewAppInstruction] = useState("");
  const [usedApps, setUsedApps] = useState<string[]>([]);
  const choices = [...new Set([...usedApps, ...PROFILE_APPS])];
  const existing = styles.find(rule => rule.appName.toLowerCase() === newAppName.trim().toLowerCase());
  const editRule = (rule: AppStyleRule) => {
    setNewAppName(rule.appName);
    setNewAppCategory(rule.category === "chat" ? "work" : rule.category === "general" ? "other" : rule.category);
    setNewAppTone(rule.tone === "professional" ? "formal" : rule.tone);
    setNewAppInstruction(rule.customInstruction);
    document.getElementById("app-style-name")?.focus();
  };

  useEffect(() => {
    if (!appAware) { setUsedApps([]); return; }
    let active = true;
    void getAppBreakdownStats().then(rows => {
      if (active) setUsedApps(rows.map(row => row.appName.trim()).filter(Boolean));
    }).catch(() => { /* The catalog works with or without local stats. */ });
    return () => { active = false; };
  }, [appAware]);

  const reload = async () => {
    try {
      setStyles(await listAppStyles());
    } catch (err) {
      onNotify("error", `Could not load app styles: ${String(err)}`);
    }
  };

  useEffect(() => {
    void reload();
  }, []);

  const handleAddOverride = async () => {
    if (!newAppName.trim()) return;
    try {
      await upsertAppStyle({
        appName: newAppName.trim(),
        category: newAppCategory,
        tone: newAppTone,
        customInstruction: newAppInstruction.trim(),
        enabled: existing?.enabled ?? true,
      });
      setNewAppName("");
      setNewAppInstruction("");
      await reload();
      onNotify("success", "App style rule saved");
    } catch (err) {
      onNotify("error", `Failed to add app style: ${String(err)}`);
    }
  };

  return (
    <>
      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">App awareness</h3>
        <div className="ow-sd-grid-2">
          <SettingTile
            icon={<AppWindow size={17} className="ow-ic-blue" />}
            title="Know which app I'm dictating into"
            description="Detect the focused window name so OpenWhisper can match writing tone per app."
            checked={appAware}
            onCheckedChange={(value) => void onPatchCore({ app_context_enabled: value })}
          />
          <SettingTile
            icon={<AppWindow size={17} className="ow-ic-amber" />}
            title="Read text near the cursor"
            description={canRead
              ? "Allow nearby text in built-in AI cleanup requests and local paste adjustments. Password fields and excluded apps are skipped."
              : "Cursor text is currently available on Windows only."}
            checked={appAware && canRead && core.app_context_read_text}
            disabled={!appAware || !canRead}
            onCheckedChange={(value) => void onPatchCore({ app_context_read_text: value })}
          />
        </div>

        <SettingTile
          icon={<AppWindow size={17} className="ow-ic-slate" />}
          title="Never read from"
          description={neverReadApps.length >= 100
            ? "All 100 exclusions are in use. Remove one before adding another."
            : "Skip cursor text and selection capture in these apps, even when enabled."}
        >
          <datalist id="style-app-choices">
            {choices.map(app => <option value={app} key={app} />)}
          </datalist>
          <div className="ow-row ow-row--wrap" style={{ gap: "6px" }}>
            {neverReadApps.map((app) => (
              <Badge key={app} size="sm" tone="neutral">
                <span className="ow-sd-exclusion" title={app}>{app}</span>
                <button
                  type="button"
                  style={{
                    border: "none",
                    background: "transparent",
                    color: "inherit",
                    cursor: "pointer",
                    marginLeft: "4px",
                  }}
                  onClick={() => void onPatchCore({ app_context_excluded_apps: neverReadApps.filter((a) => a !== app) })}
                  aria-label={`Remove ${app}`}
                >
                  ×
                </button>
              </Badge>
            ))}
          </div>
          <div className="ow-row" style={{ marginTop: "6px", gap: "8px" }}>
            <input
              className="ow-input"
              placeholder="App name (e.g. KeePassXC, Signal)"
              list="style-app-choices"
              maxLength={120}
              disabled={neverReadApps.length >= 100}
              onKeyDown={(e) => { if (e.key === "Enter") addExclusion(); }}
              value={newNeverApp}
              onChange={(e) => setNewNeverApp(e.target.value)}
            />
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              disabled={!newNeverApp.trim() || neverReadApps.length >= 100 || neverReadApps.some((name) => name.toLowerCase() === newNeverApp.trim().toLowerCase())}
              onClick={addExclusion}
            >
              Add
            </button>
          </div>
        </SettingTile>
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Styles</h3>
        {!settings.cleanupEnabled && (
          <div className="ow-sd-notice-tile">
            <span style={{ fontSize: "12.5px" }}>
              Turn on AI cleanup to automatically adapt writing styles per app.
            </span>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => onNavigate("cleanup")}
            >
              Open AI cleanup
            </button>
          </div>
        )}

        <SettingTile
          icon={<Palette size={17} className="ow-ic-purple" />}
          title="Match tone to each app"
          description={agent
            ? "Installed agents receive no app details. Select a built-in cleanup provider to use app styles."
            : "Automatically shift between formal email prose and casual chat replies."}
          checked={core.app_styles_enabled}
          disabled={!canStyle}
          onCheckedChange={(value) => void onPatchCore({ app_styles_enabled: value })}
        />

        <div className="ow-sd-grid-2">
          {(
            [
              { key: "email", label: "Email" },
              { key: "work", label: "Work messages" },
              { key: "personal", label: "Personal messages" },
              { key: "other", label: "Other" },
            ] as const
          ).map((cat) => {
            const chosen = core.app_style_tones?.[cat.key];
            const tone = chosen === "casual" || chosen === "very_casual" ? chosen : "formal";
            const disabled = !canStyle || !core.app_styles_enabled;
            return (
              <SettingTile
                key={cat.key}
                icon={<Palette size={15} className="ow-ic-purple" />}
                title={cat.label}
                description={STYLE_EXAMPLES[cat.key][tone]}
              >
                <SegmentedControl<StyleToneChoice>
                  compact
                  fullWidth
                  value={tone}
                  onChange={(next) =>
                    void onPatchCore({ app_style_tones: { ...core.app_style_tones, [cat.key]: next } })
                  }
                  options={[
                    { value: "formal", label: "Formal", disabled },
                    { value: "casual", label: "Casual", disabled },
                    { value: "very_casual", label: "Very casual", disabled },
                  ]}
                />
              </SettingTile>
            );
          })}
        </div>

        <SettingTile
          icon={<AppWindow size={17} className="ow-ic-blue" />}
          title="Choose apps for each style"
          description="Choose a style for an app or website. Follow style uses that category’s tone. A recognized website takes priority over its browser."
          fullWidthBody
        >
          <div className="ow-list" style={{ marginBottom: "8px" }}>
            {styles.map((rule) => (
              <div key={rule.id} className="ow-row ow-row--between ow-row--wrap ow-sd-subcard">
                <div style={{ minWidth: 0, flex: "1 1 220px" }}>
                  <div className="ow-row" style={{ gap: "6px" }}>
                    <strong style={{ fontSize: "13px" }}>{rule.appName}</strong>
                    <Badge size="sm" tone="accent">
                      {rule.tone === "inherit" ? "Follow style" : rule.tone.replace("_", " ")}
                    </Badge>
                    <Badge size="sm" tone="neutral">
                      {rule.category === "chat" ? "work" : rule.category}
                    </Badge>
                  </div>
                  {rule.customInstruction && (
                    <div className="ow-muted" style={{ fontSize: "12px", marginTop: "2px" }}>
                      {rule.customInstruction}
                    </div>
                  )}
                </div>
                <div className="ow-row" style={{ gap: "6px" }}>
                  <Switch
                    checked={rule.enabled}
                    label={`Toggle ${rule.appName}`}
                    onChange={async (checked) => {
                      await upsertAppStyle({ ...rule, enabled: checked });
                      await reload();
                    }}
                  />
                  <button type="button" className="ow-btn ow-btn--ghost ow-btn--icon"
                    aria-label={`Edit style for ${rule.appName}`} onClick={() => editRule(rule)}>
                    <Edit3 size={13} />
                  </button>
                  <button
                    type="button"
                    className="ow-btn ow-btn--ghost ow-btn--icon"
                    aria-label={`Remove ${rule.appName}`}
                    onClick={async () => {
                      await deleteAppStyle(rule.id);
                      await reload();
                      onNotify("info", `Removed style for ${rule.appName}`);
                    }}
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
              </div>
            ))}
          </div>

          <div className="ow-sd-grid-2">
            <input
              className="ow-input"
              id="app-style-name"
              aria-label="App or website"
              list="style-app-choices"
              maxLength={80}
              placeholder="App or site (e.g. Linear, Slack, Gmail)"
              value={newAppName}
              onChange={(e) => setNewAppName(e.target.value)}
            />
            <div className="ow-row" style={{ gap: "6px" }}>
              <select
                className="ow-select"
                aria-label="Writing style"
                value={newAppCategory}
                onChange={(e) => setNewAppCategory(e.target.value as AppStyleRule["category"])}
              >
                <option value="work">Work messages</option>
                <option value="personal">Personal messages</option>
                <option value="email">Email</option>
                <option value="code">Code</option>
                <option value="docs">Docs</option>
                <option value="other">Other</option>
              </select>
              <select
                className="ow-select"
                aria-label="Tone for this app"
                value={newAppTone}
                onChange={(e) => setNewAppTone(e.target.value as AppStyleRule["tone"])}
              >
                <option value="inherit">Follow style</option>
                <option value="formal">Formal</option>
                <option value="casual">Casual</option>
                <option value="very_casual">Very casual</option>
                <option value="concise">Concise</option>
                <option value="technical">Technical</option>
                <option value="verbatim">Verbatim</option>
              </select>
            </div>
          </div>
          <div className="ow-row" style={{ marginTop: "6px", gap: "8px" }}>
            <input
              className="ow-input"
              placeholder="Optional instruction for this app…"
              value={newAppInstruction}
              onChange={(e) => setNewAppInstruction(e.target.value)}
            />
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              disabled={!newAppName.trim()}
              onClick={() => void handleAddOverride()}
            >
              <Plus size={13} />
              {existing ? "Update" : "Add"}
            </button>
          </div>
        </SettingTile>
      </div>
    </>
  );
}

// ---------------------------------------------------------------------------
// 9. Learned Rules (`cleanup_rules`)
// ---------------------------------------------------------------------------

export function CleanupRulesPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings, onNotify } = ctx;
  const [rules, setRules, rulesKnown] = useKept<CleanupRule[]>("cleanup_rules", []);
  const [addedId, setAddedId] = useState("");
  const [editingRule, setEditingRule] = useState<CleanupRule | null>(null);
  const [editName, setEditName] = useState("");
  const [editInstruction, setEditInstruction] = useState("");

  const reload = async () => {
    try {
      setRules(await listCleanupRules());
    } catch (err) {
      onNotify("error", `Could not load learned rules: ${String(err)}`);
    }
  };

  useEffect(() => {
    void reload();
  }, []);

  useEffect(() => {
    if (!addedId) return;
    const timer = setTimeout(() => setAddedId(""), 1800);
    return () => clearTimeout(timer);
  }, [addedId]);

  return (
    <>
      {!settings.cleanupEnabled && (
        <div className="ow-sd-notice-tile">
          <div style={{ display: "flex", flexDirection: "column", gap: "2px" }}>
            <strong style={{ fontSize: "13px" }}>AI cleanup is off</strong>
            <span className="ow-muted" style={{ fontSize: "12px" }}>
              Learned rules run whenever AI cleanup is turned on.
            </span>
          </div>
          <button
            type="button"
            className="ow-btn ow-btn--primary ow-btn--sm"
            onClick={() => void onUpdateSettings({ cleanupEnabled: true })}
          >
            Turn on ({settings.cleanupLevel})
          </button>
        </div>
      )}

      <RuleComposer ctx={ctx} rules={rules} onSaved={async id => {
        await reload();
        setAddedId(id);
        onNotify("success", "Learned rule added");
      }} />

      <SettingTile
        icon={<ListChecks size={17} className="ow-ic-slate" />}
        title="Your rules"
        description="Active instructions combined with your chosen cleanup level."
        trailing={
          <Badge size="sm" tone="neutral">
            {rulesKnown ? rules.length : "…"} / 50
          </Badge>
        }
        fullWidthBody
      >
        {!rulesKnown ? null : rules.length === 0 ? (
          <EmptyState
            icon={<ListChecks size={20} />}
            title="No rules yet"
            hint="Teach OpenWhisper your preferred formatting, spellings, and punctuation habits."
          />
        ) : (
          <div className="ow-list">
            {rules.map((rule) => (
              <div key={rule.id} className="ow-row ow-row--between ow-row--wrap ow-sd-subcard"
                style={{ transition: "box-shadow 650ms", boxShadow: addedId === rule.id ? "inset 0 0 0 2px var(--ow-accent)" : "none" }}>
                <div style={{ minWidth: 0, flex: "1 1 260px" }}>
                  <div className="ow-row" style={{ gap: "6px" }}>
                    <strong style={{ fontSize: "13px" }}>{rule.name}</strong>
                    <Badge size="sm" tone={rule.source === "learned" ? "purple" : "neutral"}>
                      {rule.source === "learned" ? "Learned" : "User"}
                    </Badge>
                  </div>
                  <div className="ow-muted" style={{ fontSize: "12px", marginTop: "2px" }}>
                    {rule.instruction}
                  </div>
                </div>
                <div className="ow-row" style={{ gap: "6px" }}>
                  <Switch
                    checked={rule.enabled}
                    label={`Toggle rule ${rule.name}`}
                    onChange={async (checked) => {
                      try { await upsertCleanupRule({ ...rule, enabled: checked }); }
                      catch (err) { onNotify("error", String(err)); }
                      await reload();
                    }}
                  />
                  <button
                    type="button"
                    className="ow-btn ow-btn--neutral ow-btn--sm"
                    onClick={() => {
                      setEditingRule(rule);
                      setEditName(rule.name);
                      setEditInstruction(rule.instruction);
                    }}
                  >
                    Edit rule
                  </button>
                  <button
                    type="button"
                    className="ow-btn ow-btn--ghost ow-btn--icon"
                    aria-label={`Delete rule ${rule.name}`}
                    onClick={async () => {
                      await deleteCleanupRule(rule.id);
                      await reload();
                      onNotify("info", "Learned rule deleted");
                    }}
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </SettingTile>

      <Modal
        open={Boolean(editingRule)}
        title="Edit learned rule"
        subtitle="Update the name or exact instruction for this cleanup rule."
        onClose={() => setEditingRule(null)}
        footer={
          <>
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              onClick={() => setEditingRule(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary"
              disabled={!editInstruction.trim()}
              onClick={async () => {
                if (!editingRule) return;
                try {
                  await upsertCleanupRule({
                    ...editingRule,
                    name: editName.trim() || editInstruction.trim().slice(0, 48),
                    instruction: editInstruction.trim(),
                  });
                } catch (err) { onNotify("error", String(err)); return; }
                setEditingRule(null);
                await reload();
                onNotify("success", "Saved rule");
              }}
            >
              Save rule
            </button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
          <label className="ow-field">
            <span className="ow-field__label">Rule title</span>
            <input
              className="ow-input"
              value={editName}
              onChange={(e) => setEditName(e.target.value)}
            />
          </label>
          <label className="ow-field">
            <span className="ow-field__label">Rule instruction</span>
            <textarea
              className="ow-textarea"
              style={{ minHeight: "120px" }}
              value={editInstruction}
              onChange={(e) => setEditInstruction(e.target.value)}
            />
          </label>
        </div>
      </Modal>
    </>
  );
}

// ---------------------------------------------------------------------------
// 10. Cleanup Profiles (`cleanup_profiles`)
// ---------------------------------------------------------------------------

type ProfilePrompt =
  | { kind: "delete"; profile: CleanupProfile }
  | { kind: "switch" | "discard"; proceed: () => void };

export function CleanupProfilesPage({ ctx, active, leave, startNew, initialId }: {
  ctx: SettingsSharedContext;
  active: boolean;
  leave: { current: null | ((next: () => void, closing: boolean) => void) };
  startNew?: boolean;
  initialId?: string;
}) {
  const { onNavigate, onNotify } = ctx;
  const [library, setLibrary] = useState<CleanupProfileLibrary>({ profiles: [], selectedId: "" });
  const [editor, setEditor] = useState<ProfileEditor | null>(null);
  const [prompt, setPrompt] = useState<ProfilePrompt | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const scroll = useRef<HTMLDivElement>(null);
  const tileOrigin = useRef<{ rect: DOMRect; color: string } | null>(null);
  const nameField = useRef<HTMLInputElement>(null);
  const instructions = useRef<HTMLTextAreaElement>(null);
  const request = useRef(0);
  const draft = editor?.draft;
  const dirty = !!editor && dirtyProfile(editor);
  const saved = library.profiles.find(p => p.id === draft?.id);
  const deleted = !!editor && !editor.isNew && !saved;
  const start = library.selectedId || (ctx.settings.cleanupEnabled ? STANDARD_CLEANUP.id : "");
  const chosen = library.profiles.find(p => p.id === start);
  const provider = ctx.settings.cleanupModel || ctx.settings.cleanupProvider || "your cleanup model";

  // Settings updates are also emitted for changes made from Hotkeys or Quick Record.
  useEffect(() => {
    if (!active && !loaded) return;
    const token = ++request.current;
    void listCleanupProfiles().then(next => {
      if (token !== request.current) return;
      setLibrary(next);
      if (loaded) {
        setEditor(current => refreshProfile(current, next));
      } else {
        setLoaded(true);
        const target = next.profiles.find(p => p.id === initialId);
        if (startNew) setEditor(openProfile(blankProfile(), "", true));
        else if (target) setEditor(openProfile(target, next.selectedId));
        else if (initialId) onNotify("error", "This profile is no longer available.");
      }
    }).catch(err => { if (token === request.current) onNotify("error", String(err)); });
    return () => { request.current++; };
  }, [active, loaded, initialId, startNew, ctx.settings, onNotify]);

  useLayoutEffect(() => {
    if (!active) return;
    if (scroll.current) scroll.current.scrollTop = 0;
    if (editor?.isNew) nameField.current?.select();

    const from = tileOrigin.current;
    tileOrigin.current = null;
    const hero = scroll.current?.querySelector<HTMLElement>(".ow-profile-editor > .ow-sd-home-card");
    if (!from || !hero || !hero.animate) return;
    const to = hero.getBoundingClientRect();
    if (!to.width || !to.height) return;
    // Animate just the card surface. Keep text at its final size as it fades in.
    const move = "translate(" + (from.rect.left - to.left) + "px, " + (from.rect.top - to.top)
      + "px) scale(" + from.rect.width / to.width + ", " + from.rect.height / to.height + ")";
    const grow = hero.animate([
      { transformOrigin: "top left", transform: move, backgroundColor: from.color },
      { transformOrigin: "top left", transform: "none" },
    ], { duration: 340, easing: "cubic-bezier(.2,.8,.3,1)" });
    const fades = [...hero.parentElement!.children, ...hero.children]
      .filter(el => el !== hero)
      .map(el => el.animate([{ opacity: 0 }, { opacity: 0, offset: 0.6 }, { opacity: 1 }], 340));
    return () => { grow.cancel(); fades.forEach(animation => animation.cancel()); };
  }, [active, draft?.id]);

  const edit = (next: ProfileEditor | null) => {
    setError("");
    setEditor(next);
  };
  const change = (next: CleanupProfile) => {
    if (editor) edit({ ...editor, draft: next });
  };
  const switchTo = (proceed: () => void) => {
    if (dirty) setPrompt({ kind: "switch", proceed });
    else proceed();
  };
  const duplicate = (source: CleanupProfile) => {
    const copy = duplicateProfile(source, library.profiles);
    edit(openProfile(copy, "", true, true));
  };
  const save = async (next?: () => void, mode?: "navigate" | "close") => {
    if (!editor || busy) return;
    setBusy(true);
    try {
      const profile = profileToSave(editor);
      // Only an explicit Save may recover a removed draft. A new identity keeps
      // retired shortcuts, automatic app rules and references retired.
      const recover = deleted && !mode;
      const submitted = recover ? { ...profile, id: crypto.randomUUID(), hotkey: "", targets: [] } : profile;
      const updated = await saveCleanupProfile(submitted,
        recover || editor.start === editor.savedStart ? undefined : editor.start,
        recover || editor.isNew ? undefined : editor.saved.hotkey);
      request.current++;
      setLibrary(updated);
      const stored = updated.profiles.find(p => p.id === submitted.id);
      edit(stored ? openProfile(stored, updated.selectedId) : null);
      if (!next) onNotify("success", 'Saved profile "' + profile.name + '"');
      next?.();
    } catch (err) {
      setError(String(err));
      if (scroll.current) scroll.current.scrollTop = 0;
      if (mode === "close" && next) {
        onNavigate("cleanup_profiles");
        setPrompt({ kind: "discard", proceed: next });
      } else if (mode === "navigate" && next) {
        // An invalid draft stays in this mounted page when navigating elsewhere.
        next();
      }
    } finally {
      setBusy(false);
    }
  };

  useLayoutEffect(() => {
    leave.current = (next, closing) => {
      if (busy || prompt) return;
      if (!dirty || (!active && !closing)) next();
      else void save(next, closing ? "close" : "navigate");
    };
    return () => { leave.current = null; };
  });

  const remove = async (profile: CleanupProfile) => {
    setBusy(true);
    try {
      const updated = await deleteCleanupProfile(profile.id);
      request.current++;
      setLibrary(updated);
      edit(null);
      onNotify("info", 'Deleted profile "' + profile.name + '"');
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setBusy(false);
    }
  };

  const chooseForStart = async (id: string) => {
    const resetId = id !== STANDARD_CLEANUP.id && ctx.settings.cleanupEnabled ? STANDARD_CLEANUP.id : "";
    setBusy(true);
    try {
      const updated = await selectCleanupProfile(start === id ? resetId : id);
      request.current++;
      setLibrary(updated);
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setBusy(false);
    }
  };

  if (!active) return null;
  const index = library.profiles.findIndex(p => p.id === draft?.id);
  return <>
    <div className="ow-sd-scroll" ref={scroll}>
    {!loaded ? <span role="status">Loading profiles…</span> :
      editor && draft ? (
        <div className="ow-profile-editor" key={draft.id} inert={busy || !!prompt}>
          <div className="ow-row ow-row--between ow-row--wrap">
            <button className="ow-studio-link" type="button" onClick={() => switchTo(() => edit(null))}>
              <ChevronLeft size={15} /> All profiles
            </button>
            <div className="ow-row ow-row--wrap">
              {saved && <>
                <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                  onClick={() => switchTo(() => duplicate(profileToSave(editor)))}>
                  <Copy size={13} /> Duplicate
                </button>
                <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
                  onClick={() => setPrompt({ kind: "delete", profile: saved })}>
                  <Trash2 size={13} /> Delete
                </button>
              </>}
              <button type="button" className="ow-btn ow-btn--primary ow-btn--sm"
                disabled={busy || (!editor.isNew && !dirty)} onClick={() => void save()}>
                {deleted ? "Save as new profile" : "Save profile"}
              </button>
            </div>
          </div>
          {error && <div role="alert">{error}</div>}
          {deleted && <div role="status">This profile was deleted elsewhere. Save a new copy to keep your edits without the old shortcut, apps or Start selection.</div>}
          <section className="ow-sd-home-card">
            <ProfileAppearance profile={draft} index={index < 0 ? library.profiles.length : index} change={change} />
            <label className="ow-field">
              <span className="ow-field__label">Name</span>
              <input ref={nameField} className="ow-input" maxLength={80} placeholder="e.g. Support ticket, Email"
                value={draft.name} onChange={e => change({ ...draft, name: e.target.value })} />
            </label>
            <label className="ow-field">
              <span className="ow-field__label">Output instructions</span>
              <textarea ref={instructions} className="ow-textarea" rows={5} value={draft.instructions}
                onChange={e => change({ ...draft, instructions: e.target.value })}
                placeholder="Describe the structure, tone and details you want in the finished text…" />
            </label>
            {editor.isNew && !draft.instructions.trim() && <div className="ow-row ow-row--wrap">
              <small className="ow-muted">Start from</small>
              {PROFILE_IDEAS.map(idea => <button key={idea.name} type="button" title={idea.instructions}
                className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => {
                  change({ ...draft, name: draft.name.trim() || idea.name, instructions: idea.instructions });
                  instructions.current?.focus();
                }}>{idea.name}</button>)}
            </div>}
            <label className="ow-row">
              <Switch checked={draft.use_learned_rules} onChange={v => change({ ...draft, use_learned_rules: v })}
                label="Also apply my learned rules" />
              Also apply my learned rules
            </label>
          </section>
          <div className="ow-profile-panels">
            <section className="ow-sd-home-card">
              <strong>When to use it</strong>
              <HotkeyCaptureInput bindingId={draft.id} label="Recording shortcut (optional)"
                value={draft.hotkey} onChange={next => change({ ...draft, hotkey: next })} />
              <small className="ow-muted">Works in any app. Press once to record, again to stop.</small>
              <ProfileTargets apps={draft.targets ?? []} typed={editor.app}
                change={(targets, app) => edit({ ...editor, draft: { ...draft, targets }, app })} />
              {!!profileToSave(editor).targets.length && (!ctx.settings.cleanupEnabled ?
                <small>Automatic profiles need <button type="button" className="ow-studio-link" onClick={() => onNavigate("cleanup")}>AI cleanup</button> turned on.</small>
                : !ctx.core.app_context_enabled ?
                  <small>Turn on <button type="button" className="ow-studio-link" onClick={() => onNavigate("styles")}>app awareness</button> to match apps.</small>
                  : chosen && <small>Start always uses {chosen.name}. Clear that choice to match apps automatically.</small>
              )}
              <label className="ow-row">
                <Switch checked={editor.start} label="For Start and the record shortcut"
                  onChange={value => edit({ ...editor, start: value })} />
                For Start and the record shortcut
              </label>
            </section>
            <section className="ow-sd-home-card">
              <ProfileTrial profile={draft} />
              <button type="button" className="ow-studio-link" onClick={() => onNavigate("cleanup")}>
                Choose cleanup model…
              </button>
            </section>
          </div>
        </div>
      ) : <div className="ow-profile-library-page" inert={busy || !!prompt}
        onClickCapture={event => {
          const tile = (event.target as Element).closest(".ow-stage-tile");
          tileOrigin.current = tile && !window.matchMedia("(prefers-reduced-motion: reduce)").matches
            ? { rect: tile.getBoundingClientRect(), color: getComputedStyle(tile).backgroundColor } : null;
        }}>
        <span className="ow-muted">Profiles use {provider} even when Start uses plain dictation.</span>
        <ProfileLibrary profiles={library.profiles} start={start}
          edit={p => p.id === STANDARD_CLEANUP.id ? onNavigate("cleanup") : edit(openProfile(p, library.selectedId))}
          create={idea => edit(openProfile({ ...blankProfile(), ...idea }, "", true))}
          duplicate={duplicate} remove={profile => setPrompt({ kind: "delete", profile })}
          choose={id => void chooseForStart(id)} />
      </div>
    }
    </div>
    {prompt && <Modal open title={prompt.kind === "delete" ? "Delete profile?" : "Unsaved profile"}
      onClose={() => setPrompt(null)}
      footer={<>
        <button type="button" autoFocus={prompt.kind !== "switch"} className="ow-btn ow-btn--neutral"
          onClick={() => setPrompt(null)}>Cancel</button>
        {prompt.kind === "delete" ?
          <button type="button" className="ow-btn ow-btn--danger"
            onClick={() => { setPrompt(null); void remove(prompt.profile); }}>Delete</button>
          : <button type="button" className="ow-btn ow-btn--neutral"
            onClick={() => { setPrompt(null); prompt.proceed(); }}>Discard</button>}
        {prompt.kind === "switch" && <button type="button" autoFocus className="ow-btn ow-btn--primary"
          onClick={() => { setPrompt(null); void save(prompt.proceed); }}>Save</button>}
      </>}>
      {prompt.kind === "delete" ? "Delete " + prompt.profile.name + " and its recording shortcut?"
        : prompt.kind === "discard" ? error + " Discard your changes to this profile?" : "Save your changes to this profile?"}
    </Modal>}
  </>;
}

// ---------------------------------------------------------------------------
// 11. Command Mode (`commands`)
// ---------------------------------------------------------------------------

export function CommandsPage({ ctx }: { ctx: SettingsSharedContext }) {
  const { settings, onUpdateSettings, core, onPatchCore, onNavigate, onNotify } = ctx;
  const [transforms, setTransforms] = useKept<TextTransform[]>("transforms", []);
  useEffect(() => {
    listTransforms()
      .then(setTransforms)
      .catch((err) => onNotify("error", `Could not load transforms: ${String(err)}`));
  }, [onNotify]);
  const saveTransformRow = async (row: TextTransform): Promise<boolean> => {
    try {
      setTransforms(await saveTransform(row));
      return true;
    } catch (err) {
      onNotify("error", String(err));
      return false;
    }
  };
  const [newName, setNewName] = useState("");
  const [newInstruction, setNewInstruction] = useState("");

  return (
    <>
      {!settings.cleanupEnabled && (
        <div className="ow-sd-notice-tile">
          <div style={{ display: "flex", flexDirection: "column", gap: "2px" }}>
            <strong style={{ fontSize: "13px" }}>Set up AI cleanup first</strong>
            <span className="ow-muted" style={{ fontSize: "12px" }}>
              Command Mode uses your configured AI cleanup model to rewrite selected text.
            </span>
          </div>
          <button
            type="button"
            className="ow-btn ow-btn--primary ow-btn--sm"
            onClick={() => onNavigate("cleanup")}
          >
            Open AI cleanup
          </button>
        </div>
      )}

      <div className="ow-sd-grid-2">
        <div className="ow-sd-hotkey-card">
          <HotkeyCaptureInput
            bindingId="commandModeHotkey"
            label="Command Mode"
            value={settings.commandModeHotkey}
            defaultValue={DEFAULT_SETTINGS.commandModeHotkey}
            otherHotkeys={[
              { label: "Record hotkey", value: settings.recordToggleHotkey },
              { label: "Meeting Mode", value: settings.meetingToggleHotkey },
              { label: "Walkthrough", value: settings.walkthroughHotkey },
            ]}
            onChange={(next) => {
              void onUpdateSettings({ commandModeHotkey: next });
              onNotify("success", `Command Mode shortcut set to ${next}`);
            }}
          />
          <span className="ow-muted" style={{ fontSize: "12px" }}>
            Select text in any app, press this shortcut, and speak how you want it rewritten.
          </span>
        </div>

        <SettingTile
          icon={<Wand2 size={17} className="ow-ic-purple" />}
          title="Write new text when nothing is selected"
          description="If no text is highlighted, Command Mode drafts fresh text straight at your cursor."
          checked={core.command_mode_insert_without_selection}
          onCheckedChange={(v) => void onPatchCore({ command_mode_insert_without_selection: v })}
        />
      </div>

      <div className="ow-sd-group">
        <h3 className="ow-sd-group__title">Transforms</h3>
        <SettingTile
          icon={<Sparkles size={17} className="ow-ic-purple" />}
          title="Saved rewrites"
          description="Give a transform a shortcut, select text in any app and press it."
          fullWidthBody
        >
          <div className="ow-list" style={{ marginBottom: "8px" }}>
            {transforms.map((tr) => (
              <div key={tr.id} className="ow-row ow-row--between ow-row--wrap ow-sd-subcard">
                <div style={{ minWidth: 0, flex: "1 1 240px" }}>
                  <strong style={{ fontSize: "13px" }}>{tr.name}</strong>
                  <div className="ow-muted" style={{ fontSize: "12px" }}>
                    {tr.instruction}
                  </div>
                </div>
                <HotkeyCaptureInput
                  bindingId={tr.id}
                  label={`Shortcut for ${tr.name}`}
                  value={tr.hotkey}
                  onChange={(next) => void saveTransformRow({ ...tr, hotkey: next })}
                />
                <button
                  type="button"
                  className="ow-btn ow-btn--ghost ow-btn--icon"
                  aria-label={`Delete ${tr.name}`}
                  onClick={() =>
                    void deleteTransform(tr.id)
                      .then(setTransforms)
                      .catch((err) => onNotify("error", String(err)))
                  }
                >
                  <Trash2 size={13} />
                </button>
              </div>
            ))}
          </div>

          <div className="ow-sd-grid-2">
            <input
              className="ow-input"
              placeholder="Transform name (e.g. Make formal)"
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
            />
            <div className="ow-row" style={{ gap: "6px" }}>
              <input
                className="ow-input"
                placeholder="Rewrite instruction…"
                value={newInstruction}
                onChange={(e) => setNewInstruction(e.target.value)}
              />
              <button
                type="button"
                className="ow-btn ow-btn--primary ow-btn--sm"
                disabled={!newName.trim() || !newInstruction.trim()}
                onClick={async () => {
                  const saved = await saveTransformRow({
                    id: crypto.randomUUID(),
                    name: newName.trim(),
                    instruction: newInstruction.trim(),
                    hotkey: "",
                  });
                  if (!saved) return;
                  setNewName("");
                  setNewInstruction("");
                  onNotify("success", "Saved transform added");
                }}
              >
                <Plus size={13} />
                Add
              </button>
            </div>
          </div>
        </SettingTile>
      </div>

      <SettingTile
        icon={<Sparkles size={17} className="ow-ic-blue" />}
        title="Profile shortcuts"
        description="Assign dedicated hotkeys to record directly into specific cleanup profiles."
        trailing={
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            onClick={() => onNavigate("cleanup_profiles")}
          >
            Open Profiles
          </button>
        }
      />
    </>
  );
}
