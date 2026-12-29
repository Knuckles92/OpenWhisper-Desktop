import type {
  ApiKeyStatus,
  AppSettings,
  AppSettingsPatch,
  BackupStatus,
  ComponentInfo,
  CoreSettings,
  DiagnosticsSummary,
  DownloadProgressEvent,
  RemoteStatusInfo,
  RuntimeStatus,
  ServerStatuses,
  SpeechModelInfo,
  UpdateCheckResult,
} from "../../lib/ipc";

export type SettingsNotifyKind = "info" | "success" | "warning" | "error";

export type SettingsDestinationId =
  | "overview"
  // Dictation
  | "recording"
  | "voice_model"
  | "cleanup"
  | "remote_engine"
  | "walkthroughs"
  // Personalize
  | "dictionary"
  | "snippets"
  | "styles"
  | "cleanup_rules"
  | "cleanup_profiles"
  | "commands"
  // Automate
  | "actions"
  | "hooks"
  | "plugins"
  | "mcp"
  // Meeting Mode
  | "meeting_voice"
  | "meeting_calls"
  | "meeting_intelligence"
  | "meeting_fast"
  | "meeting_after"
  | "meeting_dashboard"
  // Models & Storage
  | "downloads"
  | "storage"
  | "host_mode"
  | "backup"
  // App
  | "general"
  | "appearance"
  | "hotkeys"
  | "api_keys"
  | "advanced";

export type SettingsChapterId =
  | "dictation"
  | "personalize"
  | "automate"
  | "meetings"
  | "models_storage"
  | "app";

export interface SettingsDestinationMeta {
  id: SettingsDestinationId;
  chapter: SettingsChapterId | null;
  chapterLabel: string;
  label: string;
  title: string;
  subtitle: string;
  keywords: string[];
  settingTitles: string[];
}

export interface SettingsChapterMeta {
  id: SettingsChapterId;
  label: string;
  destinations: SettingsDestinationId[];
}

export const SETTINGS_CHAPTERS: ReadonlyArray<SettingsChapterMeta> = [
  {
    id: "dictation",
    label: "Dictation",
    destinations: ["recording", "voice_model", "cleanup", "remote_engine", "walkthroughs"],
  },
  {
    id: "personalize",
    label: "Personalize",
    destinations: [
      "dictionary",
      "snippets",
      "styles",
      "cleanup_rules",
      "cleanup_profiles",
      "commands",
    ],
  },
  {
    id: "automate",
    label: "Automate",
    destinations: ["actions", "hooks", "plugins", "mcp"],
  },
  {
    id: "meetings",
    label: "Meeting Mode",
    destinations: [
      "meeting_voice",
      "meeting_calls",
      "meeting_intelligence",
      "meeting_fast",
      "meeting_after",
      "meeting_dashboard",
    ],
  },
  {
    id: "models_storage",
    label: "Models & storage",
    destinations: ["downloads", "storage", "host_mode", "backup"],
  },
  {
    id: "app",
    label: "App",
    destinations: ["general", "appearance", "hotkeys", "api_keys", "advanced"],
  },
];

