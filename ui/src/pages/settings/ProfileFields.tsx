import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, Ellipsis, Plus } from "lucide-react";
import { STANDARD_CLEANUP, tryCleanupProfile, type CleanupProfile } from "../../lib/ipc";
import { shortcutLabel } from "../../lib/format";
import { PROFILE_COLORS, PROFILE_ICONS, profileLook } from "../../lib/profileLook";
import { appTargets, PROFILE_APPS, suggestedProfiles } from "./profileEditor";

const standard: CleanupProfile = {
  ...STANDARD_CLEANUP, instructions: "Fixes punctuation and removes filler words.",
  use_learned_rules: true, color: "green", icon: "wand",
};

export function ProfileLibrary({ profiles, start, edit, create, remove, duplicate, choose }: {
  profiles: CleanupProfile[];
  start: string;
  edit: (p: CleanupProfile) => void;
  create: (idea?: { name: string; instructions: string }) => void;
  remove: (p: CleanupProfile) => void;
  duplicate: (p: CleanupProfile) => void;
  choose: (id: string) => void;
}) {
  const [menu, setMenu] = useState<string | null>(null);
  const ideas = suggestedProfiles(profiles);
  return <>
    <div className="ow-stage__tiles ow-profile-library">
      {[standard, ...profiles].map((p, i) => {
        const isStandard = p.id === standard.id;
        const { color } = profileLook(p, i - 1);
        const chosen = p.id === start;
        return <div className="ow-profile-tile" data-profile-color={color} key={p.id}
          onBlur={event => {
            if (!event.currentTarget.contains(event.relatedTarget)) setMenu(null);
          }}
          onKeyDown={event => {
            if (menu && event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
              setMenu(null);
              event.currentTarget.querySelector<HTMLButtonElement>(".ow-profile-tile__options")?.focus();
            }
          }}>
          <button type="button" className="ow-stage-tile ow-stage-tile--profile"
            aria-label={isStandard ? "Open the AI cleanup settings" : "Edit " + p.name}
            title={p.instructions} onClick={() => edit(p)}
            onContextMenu={event => { event.preventDefault(); setMenu(p.id); }}>
            <ProfileMark profile={p} index={i - 1} />
            {chosen && <span className="ow-profile-default"><Check size={13} /> Start</span>}
            <span className="ow-stage-tile__name">{p.name}</span>
            <span className="ow-stage-tile__detail">{p.instructions}</span>
            {p.hotkey && <kbd className="ow-keycap">{shortcutLabel(p.hotkey)}</kbd>}
            {!!p.targets?.length && <small title={p.targets.join(", ")}>{p.targets.join(", ")}</small>}
          </button>
          <button type="button" className="ow-profile-tile__options" aria-label={p.name + " profile options"}
            aria-haspopup="menu" aria-expanded={menu === p.id} onClick={() => setMenu(menu === p.id ? null : p.id)}>
            <Ellipsis size={17} />
          </button>
          {menu === p.id && <div role="menu" className="ow-menu-dropdown" aria-label={p.name + " profile actions"}
            onClick={() => setMenu(null)}>
            <button autoFocus className="ow-menu-row" type="button" role="menuitem" onClick={() => edit(p)}>
              {isStandard ? "Cleanup settings" : "Edit"}</button>
            {!isStandard && <button className="ow-menu-row" type="button" role="menuitem" onClick={() => duplicate(p)}>Duplicate</button>}
            <button className="ow-menu-row" type="button" role="menuitem" onClick={() => choose(p.id)}>
              {chosen ? "Stop using it for Start" : "Use for Start and the record shortcut"}</button>
            {!isStandard && <button className="ow-menu-row" type="button" role="menuitem" onClick={() => remove(p)}>Delete…</button>}
          </div>}
        </div>;
      })}
      <button type="button" className="ow-stage-tile ow-profile-add" onClick={() => create()}>
        <Plus size={20} /> New profile
      </button>
    </div>
    {!!ideas.length && <>
      <strong>Ideas to start from</strong>
      <div className="ow-stage__tiles ow-profile-library">
        {ideas.map((idea, index) => <button type="button" key={idea.name} className="ow-stage-tile"
          title={idea.instructions} onClick={() => create(idea)}>
          <ProfileMark profile={{...standard, ...idea, icon: "", color: ""}} index={index} />
          <span className="ow-stage-tile__name">{idea.name}</span>
          <span className="ow-stage-tile__detail">{idea.instructions}</span>
        </button>)}
      </div>
    </>}
  </>;
}

