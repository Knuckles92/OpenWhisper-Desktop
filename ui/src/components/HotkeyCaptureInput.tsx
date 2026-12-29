import { shortcutLabel } from "../lib/format";
import { IS_MAC } from "../lib/platform";
import { useEffect, useRef, useState } from "react";
import { AlertTriangle, Keyboard, Mouse, RotateCcw } from "lucide-react";
import {
  detectHotkeyConflicts,
  setHotkeyCapture,
  type HotkeyConflictItem,
} from "../lib/ipc";

export interface HotkeyCaptureInputProps {
  label: string;
  captureLabel?: string;
  captureOnMount?: boolean;
  /** Recheck a saved shortcut when a different binding is reset or cleared. */
  conflictContext?: object;
  bindingId?: string;
  value: string;
  defaultValue?: string;
  clearable?: boolean;
  otherHotkeys?: ReadonlyArray<{ label: string; value: string }>;
  onChange: (next: string) => void;
}

const RESERVED_SYSTEM_SHORTCUTS = new Set([
  "ctrl+c",
  "ctrl+v",
  "ctrl+x",
  "ctrl+a",
  "ctrl+z",
  "alt+f4",
  "ctrl+alt+delete",
  "cmd+c",
  "cmd+v",
  "cmd+x",
  "cmd+a",
  "cmd+z",
  "cmd+q",
]);

interface Modifiers {
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
}

const PUNCTUATION_CODES: Record<string, string> = {
  Minus: "-",
  Equal: "=",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  Backquote: "`",
  Comma: ",",
  Period: ".",
  Slash: "/",
};

/**
 * The key at a physical position. On a Mac, Option turns R into "®" and E into a dead key,
 * and macOS registers shortcuts by position, so `key` cannot be used there.
 */
function keyFromCode(code: string): string | null {
  return /^(?:Key([A-Z])|Digit(\d))$/.exec(code)?.slice(1).find(Boolean) ??
    PUNCTUATION_CODES[code] ??
    null;
}

function modifierParts(e: Modifiers, mac = IS_MAC): string[] {
  const parts: string[] = [];
  if (e.ctrlKey) parts.push("Ctrl");
  if (e.altKey) parts.push("Alt");
  if (e.shiftKey) parts.push("Shift");
  if (e.metaKey) parts.push(mac ? "Cmd" : "Win");
  return parts;
}

export function hotkeyFromKeyEvent(
  e: Modifiers & { key: string; code: string },
  mac = IS_MAC
): string | null {
  const key = (mac && keyFromCode(e.code)) || e.key;
  // Ignore standalone modifier key presses until a primary key is pressed
  if (
    key === "Control" ||
    key === "Alt" ||
    key === "Shift" ||
    key === "Meta" ||
    key === "Dead"
  ) {
    return null;
  }

  const parts = modifierParts(e, mac);

  let primary = key;
  if (e.code.startsWith("Numpad")) {
    const sub = e.code.slice(6);
    const map: Record<string, string> = {
      Multiply: "Num *",
      Divide: "Num /",
      Add: "Num +",
      Subtract: "Num -",
      Decimal: "Num .",
      Enter: "Num Enter",
    };
    primary = map[sub] ?? `Num ${sub}`;
  } else if (key === " ") {
    primary = "Space";
  } else if (key.length === 1) {
    primary = key.toUpperCase();
  }

  parts.push(primary);
  return parts.join("+");
}

function normalizeMouseButtonHotkey(e: MouseEvent): string | null {
  // Capture middle click (1) and side mouse buttons (3=mouse4, 4=mouse5)
  let mouseKey: string | null = null;
  if (e.button === 1) mouseKey = "middle";
  else if (e.button === 3) mouseKey = "mouse4";
  else if (e.button === 4) mouseKey = "mouse5";
  if (!mouseKey) return null;

  const parts = modifierParts(e);
  parts.push(mouseKey);
  return parts.join("+");
}

export function detectHotkeyConflict(
  value: string,
  otherHotkeys: ReadonlyArray<{ label: string; value: string }> = []
): string | null {
  const norm = shortcutLabel(value).trim().toLowerCase();
  if (!norm) return null;
  if (RESERVED_SYSTEM_SHORTCUTS.has(norm)) {
    return `Conflicts with reserved system shortcut (${value}).`;
  }
  const dup = otherHotkeys.find((o) => shortcutLabel(o.value).trim().toLowerCase() === norm);
  if (dup) {
    return `Already assigned to "${dup.label}".`;
  }
  return null;
}