export const SETTINGS_DESTINATIONS: ReadonlyArray<SettingsDestinationMeta> = [
  {
    id: "overview",
    chapter: null,
    chapterLabel: "",
    label: "Home",
    title: "Home",
    subtitle: "Quick status and the settings people change most often.",
    keywords: ["home", "overview", "summary", "privacy", "status", "guided setup", "stats"],
    settingTitles: [
      "New in OpenWhisper",
      "Stays on this computer",
      "Leaves this computer, only when used",
      "Storage summary",
    ],
  },
  // ── Chapter 1: Dictation ───────────────────────────────────────────────────
  {
    id: "recording",
    chapter: "dictation",
    chapterLabel: "DICTATION",
    label: "Recording",
    title: "Recording",
    subtitle: "Microphone, saved audio retention, and the live preview.",
    keywords: [
      "microphone",
      "mic",
      "audio",
      "input",
      "backup",
      "fallback",
      "vad",
      "DC offset",
      "speaker bleed",
      "echo cancel",
      "retention",
      "live preview",
      "cancel system audio",
      "recordings",
    ],
    settingTitles: [
      "Preferred microphone",
      "If it's unplugged, use",
      "Live input check",
      "Real-time transcription preview",
      "Voice Activity Detection (VAD)",
      "Echo cancellation",
      "Microphone DC filter",
      "Keep recordings",
    ],
  },
  {
    id: "voice_model",
    chapter: "dictation",
    chapterLabel: "DICTATION",
    label: "Voice model",
    title: "Voice model",
    subtitle: "The transcription engine used by Quick Record, hotkey dictation, and uploaded files.",
    keywords: [
      "engine",
      "parakeet",
      "nemo",
      "speech",
      "model",
      "cuda",
      "vulkan",
      "cpu",
      "gpu",
      "language",
      "openai",
      "whisper",
    ],
    settingTitles: [
      "Recording engine",
      "Speech service",
      "Cloud model",
      "Transcription server URL",
      "Compute device",
      "Active speech model",
      "Languages I dictate in",
      "On this computer",
    ],
  },
  {
    id: "cleanup",
    chapter: "dictation",
    chapterLabel: "DICTATION",
    label: "AI cleanup",
    title: "AI cleanup",
    subtitle: "Polish punctuation, filler words, and formatting after transcription.",
    keywords: [
      "ai",
      "cleanup",
      "llm",
      "prompt",
      "light",
      "medium",
      "high",
      "custom",
      "claude code",
      "codex",
      "installed agent",
      "openrouter",
      "openai",
      "anthropic",
    ],
    settingTitles: [
      "Clean up transcripts with AI",
      "Cleanup level",
      "Cleanup runner & installed agents",
      "Cleanup model",
      "Custom prompt (optional)",
    ],
  },
  {
    id: "remote_engine",
    chapter: "dictation",
    chapterLabel: "DICTATION",
    label: "Remote engine",
    title: "Remote engine",
    subtitle: "Let a faster computer do the work, or share this one with computers you pair.",
    keywords: [
      "remote",
      "host",
      "pair",
      "sas",
      "tailscale",
      "lan",
      "tls",
      "transfer",
      "bring back",
      "jobs",
      "send all",
      "pairing code",
      "share this computer",
      "meeting speech",
      "host port",
      "recover stored records",
      "gpu",
    ],
    settingTitles: [
      "Use another computer",
      "Share this computer",
      "Find a computer",
      "Paired host",
      "Which computer does each job?",
      "Copy existing records",
      "Add a computer with a pairing code",
      "Create an invite",
      "Manage models",
      "Connection port",
      "Pair my Tailscale computers without a code",
      "Read-only MCP session",
      "Stored records",
      "Share this computer's engine",
      "Paired computers",
    ],
  },
  {
    id: "walkthroughs",
    chapter: "dictation",
    chapterLabel: "DICTATION",
    label: "Walkthroughs",
    title: "Walkthroughs",
    subtitle: "Shortcuts, default export copy, document options, and AI write-up.",
    keywords: ["walkthrough", "screenshot", "pdf", "docx", "markdown", "write-up", "snap", "capture"],
    settingTitles: [
      "Walkthrough shortcuts",
      "Default copy",
      "Document title & paper size",
      "Write it up with an AI agent",
    ],
  },
  // ── Chapter 2: Personalize ─────────────────────────────────────────────────
  {
    id: "dictionary",
    chapter: "personalize",
    chapterLabel: "PERSONALIZE",
    label: "Dictionary",
    title: "Dictionary",
    subtitle: "Custom spellings, product names, and domain vocabulary.",
    keywords: ["dictionary", "words", "spelling", "names", "vocabulary", "jargon", "pronunciation"],
    settingTitles: [
      "Add a word",
      "Your words",
      "Steer the speech model",
      "Learn from my corrections",
    ],
  },
  {
    id: "snippets",
    chapter: "personalize",
    chapterLabel: "PERSONALIZE",
    label: "Snippets",
    title: "Snippets",
    subtitle: "Say a short trigger phrase to insert reusable templates, links, or checklists.",
    keywords: ["snippets", "templates", "trigger", "expand", "shortcuts", "boilerplate"],
    settingTitles: ["Expand snippets as you dictate", "Your snippets"],
  },
  {
    id: "styles",
    chapter: "personalize",
    chapterLabel: "PERSONALIZE",
    label: "Apps & styles",
    title: "Apps & styles",
    subtitle: "Adapt tone and formatting automatically based on the active application.",
    keywords: ["styles", "tone", "apps", "slack", "email", "formal", "casual", "cursor", "awareness"],
    settingTitles: [
      "Know which app I'm dictating into",
      "Read text near the cursor",
      "Never read from",
      "Match tone to each app",
      "Choose apps for each style",
    ],
  },
  {
    id: "cleanup_rules",
    chapter: "personalize",
    chapterLabel: "PERSONALIZE",
    label: "Learned rules",
    title: "Learned rules",
    subtitle: "Always-on instructions and corrections applied during AI cleanup.",
    keywords: ["learned rules", "cleanup rules", "teach", "instructions", "corrections", "formatting"],
    settingTitles: ["Teach a new rule", "Your rules"],
  },
  {
    id: "cleanup_profiles",
    chapter: "personalize",
    chapterLabel: "PERSONALIZE",
    label: "Profiles",
    title: "Cleanup profiles",
    subtitle: "Dedicated output formats and shortcuts for email, tickets, or notes.",
    keywords: ["profiles", "cleanup profiles", "templates", "starter", "email", "ticket", "shortcut"],
    settingTitles: ["Profile library", "Output instructions", "Profile recording shortcut"],
  },
  {
    id: "commands",
    chapter: "personalize",
    chapterLabel: "PERSONALIZE",
    label: "Commands",
    title: "Command Mode",
    subtitle: "Rewrite selected text by voice or run saved transforms.",
    keywords: ["command mode", "commands", "transforms", "rewrite", "selection", "edit"],
    settingTitles: [
      "Command Mode shortcut",
      "Write new text when nothing is selected",
      "Transforms",
      "Profile shortcuts",
    ],
  },
  // ── Chapter 3: Automate ────────────────────────────────────────────────────
  {
    id: "actions",
    chapter: "automate",
    chapterLabel: "AUTOMATE",
    label: "Actions",
    title: "Actions",
    subtitle: "Send what you say to a chat, your agent, or your own tools.",
    keywords: ["actions", "route by voice", "voice trigger", "preset", "run program", "open url"],
    settingTitles: [
      "Agent hotkey",
      "Your actions",
      "Choose a starting point",
      "Route by voice",
      "Route by voice shortcut",
    ],
  },
  {
    id: "hooks",
    chapter: "automate",
    chapterLabel: "AUTOMATE",
    label: "Hooks",
    title: "Hooks & filters",
    subtitle: "Signed webhooks, external programs, and text filters triggered by OpenWhisper events.",
    keywords: ["hooks", "webhooks", "hmac", "programs", "filters", "send test", "events"],
    settingTitles: ["Webhooks", "Programs", "Text filters"],
  },
  {
    id: "plugins",
    chapter: "automate",
    chapterLabel: "AUTOMATE",
    label: "Plugins (beta)",
    title: "Plugins (beta)",
    subtitle: "Add your own or shared Python code to change dictated words and respond to events.",
    keywords: ["plugins", "extensions", "beta", "safe mode", "github"],
    settingTitles: ["Add a plugin", "Installed plugins"],
  },
  {
    id: "mcp",
    chapter: "automate",
    chapterLabel: "AUTOMATE",
    label: "API & MCP",
    title: "MCP & API",
    subtitle: "Connect an assistant on this computer and choose what it can access.",
    keywords: [
      "mcp",
      "api",
      "claude",
      "cursor",
      "chatgpt",
      "loopback",
      "8767",
      "8766",
      "history api",
      "paired host mcp",
      "read app preferences",
      "preference changes",
      "permissions",
    ],
    settingTitles: [
      "Local MCP Server Session",
      "Paired host MCP",
      "Connection",
      "Permissions",
      "History API (:8766)",
    ],
  },
  // ── Chapter 4: Meeting Mode ────────────────────────────────────────────────
  {
    id: "meeting_voice",
    chapter: "meetings",
    chapterLabel: "MEETING MODE",
    label: "Voice & speakers",
    title: "Meeting audio & voice",
    subtitle: "Meeting speech engine, remote host choice, and speaker identification.",
    keywords: ["meeting", "voice", "speakers", "diarization", "wespeaker", "loopback", "separate engine"],
    settingTitles: [
      "Speech engine for meetings",
      "Runs on",
      "Meeting speech model",
      "Test connection",
      "Spoken language",
      "Speaker identification",
    ],
  },
  {
    id: "meeting_calls",
    chapter: "meetings",
    chapterLabel: "MEETING MODE",
    label: "Call detection",
    title: "Call detection",
    subtitle: "Detect active voice and video calls and offer to record automatically.",
    keywords: ["call detection", "zoom", "teams", "meet", "check-in", "automatic"],
    settingTitles: [
      "When a call is detected",
      "Stop recording automatically after calls",
      "Meeting check-in",
      "Apps & call sites",
    ],
  },
  {
    id: "meeting_intelligence",
    chapter: "meetings",
    chapterLabel: "MEETING MODE",
    label: "Intelligence",
    title: "Meeting AI & insights",
    subtitle: "Notes, Q&A model, and what the meeting assistant is allowed to search.",
    keywords: ["meeting ai", "insights", "notes", "summary", "past recall", "knowledge folder", "llm"],
    settingTitles: [
      "Built-in meeting notes",
      "Insights model",
      "Search past transcripts",
      "Search a knowledge folder",
    ],
  },
  {
    id: "meeting_fast",
    chapter: "meetings",
    chapterLabel: "MEETING MODE",
    label: "Fast judgments",
    title: "Fast Judgments",
    subtitle: "Low-latency checks during live meetings for topic shifts, open questions, and highlights.",
    keywords: ["fast judgments", "typesafe", "live checks", "pulses", "topic", "citations", "experimental"],
    settingTitles: [
      "Judge route",
      "Live checks",
      "Semantic topic changes",
      "Spoken instructions",
      "Open questions radar",
      "Live highlight pulses",
    ],
  },
  {
    id: "meeting_after",
    chapter: "meetings",
    chapterLabel: "MEETING MODE",
    label: "After the meeting",
    title: "After a meeting",
    subtitle: "End-of-meeting re-transcription, cleanup, final report, and report views.",
    keywords: ["after meeting", "final report", "re-transcribe", "ribbon", "brief", "signal"],
    settingTitles: [
      "Re-transcribe the full recording",
      "Clean up the transcript with the LLM",
      "Write the final report",
      "Review uncertain insights at the end",
      "Report views",
    ],
  },
  {
    id: "meeting_dashboard",
    chapter: "meetings",
    chapterLabel: "MEETING MODE",
    label: "Dashboard",
    title: "Meeting dashboard",
    subtitle: "Local browser view for live meeting transcripts, notes, and shared LAN access.",
    keywords: ["dashboard", "browser", "localhost", "lan", "port", "http", "share"],
    settingTitles: [
      "Share meetings in browser",
      "Who can open the dashboard",
      "Dashboard port",
    ],
  },
  // ── Chapter 5: Models & storage ────────────────────────────────────────────
  {
    id: "downloads",
    chapter: "models_storage",
    chapterLabel: "MODELS & STORAGE",
    label: "Models & engines",
    title: "Downloads & runtimes",
    subtitle: "Speech models and optional runtime components, downloaded on demand.",
    keywords: [
      "downloads",
      "runtimes",
      "components",
      "parakeet",
      "nemo",
      "cuda",
      "cpu",
      "huggingface",
      "offline",
      "adopt",
      "restart",
    ],
    settingTitles: [
      "Speech models",
      "Components & runtimes",
      "Manage host models",
      "Adopt existing OpenWhisper models",
      "When a model is missing from this computer",
    ],
  },
  {
    id: "storage",
    chapter: "models_storage",
    chapterLabel: "MODELS & STORAGE",
    label: "Save folders",
    title: "Save folders",
    subtitle: "Where OpenWhisper stores recordings, meetings, walkthroughs, and models.",
    keywords: ["storage", "folders", "directory", "path", "disk", "recordings", "data root"],
    settingTitles: ["Main save folder", "Individual folders", "Host Mode client folders"],
  },
  {
    id: "host_mode",
    chapter: "models_storage",
    chapterLabel: "MODELS & STORAGE",
    label: "Host Mode",
    title: "Host Mode",
    subtitle: "Overview of shared speech engine capacity, storage quotas, and paired clients.",
    keywords: ["host mode", "clients", "quota", "capacity", "server", "storage", "folder", "move", "paired computer"],
    settingTitles: ["Host overview", "Primarily use this computer as a host", "View host stats", "Keep records from paired computers", "Host save folders", "Recover stored records", "Paired clients", "Hide device names in shared stats"],
  },
  {
    id: "backup",
    chapter: "models_storage",
    chapterLabel: "MODELS & STORAGE",
    label: "Backup & restore",
    title: "Backup & data",
    subtitle: "Local .owbackup archives, schedule calendar, sanitized restore, and OpenWhisper import.",
    keywords: [
      "backup",
      "restore",
      "owbackup",
      "fvbackup",
      "schedule",
      "calendar",
      "import",
      "reset",
      "sanitizer",
    ],
    settingTitles: [
      "Back up local data",
      "Schedule",
      "Inspect and restore",
      "Import OpenWhisper data",
      "Reset all settings",
    ],
  },
  // ── Chapter 6: App ─────────────────────────────────────────────────────────
  {
    id: "general",
    chapter: "app",
    chapterLabel: "APP",
    label: "General",
    title: "General",
    subtitle: "Auto-paste, clipboard behavior, system tray, launch at login, and software updates.",
    keywords: [
      "general",
      "auto paste",
      "clipboard",
      "restore clipboard",
      "tray",
      "login",
      "startup",
      "updates",
      "beta",
    ],
    settingTitles: [
      "Paste into the active window",
      "Restore the clipboard after pasting",
      "Copy to the clipboard",
      "Minimize to the system tray on close",
      "Launch at login",
      "Check for updates automatically",
      "Notify me about updates",
      "Get beta updates",
    ],
  },
  {
    id: "appearance",
    chapter: "app",
    chapterLabel: "APP",
    label: "Appearance",
    title: "Appearance & overlay",
    subtitle: "Theme, font scale, accent color, and the voice-reactive floating recording overlay.",
    keywords: [
      "appearance",
      "theme",
      "dark",
      "light",
      "system",
      "font",
      "scale",
      "overlay",
      "look",
      "ribbon",
      "bars",
      "aurora",
      "ocean",
      "live preview",
    ],
    settingTitles: [
      "Theme",
      "Font size",
      "Accent color",
      "Recording overlay",
      "Show on the overlay",
      "Live preview layout",
      "Live preview text size",
    ],
  },
  {
    id: "hotkeys",
    chapter: "app",
    chapterLabel: "APP",
    label: "Hotkeys",
    title: "Hotkeys",
    subtitle: "Global keyboard & side-mouse shortcuts, push-to-talk vs toggle, and conflict checks.",
    keywords: [
      "hotkeys",
      "shortcuts",
      "keybindings",
      "push to talk",
      "toggle",
      "double-tap",
      "mouse4",
      "mouse5",
      "record hotkey",
    ],
    settingTitles: [
      "Enable global hotkeys",
      "Record hotkey",
      "How the record hotkey activates",
      "Command Mode",
      "Meeting Mode",
      "Walkthrough shortcuts",
      "Reset to defaults",
    ],
  },
  {
    id: "api_keys",
    chapter: "app",
    chapterLabel: "APP",
    label: "API keys",
    title: "API keys",
    subtitle: "Encrypted provider credentials stored strictly in your OS keyring / Credential Manager.",
    keywords: [
      "api keys",
      "credentials",
      "keyring",
      "openai",
      "anthropic",
      "openrouter",
      "google",
      "gemini",
      "groq",
      "typesafe",
      "secret",
    ],
    settingTitles: ["Credential", "Add or replace a key", "Save key", "Test", "Remove saved key"],
  },
  {
    id: "advanced",
    chapter: "app",
    chapterLabel: "APP",
    label: "Developer options",
    title: "Developer options",
    subtitle: "Meeting re-transcription safeguards, developer mode, and runtime diagnostics.",
    keywords: ["developer", "advanced", "diagnostics", "debug", "logs", "re-transcription", "schema"],
    settingTitles: [
      "Keep the live transcript if re-transcription is much shorter",
      "Developer mode",
      "Diagnostics summary",
    ],
  },
];