export function ProfileTargets({ apps, typed, change }: {
  apps: string[];
  typed: string;
  change: (apps: string[], typed: string) => void;
}) {
  const input = useRef<HTMLInputElement>(null);
  const [open, setOpen] = useState(false);
  const [index, setIndex] = useState(-1);
  const parts = typed.split(",");
  const query = parts.pop()!.trim().toLowerCase();
  const chosen = appTargets(apps, parts.join(",")).map(name => name.toLowerCase());
  const choices = PROFILE_APPS.filter(name => !chosen.includes(name.toLowerCase()) && name.toLowerCase().includes(query));
  const expanded = open && choices.length > 0;
  const select = (name?: string) => {
    change(appTargets(apps, name ? [...parts, name].join(",") : typed), "");
    input.current?.focus();
    setOpen(false);
    setIndex(-1);
  };
  return <div className="ow-field">
    <label htmlFor="profile-app-target" className="ow-field__label">Use automatically in apps or sites</label>
    {!!apps.length && <div className="ow-row ow-row--wrap">
      {apps.map(name => <button key={name} type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
        aria-label={"Remove " + name} onClick={() => {
          change(apps.filter(t => t !== name), typed);
          input.current?.focus();
        }}>{name} ×</button>)}
    </div>}
    <div className="ow-row ow-row--wrap">
      <div className="ow-profile-picker">
        <input ref={input} className="ow-input" id="profile-app-target" placeholder="Gmail, Slack, notepad.exe…"
          role="combobox" autoComplete="off" aria-autocomplete="list" aria-expanded={expanded}
          aria-controls={expanded ? "profile-app-choices" : undefined}
          aria-activedescendant={expanded && index >= 0 ? "app-choice-" + index : undefined}
          value={typed} onChange={e => { change(apps, e.target.value); setOpen(true); setIndex(-1); }}
          onFocus={() => setOpen(true)} onClick={() => setOpen(true)} onBlur={() => { setOpen(false); setIndex(-1); }}
          onKeyDown={e => {
            if (e.nativeEvent.isComposing) return;
            if (e.key === "Enter") {
              e.preventDefault();
              select(expanded ? choices[index] : undefined);
            }
            if (e.key === "Escape" && open) {
              e.preventDefault();
              e.stopPropagation();
              setOpen(false);
              setIndex(-1);
            }
            if ((e.key === "ArrowDown" || e.key === "ArrowUp") && choices.length) {
              e.preventDefault();
              setOpen(true);
              const next = e.key === "ArrowDown" ? (index + 1) % choices.length : index <= 0 ? choices.length - 1 : index - 1;
              setIndex(next);
              requestAnimationFrame(() => document.getElementById("app-choice-" + next)?.scrollIntoView({ block: "nearest" }));
            }
          }} />
        {expanded && <div id="profile-app-choices" role="listbox" aria-label="Apps and websites">
          {choices.map((name, i) => <div key={name} role="option" id={"app-choice-" + i}
            aria-selected={i === index} onMouseDown={e => e.preventDefault()} onClick={() => select(name)}>
            {name}
          </div>)}
        </div>}
      </div>
      <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={!typed.trim()} onClick={() => select()}>Add</button>
    </div>
  </div>;
}

