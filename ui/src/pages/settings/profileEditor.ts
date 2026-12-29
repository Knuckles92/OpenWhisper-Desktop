import type { CleanupProfile, CleanupProfileLibrary } from "../../lib/ipc";

// services/focus_context/catalog.py known_names(), independent of the user's open windows.
export const PROFILE_APPS = [
  "Airmail", "Alacritty", "Android Studio", "Arc", "Black Box", "Brave", "ChatGPT",
  "Chrome", "Chromium", "Claude", "CLion", "Confluence", "Console", "cool-retro-term",
  "Cursor", "DataGrip", "Deepin Terminal", "Discord", "Edge", "eM Client", "Emacs",
  "Evolution", "Excel", "Fastmail", "Firefox", "foot", "Geary", "Ghostty",
  "Git Bash", "GitHub", "GitLab", "Gmail", "GoLand", "Google Chat", "Google Docs",
  "Google Sheets", "Google Slides", "Guake", "Hyper", "iCloud Mail", "Instagram", "IntelliJ IDEA",
  "iTerm2", "Jira", "kitty", "Konsole", "LibreOffice", "LibreWolf", "Linear",
  "LinkedIn", "LXTerminal", "Mail", "Mailspring", "MATE Terminal", "Mattermost", "Messages",
  "Messenger", "Neovim", "Notepad", "Notepad++", "Notes", "Notion", "Obsidian",
  "OneNote", "Opera", "Outlook", "Pages", "PhpStorm", "PowerPoint", "PowerShell",
  "PowerShell ISE", "Proton Mail", "Ptyxis", "PyCharm", "QTerminal", "Rider", "Rocket.Chat",
  "RubyMine", "RustRover", "Safari", "Sakura", "Signal", "Skype", "Slack",
  "Spark", "st", "Sublime Text", "Superhuman", "Tabby", "Teams", "Telegram",
  "Terminal", "Terminator", "Terminology", "Thunderbird", "Tilda", "Tilix", "Viber",
  "Vim", "Visual Studio", "Vivaldi", "VS Code", "VSCodium", "Warp", "Webex",
  "WebStorm", "WezTerm", "WhatsApp", "Windows Terminal", "Windsurf", "Word", "Xcode",
  "Yahoo Mail", "Yakuake", "Zed", "Zen", "Zoho Mail", "Zoom", "Zulip",
];

// services/cleanup/cleanup_profiles.py PROFILE_IDEAS. Suggestions are never saved automatically.
export const PROFILE_IDEAS = [
  {
    name: "Support ticket",
    instructions: "Format the dictation as a clear support ticket with a short Title, Summary, Steps to reproduce, Expected behavior, Actual behavior, and Environment. Use numbered steps when provided. Omit sections whose information was not spoken. Keep error messages and technical details exact.",
  },
  {
    name: "Email",
    instructions: "Turn the dictation into a concise, professional email with a Subject line and a readable body. Preserve the speaker's intent and requests. Use short paragraphs. Include a recipient, greeting, or signature only when supplied; do not invent names or commitments.",
  },
  {
    name: "Chat message",
    instructions: "Write the dictation as a short, friendly chat message. Keep it casual and direct, in one or two short paragraphs. No subject line, greeting or sign-off unless one was spoken.",
  },
  {
    name: "To-do list",
    instructions: "Turn the dictation into a checklist with one task per line, each starting with a verb. Keep names, dates and deadlines with their task. Leave out anything that is not a task.",
  },
  {
    name: "Meeting notes",
    instructions: "Write the dictation as meeting notes with short bullets under Discussed, Decided and Next steps. Put the owner and date beside each next step when they were spoken. Omit empty sections.",
  },
  {
    name: "Status update",
    instructions: "Write the dictation as a brief status update with Done, Doing and Blocked. Use one short bullet per item and omit empty sections.",
  },
  {
    name: "Commit message",
    instructions: "Write the dictation as a git commit message: an imperative summary line of at most 72 characters, a blank line, then a short body saying what changed and why. Keep file, function and flag names exact.",
  },
  {
    name: "Journal entry",
    instructions: "Write the dictation as a first-person journal entry in my own voice. Fix the grammar, split it into natural paragraphs, and keep my wording and feelings. Do not summarize.",
  },
];