const DESTINATION_BY_ID = new Map<SettingsDestinationId, SettingsDestinationMeta>(
  SETTINGS_DESTINATIONS.map((d) => [d.id, d])
);

const LEGACY_DESTINATION_ALIASES: Record<string, SettingsDestinationId> = {
  home: "overview",
  overview: "overview",
  audio: "recording",
  mic: "recording",
  recording: "recording",
  engine: "voice_model",
  models: "voice_model",
  voice_model: "voice_model",
  ai: "cleanup",
  cleanup: "cleanup",
  remote: "remote_engine",
  remote_engine: "remote_engine",
  walkthrough: "walkthroughs",
  walkthroughs: "walkthroughs",
  personalize: "dictionary",
  dictionary: "dictionary",
  snippets: "snippets",
  styles: "styles",
  rules: "cleanup_rules",
  learned_rules: "cleanup_rules",
  cleanup_rules: "cleanup_rules",
  profiles: "cleanup_profiles",
  cleanup_profiles: "cleanup_profiles",
  new_cleanup_profile: "cleanup_profiles",
  commands: "commands",
  command_mode: "commands",
  actions: "actions",
  hooks: "hooks",
  webhooks: "hooks",
  plugins: "plugins",
  automation: "mcp",
  mcp: "mcp",
  meetings: "meeting_intelligence",
  meeting_ai: "meeting_intelligence",
  meeting_voice: "meeting_voice",
  meeting_calls: "meeting_calls",
  meeting_intelligence: "meeting_intelligence",
  meeting_fast: "meeting_fast",
  meeting_after: "meeting_after",
  meeting_dashboard: "meeting_dashboard",
  downloads: "downloads",
  remote_models: "downloads",
  runtimes: "downloads",
  storage: "storage",
  host_mode: "host_mode",
  backup: "backup",
  updates: "general",
  general: "general",
  appearance: "appearance",
  overlay: "appearance",
  hotkeys: "hotkeys",
  api_keys: "api_keys",
  keys: "api_keys",
  advanced: "advanced",
  developer: "advanced",
};

