import { useEffect, useMemo, useRef, useState } from "react";
import {
  Copy,
  Download,
  ExternalLink,
  History,
  Mic,
  Pin,
  PinOff,
  Save,
  Sparkles,
  Square,
  StickyNote,
  Trash2,
  Undo2,
} from "lucide-react";
import { Badge, Card } from "../components";
import {
  getDictationState,
  isTauriRuntime,
  queryHistory,
  saveScratchpadToHistory,
  showWindow,
  startDictation,
  stopDictation,
  subscribeEvent,
  type DictationState,
} from "../lib/ipc";
import { SCRATCHPAD_STORAGE_KEY } from "../lib/storageKeys";
import "./pages.css";

export { SCRATCHPAD_STORAGE_KEY };
const SCRATCHPAD_PIN_STORAGE_KEY = "openwhisper.scratchpad.always_on_top.v1";

export interface ScratchpadViewProps {
  standalone?: boolean;
  onNotify?: (message: string) => void;
}

type ScratchpadTransformId =
  | "clean_fillers"
  | "bullet_list"
  | "concise"
  | "sentence_case";

function applyScratchpadTransform(
  input: string,
  kind: ScratchpadTransformId
): string {
  const trimmed = input.trim();
  if (!trimmed) return "";

  switch (kind) {
    case "clean_fillers": {
      const cleaned = trimmed
        .replace(/\b(um+|uh+|er+|ah+|like,?\s+you know|you know)\b,?\s*/gi, "")
        .replace(/\s{2,}/g, " ")
        .replace(/\s+([.,!?;:])/g, "$1")
        .trim();
      return cleaned.charAt(0).toUpperCase() + cleaned.slice(1);
    }
    case "bullet_list": {
      const parts = trimmed
        .split(/(?:\r?\n+|(?<=[.!?])\s+)/)
        .map((s) => s.replace(/^[-*•]\s*/, "").trim())
        .filter(Boolean);
      return parts.map((p) => `- ${p}`).join("\n");
    }
    case "concise": {
      const sentences = trimmed
        .split(/(?<=[.!?])\s+/)
        .map((s) => s.trim())
        .filter(Boolean);
      const compact = sentences
        .map((s) =>
          s
            .replace(/\b(basically|actually|literally|just really|kind of|sort of)\b\s*/gi, "")
            .replace(/\s{2,}/g, " ")
            .trim()
        )
        .join(" ");
      return compact || trimmed;
    }
    case "sentence_case": {
      return trimmed
        .toLowerCase()
        .replace(/(^\s*[a-z]|[.!?]\s+[a-z])/g, (m) => m.toUpperCase());
    }
  }
}