export function suggestedProfiles(profiles: CleanupProfile[]) {
  const names = new Set(profiles.map(p => p.name.toLowerCase()));
  return PROFILE_IDEAS.filter(idea => !names.has(idea.name.toLowerCase())).slice(0, 6);
}

export function blankProfile(): CleanupProfile {
  return { id: crypto.randomUUID(), name: "", instructions: "", hotkey: "", use_learned_rules: true };
}

export function duplicateProfile(source: CleanupProfile, profiles: CleanupProfile[]): CleanupProfile {
  const base = Array.from(source.name.trim()).slice(0, 65).join("") + " copy";
  const names = new Set(profiles.map(p => p.name.toLowerCase()));
  let name = base;
  for (let i = 2; names.has(name.toLowerCase()); i++) name = base + " " + i;
  return { ...source, id: crypto.randomUUID(), name, hotkey: "", targets: [] };
}

export interface ProfileEditor {
  saved: CleanupProfile;
  draft: CleanupProfile;
  isNew: boolean;
  app: string;
  start: boolean;
  savedStart: boolean;
}

export function openProfile(profile: CleanupProfile, selectedId: string, isNew = false, duplicate = false): ProfileEditor {
  const start = profile.id === selectedId;
  const saved = duplicate ? { ...blankProfile(), id: profile.id } : profile;
  return { saved, draft: profile, isNew, app: "", savedStart: start, start };
}

export function appTargets(names: string[] = [], typed = "") {
  const unique = new Map<string, string>();
  for (const name of [...names, ...typed.split(",")]) {
    const clean = name.trim();
    if (clean && !unique.has(clean.toLowerCase())) unique.set(clean.toLowerCase(), clean);
  }
  return [...unique.values()];
}

export function profileToSave({ draft, app }: ProfileEditor) {
  return {
    ...draft, name: draft.name.trim(), instructions: draft.instructions.trim(),
    targets: appTargets(draft.targets, app),
  };
}

export function dirtyProfile(editor: ProfileEditor) {
  const { saved, start, savedStart } = editor;
  const p = profileToSave(editor);
  return start !== savedStart || p.name !== saved.name || p.instructions !== saved.instructions ||
    p.hotkey !== saved.hotkey || p.use_learned_rules !== saved.use_learned_rules ||
    (p.color || "") !== (saved.color || "") || (p.icon || "") !== (saved.icon || "") ||
    JSON.stringify(p.targets) !== JSON.stringify(saved.targets ?? []);
}

/** Follow Hotkeys and Quick Record without discarding unrelated draft edits. */
export function refreshProfile(editor: ProfileEditor | null, library: CleanupProfileLibrary) {
  if (!editor || editor.isNew) return editor;
  const saved = library.profiles.find(p => p.id === editor.saved.id);
  if (!dirtyProfile(editor)) {
    if (!saved) return null;
    const next = openProfile(saved, library.selectedId);
    return dirtyProfile({ ...next, draft: editor.draft, start: editor.start }) ? next : editor;
  }
  const savedStart = editor.saved.id === library.selectedId;
  if (!saved || (saved.hotkey === editor.saved.hotkey && savedStart === editor.savedStart)) return editor;
  return {
    ...editor,
    start: editor.start === editor.savedStart ? savedStart : editor.start,
    savedStart,
    saved: { ...editor.saved, hotkey: saved.hotkey },
    draft: editor.draft.hotkey === editor.saved.hotkey
      ? { ...editor.draft, hotkey: saved.hotkey } : editor.draft,
  };
}