export function HotkeyCaptureInput({
  label,
  captureLabel,
  captureOnMount = false,
  conflictContext,
  bindingId,
  value,
  defaultValue,
  clearable,
  otherHotkeys = [],
  onChange,
}: HotkeyCaptureInputProps) {
  const [capturing, setCapturing] = useState(captureOnMount);
  const [backendConflicts, setBackendConflicts] = useState<HotkeyConflictItem[]>([]);
  const rowRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    let active = true;
    const trimmed = value.trim();
    if (!trimmed) {
      setBackendConflicts([]);
      return;
    }
    void detectHotkeyConflicts(trimmed, bindingId)
      .then((res) => {
        if (active) setBackendConflicts(res.conflicts ?? []);
      })
      .catch(() => {
        if (active) setBackendConflicts([]);
      });
    return () => {
      active = false;
    };
  }, [value, bindingId, conflictContext]);

  useEffect(() => {
    if (!capturing) return;
    const end = () => setCapturing(false);
    void setHotkeyCapture(true).catch(end);
    const timer = window.setTimeout(end, 14000);
    window.addEventListener("blur", end);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("blur", end);
      void setHotkeyCapture(false).catch(() => {});
    };
  }, [capturing]);

  useEffect(() => {
    if (!capturing) return;
    const onKeyDown = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      // With modifiers, Escape is a key like any other: Cancel is Ctrl+Alt+Escape on a Mac.
      if (e.key === "Escape" && modifierParts(e).length === 0) {
        setCapturing(false);
        return;
      }
      const formatted = hotkeyFromKeyEvent(e);
      if (formatted) {
        onChange(formatted);
        setCapturing(false);
      }
    };
    const onMouseDown = (e: MouseEvent) => {
      // Switching to another row must not bind the next key to both actions.
      if (e.button === 0 && e.target instanceof Node && !rowRef.current?.contains(e.target)) {
        setCapturing(false);
        return;
      }
      // macOS has no global mouse button shortcuts.
      if (IS_MAC) return;
      const formatted = normalizeMouseButtonHotkey(e);
      if (!formatted) return;
      e.preventDefault();
      e.stopPropagation();
      onChange(formatted);
      setCapturing(false);
    };
    const onAuxClick = (e: MouseEvent) => {
      if (e.button === 1 || e.button === 3 || e.button === 4) {
        e.preventDefault();
        e.stopPropagation();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("mousedown", onMouseDown, true);
    window.addEventListener("auxclick", onAuxClick, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("mousedown", onMouseDown, true);
      window.removeEventListener("auxclick", onAuxClick, true);
    };
  }, [capturing, onChange]);

  const localConflict = detectHotkeyConflict(value, otherHotkeys);
  const allConflicts: HotkeyConflictItem[] =
    backendConflicts.length > 0
      ? backendConflicts
      : localConflict
        ? [{ severity: "error", message: localConflict }]
        : [];
  const hasErrorConflict = allConflicts.some((c) => c.severity === "error");

  return (
    <div
      ref={rowRef}
      className={`ow-hotkey-row ${hasErrorConflict ? "ow-hotkey-row--conflict" : ""}`}
    >
      <div className="ow-row ow-row--between ow-row--wrap" style={{ width: "100%" }}>
        <div style={{ display: "flex", flexDirection: "column", gap: "2px" }}>
          <span style={{ fontWeight: 600, fontSize: "0.88rem" }}>{label}</span>
          {allConflicts.map((conflict, idx) => (
            <span
              key={`${conflict.severity}-${idx}-${conflict.message}`}
              className="ow-hotkey-conflict"
              style={
                conflict.severity === "warning"
                  ? { color: "var(--ow-warning-text, var(--ow-warning))" }
                  : undefined
              }
            >
              <AlertTriangle size={12} />
              {conflict.message}
            </span>
          ))}
        </div>

        <div className="ow-row ow-row--wrap" style={{ gap: "0.4rem", flex: "1 1 240px", justifyContent: "flex-end" }}>
          {capturing && !IS_MAC && (
            <div className="ow-row ow-row--wrap ow-hotkey-mouse-options">
              {(
                [
                  { id: "mouse4", label: "Mouse 4" },
                  { id: "mouse5", label: "Mouse 5" },
                  { id: "middle", label: "Middle" },
                ] as const
              ).map((m) => (
                <button
                  key={m.id}
                  type="button"
                  className="ow-btn ow-btn--neutral ow-btn--sm"
                  onClick={() => {
                    onChange(m.id);
                    setCapturing(false);
                  }}
                  title={`Bind ${m.label} button`}
                >
                  <Mouse size={11} />
                  {m.label}
                </button>
              ))}
            </div>
          )}

          <button
            type="button"
            aria-label={captureLabel}
            className={`ow-hotkey-btn ow-mono ${
              capturing ? "ow-hotkey-btn--capturing" : ""
            }`}
            onClick={() => setCapturing((v) => !v)}
            title={
              IS_MAC
                ? "Click and press a keyboard shortcut (Esc to cancel)"
                : "Click and press a keyboard shortcut or Mouse 4 / Mouse 5 / Middle button (Esc to cancel)"
            }
          >
            <Keyboard size={13} />
            <span>
              {capturing
                ? IS_MAC
                  ? "Press keys… (Esc)"
                  : "Press keys or a mouse button… (Esc)"
                : shortcutLabel(value) || "Unassigned"}
            </span>
          </button>

          {clearable && !capturing && value && (
            <button
              type="button"
              className="ow-btn ow-btn--neutral ow-btn--sm"
              aria-label={`Clear ${label}`}
              onClick={() => onChange("")}
            >
              Clear
            </button>
          )}
          {defaultValue && shortcutLabel(value).toLowerCase() !== shortcutLabel(defaultValue).toLowerCase() && (
            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--icon"
              onClick={() => onChange(defaultValue)}
              title={`Reset to default (${defaultValue})`}
              aria-label={`Reset ${label} to default`}
            >
              <RotateCcw size={13} />
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
