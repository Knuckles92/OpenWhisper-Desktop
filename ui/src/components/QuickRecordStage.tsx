import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AudioLines, Check, Circle, CircleCheck, Copy, Ellipsis, Mic } from "lucide-react";
import {
  queryHistory,
  subscribeEvent,
  selectCleanupProfile,
  STANDARD_CLEANUP,
  type AppSettings,
  type CleanupLevel,
  type CleanupProfileLibrary,
  type HistoryEntry,
  type RecordingProfile,
} from "../lib/ipc";
import { formatRelativeTime, shortcutLabel } from "../lib/format";
import { PROFILE_ICONS, profileLook, recentProfileName, type ProfileLook } from "../lib/profileLook";

const RECENT = 8;
const STANDARD = {
  ...STANDARD_CLEANUP,
  instructions: "Fixes punctuation and removes filler words",
};

function profileSummary({ id, instructions }: { id: string; instructions: string }) {
  const text = instructions.trim().replace(/\s+/g, " ");
  if (id === "support-ticket" && /^Format the dictation as a clear support ticket(\.| with a short Title, Summary, Steps to reproduce,)/.test(text))
    return "Creates a ticket with a title and steps to reproduce.";
  if (id === "email" && /^Turn the dictation into a concise, professional email(\.| with a Subject line and a readable body\.)/.test(text))
    return "Writes a professional email with a subject line.";
  return text.split(/(?<=[.!?])\s/, 1)[0].replace(/\.$/, "");
}

function Selection({ selected }: { selected: boolean }) {
  return <span className="ow-stage-tile__check">{selected ? <CircleCheck size={21} /> : <Circle size={21} strokeWidth={1} />}</span>;
}

export function RecentProfileIcon({ sourceName, looks }: {
  sourceName?: string | null;
  looks: ReadonlyMap<string, ProfileLook>;
}) {
  const name = recentProfileName(sourceName);
  const look = name && looks.get(name);
  if (!look) return null;
  const Icon = PROFILE_ICONS[look.icon];
  return <Icon size={18} role="img" aria-label={name} className="ow-recent__profile"
    data-profile-color={look.color} data-profile-icon={look.icon} />;
}

const LEVELS: Array<{ value: CleanupLevel; label: string }> = [
  { value: "light", label: "Light" },
  { value: "medium", label: "Medium" },
  { value: "high", label: "High" },
  { value: "custom", label: "My prompt" },
];