export function ScratchpadView({
  standalone = false,
  onNotify,
}: ScratchpadViewProps) {
  const [text, setText] = useState<string>(() => {
    if (typeof window === "undefined") return "";
    try {
      return window.localStorage?.getItem(SCRATCHPAD_STORAGE_KEY) ?? "";
    } catch {
      return "";
    }
  });
  const [alwaysOnTop, setAlwaysOnTop] = useState<boolean>(() => {
    if (typeof window === "undefined") return standalone;
    try {
      const stored = window.localStorage?.getItem(SCRATCHPAD_PIN_STORAGE_KEY);
      return stored === null ? standalone : stored === "1";
    } catch {
      return standalone;
    }
  });
  const [undoSnapshot, setUndoSnapshot] = useState<{
    text: string;
    reason: string;
  } | null>(null);
  const [transformOpen, setTransformOpen] = useState(false);
  const [dictationState, setDictationState] = useState<DictationState>("idle");
  const [livePreview, setLivePreview] = useState("");
  const [localToast, setLocalToast] = useState<string | null>(null);
  const [ipcRestored, setIpcRestored] = useState(false);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const transformMenuRef = useRef<HTMLDivElement | null>(null);

  const notify = (msg: string) => {
    if (onNotify) {
      onNotify(msg);
      return;
    }
    setLocalToast(msg);
    window.setTimeout(() => setLocalToast(null), 2000);
  };

  // IPC-backed persistence fallback: if localStorage draft is empty, hydrate from latest Scratchpad history entry
  useEffect(() => {
    if (text.trim().length > 0 || ipcRestored) return;
    let active = true;
    void queryHistory({ localOnly: true, tag: "scratchpad", limit: 1 })
      .then((rows) => {
        if (!active) return;
        setIpcRestored(true);
        if (rows.length > 0 && rows[0].text) {
          setText((current) => (current.trim().length === 0 ? rows[0].text : current));
        }
      })
      .catch(() => {
        if (active) setIpcRestored(true);
      });
    return () => {
      active = false;
    };
  }, [ipcRestored, text]);

  useEffect(() => {
    try {
      window.localStorage?.setItem(SCRATCHPAD_STORAGE_KEY, text);
    } catch {
      // Ignore storage errors
    }
  }, [text]);

  useEffect(() => {
    try {
      window.localStorage?.setItem(SCRATCHPAD_PIN_STORAGE_KEY, alwaysOnTop ? "1" : "0");
    } catch {
      // Ignore storage errors
    }
    if (isTauriRuntime()) {
      void import("@tauri-apps/api/window")
        .then(({ getCurrentWindow }) => getCurrentWindow().setAlwaysOnTop(alwaysOnTop))
        .catch(() => {});
    }
  }, [alwaysOnTop]);

  useEffect(() => {
    if (!transformOpen) return;
    const onDown = (ev: MouseEvent) => {
      if (transformMenuRef.current && !transformMenuRef.current.contains(ev.target as Node)) {
        setTransformOpen(false);
      }
    };
    window.addEventListener("mousedown", onDown);
    return () => window.removeEventListener("mousedown", onDown);
  }, [transformOpen]);

  useEffect(() => {
    let active = true;
    const unlisteners: Array<() => void> = [];
    void Promise.all([
      subscribeEvent("window:control", ({ action, text }) => {
        if (action.includes("scratchpad") && text) setText(text);
      }),
      subscribeEvent("dictation:state", ({ state }) => {
        if (!active) return;
        setDictationState(state);
        if (state === "idle") {
          setLivePreview("");
        }
      }),
      subscribeEvent("dictation:preview", ({ stable, tail, text: full }) => {
        if (!active) return;
        setLivePreview(full || [stable, tail].filter(Boolean).join(" "));
      }),
    ]).then((fns) => {
      if (!active) fns.forEach((f) => f());
      else unlisteners.push(...fns);
    });
    return () => {
      active = false;
      unlisteners.forEach((f) => f());
    };
  }, []);

  const stats = useMemo(() => {
    const trimmed = text.trim();
    const words = trimmed ? trimmed.split(/\s+/).length : 0;
    const chars = text.length;
    const lines = text ? text.split(/\r?\n/).length : 0;
    return { words, chars, lines };
  }, [text]);

  const appendText = (chunk: string) => {
    const clean = chunk.trim();
    if (!clean) return;
    setText((prev) => {
      if (!prev.trim()) return clean;
      const sep = prev.endsWith("\n") || prev.endsWith(" ") ? "" : " ";
      return `${prev}${sep}${clean}`;
    });
  };

  const handleToggleDictate = async () => {
    try {
      if (dictationState === "recording") {
        const res = await stopDictation();
        setDictationState(res.state);
        if (res.entry?.text) {
          appendText(res.entry.text);
          notify("Appended dictated text to Scratchpad");
        }
        textareaRef.current?.focus();
      } else {
        const next = await startDictation();
        setDictationState(next);
      }
    } catch (err) {
      const actual = await getDictationState().catch(() => "idle" as DictationState);
      setDictationState(actual);
      notify(`Dictation error: ${String(err)}`);
    }
  };

  const handleCopy = async () => {
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      notify("Scratchpad copied to clipboard");
    } catch {
      notify("Clipboard unavailable");
    }
  };

  const handleTransform = (kind: ScratchpadTransformId, label: string) => {
    if (!text.trim()) return;
    setUndoSnapshot({ text, reason: `Undo "${label}"` });
    const next = applyScratchpadTransform(text, kind);
    setText(next);
    setTransformOpen(false);
    notify(`Applied transform: ${label}`);
  };

  const handleClear = () => {
    if (!text) return;
    setUndoSnapshot({ text, reason: "Undo Clear" });
    setText("");
    notify("Scratchpad cleared — click Undo Clear to restore");
  };

  const handleUndo = () => {
    if (!undoSnapshot) return;
    setText(undoSnapshot.text);
    setUndoSnapshot(null);
    notify("Restored previous scratchpad text");
  };

  const handleSaveToHistory = async () => {
    if (!text.trim()) return;
    try {
      await saveScratchpadToHistory(text);
      notify("Saved scratchpad note to History");
    } catch (err) {
      notify(`Could not save scratchpad: ${String(err)}`);
    }
  };

  const handlePopOut = async () => {
    try {
      await showWindow("scratchpad");
    } catch (err) {
      notify(`Could not pop out Scratchpad: ${String(err)}`);
    }
  };

  const handleRestoreLastSaved = async () => {
    const rows = await queryHistory({ localOnly: true, tag: "scratchpad", limit: 1 });
    if (rows.length === 0) {
      notify("No saved scratchpad snapshot in History yet");
      return;
    }
    if (text.trim()) {
      setUndoSnapshot({ text, reason: "Undo Restore" });
    }
    setText(rows[0].text);
    notify("Loaded latest Scratchpad snapshot from History");
  };

  const handleDownload = () => {
    if (!text.trim()) return;
    const blob = new Blob([text], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `openwhisper-scratchpad-${new Date().toISOString().slice(0, 10)}.txt`;
    a.click();
    URL.revokeObjectURL(url);
    notify("Downloaded scratchpad .txt");
  };

  const isRecording = dictationState === "recording";

  const body = (
    <div className={`ow-scratchpad ${standalone ? "ow-scratchpad--standalone" : ""}`}>
      <div className="ow-scratchpad__toolbar">
        <div className="ow-row ow-row--wrap">
          <button
            type="button"
            className={`ow-btn ow-btn--sm ${
              isRecording ? "ow-btn--danger" : "ow-btn--success"
            }`}
            onClick={() => void handleToggleDictate()}
          >
            {isRecording ? <Square size={13} /> : <Mic size={14} />}
            {isRecording ? "Stop & Append" : "Dictate & Append"}
          </button>

          {/* Transform button (SP-03) */}
          <div className="ow-menu-group" ref={transformMenuRef}>
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              disabled={!text.trim()}
              onClick={() => setTransformOpen((v) => !v)}
              aria-haspopup="menu"
              aria-expanded={transformOpen}
            >
              <Sparkles size={13} style={{ color: "var(--ow-purple)" }} />
              Transform
            </button>
            {transformOpen && (
              <div className="ow-menu-dropdown" role="menu">
                <button
                  type="button"
                  role="menuitem"
                  className="ow-menu-item"
                  onClick={() => handleTransform("clean_fillers", "Clean Fillers")}
                >
                  <span>Clean Filler Words</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="ow-menu-item"
                  onClick={() => handleTransform("bullet_list", "Bullet List")}
                >
                  <span>Convert to Bullet List</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="ow-menu-item"
                  onClick={() => handleTransform("concise", "Tighten Prose")}
                >
                  <span>Tighten &amp; Make Concise</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="ow-menu-item"
                  onClick={() => handleTransform("sentence_case", "Sentence Case")}
                >
                  <span>Fix Sentence Case</span>
                </button>
              </div>
            )}
          </div>

          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            disabled={!text}
            onClick={() => void handleCopy()}
          >
            <Copy size={13} />
            Copy
          </button>

          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            disabled={!text.trim()}
            onClick={() => void handleSaveToHistory()}
          >
            <Save size={13} />
            Save to History
          </button>

          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--sm"
            onClick={() => void handleRestoreLastSaved()}
            title="Load latest saved scratchpad snapshot from History DB"
          >
            <History size={13} />
            Load Saved
          </button>

          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--sm"
            disabled={!text.trim()}
            onClick={handleDownload}
          >
            <Download size={13} />
            .txt
          </button>

          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--sm"
            disabled={!text}
            onClick={handleClear}
          >
            <Trash2 size={13} />
            Clear
          </button>

          {undoSnapshot && (
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              onClick={handleUndo}
            >
              <Undo2 size={13} />
              {undoSnapshot.reason}
            </button>
          )}
        </div>

        <div className="ow-row">
          <button
            type="button"
            className={`ow-btn ow-btn--sm ${
              alwaysOnTop ? "ow-btn--primary" : "ow-btn--ghost"
            }`}
            onClick={() => {
              setAlwaysOnTop((v) => {
                const next = !v;
                notify(next ? "Always-on-top enabled" : "Always-on-top disabled");
                return next;
              });
            }}
            title="Toggle always-on-top floating window behavior"
            aria-pressed={alwaysOnTop}
          >
            {alwaysOnTop ? <Pin size={13} /> : <PinOff size={13} />}
            {alwaysOnTop ? "Pinned" : "Pin"}
          </button>
          {isRecording && (
            <Badge size="sm" tone="danger" dot pulse>
              Listening…
            </Badge>
          )}
          <Badge size="sm" tone="neutral">
            {stats.words} words
          </Badge>
        </div>
      </div>

      {livePreview && (
        <div className="ow-scratchpad__preview">
          <span className="ow-muted" style={{ fontWeight: 600 }}>Live: </span>
          <span>{livePreview}</span>
        </div>
      )}

      <textarea
        ref={textareaRef}
        className="ow-scratchpad__editor ow-selectable"
        placeholder="Dictate or type freely here… Press 'Dictate & Append' to append voice paragraphs without overwriting existing notes."
        value={text}
        onChange={(e) => setText(e.target.value)}
      />

      <div className="ow-scratchpad__footer">
        <span>
          {stats.words} words &middot; {stats.chars} characters &middot; {stats.lines} lines
        </span>
        <span>Auto-saved locally &amp; History IPC synced</span>
      </div>

      {localToast && (
        <div className="ow-toast" role="status">
          <span className="ow-toast__dot" />
          <span>{localToast}</span>
        </div>
      )}
    </div>
  );

  if (standalone) {
    return (
      <div className="ow-standalone-window">
        <div className="ow-standalone-window__bar">
          <div className="ow-row" style={{ gap: "0.45rem" }}>
            <StickyNote size={15} style={{ color: "var(--ow-accent)" }} />
            <strong>OpenWhisper Scratchpad</strong>
          </div>
          <Badge size="sm" tone={alwaysOnTop ? "accent" : "neutral"}>
            {alwaysOnTop ? "Pinned on Top" : "Floating Pad"}
          </Badge>
        </div>
        {body}
      </div>
    );
  }

  return (
    <div className="ow-page">
      <Card
        title="Voice Scratchpad"
        subtitle="Draft, dictate-append, transform, and copy long-form voice notes before pasting"
        icon={<StickyNote size={18} />}
        actions={
          isTauriRuntime() ? (
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              onClick={() => void handlePopOut()}
            >
              <ExternalLink size={13} />
              Pop Out Window
            </button>
          ) : undefined
        }
      >
        {body}
      </Card>
    </div>
  );
}