export function settingsProfileId(raw?: string): string | undefined {
  const prefix = "cleanup_profiles/";
  return raw?.startsWith(prefix) ? raw.slice(prefix.length) || undefined : undefined;
}

export function resolveSettingsDestination(raw?: string): SettingsDestinationId {
  if (settingsProfileId(raw)) return "cleanup_profiles";
  if (!raw) return "overview";
  const key = raw.trim().toLowerCase().replace(/[\s-]+/g, "_");
  return LEGACY_DESTINATION_ALIASES[key] ?? "overview";
}

const CLIENT_PAGES: Partial<Record<SettingsDestinationId, Partial<SettingsDestinationMeta>>> = {
  voice_model: {
    subtitle: "Use a paired host or a speech API for dictation.",
    keywords: ["speech", "api", "host", "remote"],
    settingTitles: ["Recording engine", "Speech service", "Cloud model", "Transcription server URL",
      "Manage host models", "Configure remote engine", "Manage API keys"],
  },
  remote_engine: {
    subtitle: "Pair a host and choose which jobs it handles.",
    keywords: ["remote", "host", "pair", "tailscale", "lan", "transfer", "jobs", "send all", "pairing code", "meeting speech"],
    settingTitles: ["Find a computer", "Paired host", "Which computer does each job?", "Copy existing records"],
  },
  downloads: {
    label: "Host models & engines",
    title: "Host models & engines",
    subtitle: "Manage speech models on your paired computer.",
    keywords: ["downloads", "runtimes", "remote", "host"],
    settingTitles: ["Speech models", "Manage host models", "Connect to a host"],
  },
  storage: { settingTitles: ["Main save folder", "Individual folders"] },
  meeting_voice: {
    keywords: ["meeting", "voice", "speakers", "diarization", "loopback", "remote"],
    settingTitles: ["Speech engine for meetings", "Configure remote engine", "Test connection", "Spoken language", "Speaker identification"],
  },
  host_mode: {
    subtitle: "Sharing this computer requires the full edition of OpenWhisper.",
    keywords: ["host mode", "client edition"],
    settingTitles: [],
  },
};