export interface QuickRecordStageProps {
  settings: AppSettings;
  library: CleanupProfileLibrary;
  /** A recording is running, so what it makes is already settled. */
  busy: boolean;
  onProfileDrop: (files: FileList, profileId: string) => void;
  onRecordOnce: (profileId: string) => void;
  onLibrary: (library: CleanupProfileLibrary) => void;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onOpenSettings: (destination?: string) => void;
  onOpenEntry: (entry: HistoryEntry) => void;
  onNotify: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

/** What the next recording makes, and the latest ones ready to copy. */
export function QuickRecordStage({
  settings,
  library,
  busy,
  onLibrary,
  onProfileDrop,
  onRecordOnce,
  onUpdateSettings,
  onOpenSettings,
  onOpenEntry,
  onNotify,
}: QuickRecordStageProps) {
  const [recent, setRecent] = useState<HistoryEntry[]>([]);
  const [copied, setCopied] = useState<string | null>(null);
  const [menu, setMenu] = useState<{
    profile: RecordingProfile; x: number; y: number; trigger: HTMLElement;
  } | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = menuRef.current;
    if (!menu || !el) return;
    el.style.left = Math.max(6, Math.min(menu.x, window.innerWidth - el.offsetWidth - 6)) + "px";
    el.style.top = Math.max(6, Math.min(menu.y, window.innerHeight - el.offsetHeight - 6)) + "px";
    el.querySelector("button")?.focus({ preventScroll: true });
    const dismiss = () => setMenu(null);
    const outside = (event: Event) => {
      if (!el.contains(event.target as Node) && !menu.trigger.contains(event.target as Node)) dismiss();
    };
    // A pending scroll event can arrive after the tile was brought into view.
    // Only close the menu when its anchor actually moved.
    const anchor = menu.trigger.getBoundingClientRect();
    const moved = () => {
      const now = menu.trigger.getBoundingClientRect();
      if (Math.abs(anchor.x - now.x) > 1 || Math.abs(anchor.y - now.y) > 1) dismiss();
    };
    window.addEventListener("pointerdown", outside);
    window.addEventListener("scroll", moved, true);
    window.addEventListener("resize", dismiss);
    return () => {
      window.removeEventListener("pointerdown", outside);
      window.removeEventListener("scroll", moved, true);
      window.removeEventListener("resize", dismiss);
    };
  }, [menu]);
  const chosen = library.profiles.some((p) => p.id === library.selectedId)
    ? library.selectedId
    : settings.cleanupEnabled ? STANDARD.id : "";
  const resetId = settings.cleanupEnabled && menu?.profile.id !== STANDARD.id ? STANDARD.id : "";
  const saved = library.profiles.map((profile, index) => ({ profile, look: profileLook(profile, index) }));
  const looks = new Map(saved.map(({ profile, look }) => [profile.name, look]));
  // Standard cleanup sits before the saved profiles and never shifts their palette.
  const tiles = [{ profile: STANDARD, look: { color: "green", icon: "wand" } as const }, ...saved];

  useEffect(() => {
    if (busy) return;
    let current = true;
    let revision = 0;
    const refresh = () => {
      const request = ++revision;
      void queryHistory({ localOnly: true, limit: RECENT })
        .then(entries => {
          if (current && request === revision) setRecent(entries.filter(e => e.text.trim()));
        })
        .catch(() => undefined);
    };
    const listener = subscribeEvent("history:changed", refresh);
    refresh();
    return () => {
      current = false;
      void listener.then(unlisten => unlisten());
    };
  }, [busy]);

  const choose = (id: string) => {
    selectCleanupProfile(id)
      .then(onLibrary)
      .catch((err) => onNotify("error", String(err)));
  };

  const copy = async (entry: HistoryEntry) => {
    try {
      await navigator.clipboard.writeText(entry.text);
      setCopied(entry.id);
      window.setTimeout(() => setCopied((id) => (id === entry.id ? null : id)), 1500);
    } catch {
      onNotify("warning", "Could not reach the clipboard");
    }
  };

  return (
    <>
      <section className="ow-stage" aria-label="What to make">
        <div className="ow-stage__head">
          <h2 className="ow-stage__title">What are you making?</h2>
          <button
            type="button"
            className="ow-studio-link"
            onClick={() => onOpenSettings("cleanup_profiles")}
          >
            Edit profiles
          </button>
        </div>
        <div role="radiogroup" aria-label="What to make" className="ow-stage">
          <button
            type="button"
            role="radio"
            aria-checked={chosen === ""}
            disabled={busy}
            className="ow-stage-tile ow-stage-tile--plain"
            onClick={() => choose("")}
          >
            <AudioLines size={21} />
            <Selection selected={chosen === ""} />
            <span className="ow-stage-tile__name">Plain dictation</span>
            <span className="ow-stage-tile__detail">Transcription only. No AI cleanup.</span>
          </button>
          <div className="ow-stage__head ow-stage__profiles">
            <h3>AI cleanup profiles</h3>
            <button className="ow-studio-link" type="button" disabled={busy}
              onClick={() => onOpenSettings("new_cleanup_profile")}>+ New profile</button>
          </div>
          <div className="ow-stage__tiles" role="group" aria-label="AI cleanup profiles">
            {tiles.map(({ profile, look }) => {
              const Icon = PROFILE_ICONS[look.icon];
              return <div className="ow-profile-tile" key={profile.id} data-profile-color={look.color}>
                <button
                  type="button"
                  role="radio"
                  aria-checked={chosen === profile.id}
                  disabled={busy}
                  className="ow-stage-tile ow-stage-tile--profile"
                  data-upload-profile={profile.id}
                  onContextMenu={event => {
                    event.preventDefault();
                    if (busy) return;
                    const trigger = event.currentTarget;
                    const box = trigger.getBoundingClientRect();
                    setMenu({ profile, trigger, x: event.clientX || box.left, y: event.clientY || box.top });
                  }}
                  title={profile.instructions + " Drop recordings here to use this profile."}
                  onDragOver={(event) => event.preventDefault()}
                  onDrop={(event) => {
                    event.preventDefault();
                    if (!busy) onProfileDrop(event.dataTransfer.files, profile.id);
                  }}
                  onClick={() => choose(profile.id)}
                >
                  <Icon size={24} aria-hidden="true" data-profile-icon={look.icon} />
                  <Selection selected={chosen === profile.id} />
                  <span className="ow-stage-tile__name">{profile.name}</span>
                  <span className="ow-stage-tile__detail">{profileSummary(profile)}</span>
                  {settings.globalHotkeysEnabled && profile.hotkey && (
                    <kbd className="ow-keycap ow-stage-tile__key">{shortcutLabel(profile.hotkey)}</kbd>
                  )}
                </button>
                <button type="button" className="ow-profile-tile__options" disabled={busy}
                  aria-label={profile.name + " options"} title="Profile options · Record once with this profile"
                  aria-haspopup="menu" aria-expanded={menu?.profile.id === profile.id}
                  onMouseDown={event => { if (menu?.trigger === event.currentTarget) event.preventDefault(); }}
                  onClick={event => {
                    const trigger = event.currentTarget;
                    const box = trigger.getBoundingClientRect();
                    setMenu(menu?.trigger === trigger ? null : { profile, trigger, x: box.left, y: box.bottom });
                  }}>
                  <Ellipsis size={17}/>
                </button>
              </div>;
            })}
          </div>
        </div>
        {menu && !busy && createPortal(
          <div ref={menuRef} role="menu" aria-label={menu.profile.name + " options"}
            className="ow-menu-dropdown" style={{ position: "fixed" }}
            onMouseDown={event => event.preventDefault()}
            onBlur={event => {
              if (!event.currentTarget.contains(event.relatedTarget)) setMenu(null);
            }}
            onKeyDown={event => {
              if (event.key === "Escape") {
                event.stopPropagation();
                setMenu(null);
                menu.trigger.focus();
              }
              if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                event.preventDefault();
                const rows = Array.from(event.currentTarget.querySelectorAll("button"));
                const index = rows.indexOf(document.activeElement as HTMLButtonElement);
                rows[(index + (event.key === "ArrowDown" ? 1 : -1) + rows.length) % rows.length]?.focus();
              }
            }}
            onClick={() => setMenu(null)}>
            <button type="button" role="menuitem" className="ow-menu-row"
              onClick={() => choose(chosen === menu.profile.id ? resetId : menu.profile.id)}>
              {chosen === menu.profile.id
                ? "Go back to " + (resetId ? STANDARD.name : "plain dictation")
                : "Use for Start and the record shortcut"}
            </button>
            <button type="button" role="menuitem" className="ow-menu-row"
              onClick={() => onOpenSettings(menu.profile.id === STANDARD.id ? "cleanup" : "cleanup_profiles/" + menu.profile.id)}>
              {menu.profile.id === STANDARD.id ? "Cleanup settings…" : "Edit profile…"}
            </button>
            <button type="button" role="menuitem" className="ow-menu-row"
              onClick={() => onRecordOnce(menu.profile.id)}>
              <Mic size={14} /> Record once with this profile
            </button>
          </div>, document.body)}
        {chosen === STANDARD.id && (
          <label className="ow-stage__level">
            <span>AI cleanup level</span>
            <select
              className="ow-qr-select"
              value={settings.cleanupLevel}
              disabled={busy}
              onChange={(e) =>
                void onUpdateSettings({ cleanupLevel: e.target.value as CleanupLevel })
              }
            >
              {LEVELS.map((level) => (
                <option key={level.value} value={level.value}>
                  {level.label}
                </option>
              ))}
            </select>
          </label>
        )}
      </section>

      <section className="ow-stage ow-stage__recent" aria-label="Recent">
        <h2>Recent</h2>
        {recent.length === 0 ? (
          <span className="ow-muted">Your recordings show up here, ready to copy.</span>
        ) : (
          <ul className="ow-recent">
            {recent.map((entry) => (
              <li key={entry.id} className="ow-recent__row">
                <button
                  type="button"
                  className="ow-recent__open"
                  title="Open"
                  onClick={() => onOpenEntry(entry)}
                >
                  <RecentProfileIcon sourceName={entry.sourceName} looks={looks} />
                  <span className="ow-recent__text">{entry.text}</span>
                  <span className="ow-recent__when">{formatRelativeTime(entry.createdAt)}</span>
                </button>
                <button
                  type="button"
                  className="ow-btn ow-btn--ghost ow-btn--icon"
                  aria-label={copied === entry.id ? "Copied" : "Copy"}
                  title={copied === entry.id ? "Copied" : "Copy"}
                  onClick={() => void copy(entry)}
                >
                  {copied === entry.id ? <Check size={14} /> : <Copy size={14} />}
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>
    </>
  );
}