export function ProfileMark({ profile, index }: { profile: CleanupProfile; index: number }) {
  const { icon, color } = profileLook(profile, index);
  const Icon = PROFILE_ICONS[icon];
  return <Icon data-profile-color={color} style={{ color: "var(--profile)", flexShrink: 0 }} size={18} />;
}

export function ProfileAppearance({ profile, index, change }: {
  profile: CleanupProfile;
  index: number;
  change: (p: CleanupProfile) => void;
}) {
  const [open, setOpen] = useState(false);
  const { icon, color } = profileLook(profile, index);
  return <>
    <div className="ow-row ow-row--wrap ow-profile-palette">
      <button type="button" aria-label="Profile icon" title="Change the icon" aria-expanded={open}
        className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => setOpen(!open)}>
        <ProfileMark profile={profile} index={index}/><ChevronDown size={13} />
      </button>
      {PROFILE_COLORS.map(c => <button key={c} type="button" data-profile-color={c}
        aria-pressed={c === color} aria-label={"Profile color " + c} title={c}
        onClick={() => change({ ...profile, color: c })}>
        {c === color && <Check size={15} />}
      </button>)}
      {(profile.icon || profile.color) && <button type="button" className="ow-studio-link"
        onClick={() => change({ ...profile, icon: "", color: "" })}>Reset</button>}
    </div>
    {open && <div className="ow-row ow-row--wrap ow-profile-icons" role="group" aria-label="Choose profile icon">
      {Object.entries(PROFILE_ICONS).map(([key, Icon]) => (
        <button type="button" key={key} aria-label={"Icon " + key} title={key} aria-pressed={key === icon}
          className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => {
            change({ ...profile, icon: key });
            setOpen(false);
          }}><Icon size={16} /></button>
      ))}
      <button type="button" className="ow-studio-link" onClick={() => {
        change({ ...profile, icon: "" });
        setOpen(false);
      }}>Suggest from name</button>
    </div>}
  </>;
}

const sample = "um the export button does nothing the second time I click it in Chrome. can Priya take a look before Friday and let me know if she needs a recording";

export function ProfileTrial({ profile }: { profile: CleanupProfile }) {
  const [words, setWords] = useState(sample);
  const [pending, setPending] = useState(false);
  const [answer, setAnswer] = useState<{text: string; failed: boolean} | null>(null);
  const result = useRef<HTMLDivElement>(null);
  const request = useRef(0);
  useEffect(() => {
    setPending(false);
    setAnswer(null);
    return () => { request.current++; };
  }, [profile, words]);
  useEffect(() => {
    if (answer) result.current?.scrollIntoView({ block: "nearest" });
  }, [answer]);

  async function run() {
    const token = ++request.current;
    setPending(true);
    setAnswer(null);
    try {
      const text = await tryCleanupProfile(words.trim(), profile);
      if (token === request.current) setAnswer({text, failed: false});
    } catch (error) {
      if (token === request.current) setAnswer({text: String(error), failed: true});
    } finally {
      if (token === request.current) setPending(false);
    }
  }

  return <div className="ow-profile-trial">
    <label className="ow-field">
      <span className="ow-field__label">Try this draft</span>
      <textarea className="ow-textarea" rows={4} aria-label="Words to try this profile on"
        value={words} onChange={e => setWords(e.target.value)} />
    </label>
    <div className="ow-row ow-row--wrap">
      <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
        disabled={pending || !words.trim() || !profile.instructions.trim()} onClick={() => void run()}>
        {pending ? "Writing…" : "Try it"}
      </button>
      <small className="ow-muted">Sends the sample to your cleanup model. Nothing is saved.</small>
    </div>
    {answer && <div ref={result} className="ow-selectable" role={answer.failed ? "alert" : "status"}
      aria-label={answer.failed ? undefined : "What this profile wrote"}>{answer.text}</div>}
  </div>;
}