export function getDestinationMeta(id: SettingsDestinationId, clientOnly = false): SettingsDestinationMeta {
  const meta = DESTINATION_BY_ID.get(id) ?? SETTINGS_DESTINATIONS[0];
  return clientOnly && CLIENT_PAGES[id] ? { ...meta, ...CLIENT_PAGES[id] } : meta;
}

export interface SettingsSearchHit {
  kind: "setting" | "destination" | "model";
  target?: `model:${string}` | `component:${string}`;
  destination: SettingsDestinationId;
  title: string;
  subtitle: string;
  badge?: string;
  badgeTone?: "success" | "accent" | "neutral";
}

export function searchSettingsIndex(
  query: string,
  models: ReadonlyArray<SpeechModelInfo>,
  components: ReadonlyArray<ComponentInfo>,
  clientOnly = false
): {
  settings: SettingsSearchHit[];
  models: SettingsSearchHit[];
  help: SettingsSearchHit[];
} {
  const q = query.trim().toLowerCase();
  if (!q) {
    return { settings: [], models: [], help: [] };
  }

  const settingHits: SettingsSearchHit[] = [];
  const helpHits: SettingsSearchHit[] = [];

  for (const {id} of SETTINGS_DESTINATIONS) {
    const dest = getDestinationMeta(id, clientOnly);
    const labelMatch = dest.label.toLowerCase().includes(q) || dest.title.toLowerCase().includes(q);
    if (labelMatch) {
      settingHits.push({
        kind: "destination",
        destination: dest.id,
        title: dest.title,
        subtitle: dest.chapterLabel ? `${dest.chapterLabel} · ${dest.subtitle}` : dest.subtitle,
      });
    }
    for (const sTitle of dest.settingTitles) {
      if (sTitle.toLowerCase().includes(q) && !labelMatch) {
        settingHits.push({
          kind: "setting",
          destination: dest.id,
          title: sTitle,
          subtitle: `${dest.title} — ${dest.subtitle}`,
        });
      }
    }
    const kwMatch =
      dest.subtitle.toLowerCase().includes(q) ||
      dest.keywords.some((kw) => kw.toLowerCase().includes(q));
    if (kwMatch && !labelMatch) {
      helpHits.push({
        kind: "destination",
        destination: dest.id,
        title: dest.title,
        subtitle: dest.subtitle,
      });
    }
  }

  const modelHits: SettingsSearchHit[] = [];
  for (const m of clientOnly ? [] : models) {
    if (
      m.name.toLowerCase().includes(q) ||
      m.family.toLowerCase().includes(q) ||
      m.description.toLowerCase().includes(q) ||
      m.languages.toLowerCase().includes(q)
    ) {
      modelHits.push({
        kind: "model",
        target: `model:${m.id}`,
        destination: "downloads",
        title: m.name,
        subtitle: `${m.languages} · ${m.description}`,
        badge: m.active ? "Active" : m.installed ? "Downloaded" : `${m.sizeMb} MB`,
        badgeTone: m.active ? "accent" : m.installed ? "success" : "neutral",
      });
    }
  }
  for (const c of clientOnly ? [] : components) {
    if (c.kind !== "model" && (c.name.toLowerCase().includes(q) || c.detail.toLowerCase().includes(q))) {
      modelHits.push({
        kind: "model",
        target: `component:${c.id}`,
        destination: "downloads",
        title: c.name,
        subtitle: c.detail,
        badge: c.status === "installed" ? "Installed" : c.status,
        badgeTone: c.status === "installed" ? "success" : "neutral",
      });
    }
  }

  // Deduplicate settings hits by destination+title
  const seen = new Set<string>();
  const dedupSettings = settingHits.filter((h) => {
    const k = `${h.destination}:${h.title}`;
    if (seen.has(k)) return false;
    seen.add(k);
    return true;
  });

  return {
    settings: dedupSettings.slice(0, 6),
    models: modelHits.slice(0, 5),
    help: helpHits.slice(0, 3),
  };
}

export interface SettingsSharedContext {
  clientOnly?: boolean;
  backup: BackupStatus | null;
  setBackup: (next: BackupStatus) => void;
  settings: AppSettings;
  onUpdateSettings: (patch: AppSettingsPatch) => Promise<void>;
  /** Settings edited by schema key, and the write that saves them. */
  core: CoreSettings;
  onPatchCore: (patch: Partial<CoreSettings>) => Promise<void>;
  onResetSettings: () => Promise<void>;
  onOpenGuidedSetup: () => void;
  onOpenStats: () => void;
  hostMode?: boolean;
  onToggleHostMode?: () => void;
  onOpenHostStats?: () => void;
  onNavigate: (dest: SettingsDestinationId, target?: string) => void;
  onNotify: (kind: SettingsNotifyKind, message: string) => void;
  // Shared live hardware & backend snapshot
  models: SpeechModelInfo[];
  runtime: RuntimeStatus | null;
  components: ComponentInfo[];
  downloadProgress: Record<string, DownloadProgressEvent>;
  remoteStatus: RemoteStatusInfo | null;
  serverStatuses: ServerStatuses | null;
  apiKeyStatuses: ApiKeyStatus[];
  updateInfo: UpdateCheckResult | null;
  diagnostics: DiagnosticsSummary | null;
  refreshAll: () => Promise<void>;
  setRemoteStatus: (next: RemoteStatusInfo) => void;
  setServerStatuses: (next: ServerStatuses) => void;
  setApiKeyStatuses: (next: ApiKeyStatus[]) => void;
  setComponents: (next: ComponentInfo[]) => void;
  setModels: (next: SpeechModelInfo[]) => void;
  setUpdateInfo: (next: UpdateCheckResult) => void;
  onOpenRemoteModal: () => void;
  onRequestComponentDownload: (comp: ComponentInfo) => void;
  onRemoveComponent: (comp: ComponentInfo) => Promise<void>;
  componentBusy: Record<string, boolean>;
}
