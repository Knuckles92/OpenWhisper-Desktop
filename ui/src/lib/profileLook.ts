import {
  BookOpen, Bug, ChartNoAxesCombined, Check, FileText, Globe, List, Mail, MessageCircle,
  NotebookText, Pencil, Send, Star, Terminal, Type, Users, WandSparkles, Zap,
} from "lucide-react";
import type { CleanupProfile } from "./ipc";

export const PROFILE_COLORS = ["blue", "purple", "amber", "teal", "green"] as const;
export const PROFILE_ICONS = {
  wand: WandSparkles, mail: Mail, message: MessageCircle, send: Send, bug: Bug, check: Check,
  list: List, notes: NotebookText, file: FileText, book: BookOpen, pencil: Pencil, typography: Type,
  terminal: Terminal, bolt: Zap, users: Users, world: Globe, chart: ChartNoAxesCombined, star: Star,
};

export type ProfileIcon = keyof typeof PROFILE_ICONS;
export type ProfileColor = typeof PROFILE_COLORS[number];
export interface ProfileLook {
  icon: ProfileIcon;
  color: ProfileColor;
}

// The first matching group wins, even if its word occurs later in the name.
// Python uses ASCII letter boundaries so that "pr_2" and "E-mail" work.
const suggestions: [RegExp, ProfileIcon][] = [
  [/(?<![a-z])(?:e-?mails?|mail|letter|reply|newsletter)(?![a-z])/i, "mail"],
  [/(?<![a-z])(?:bugs?|tickets?|issues?|support|incident)(?![a-z])/i, "bug"],
  [/(?<![a-z])(?:code|commits?|prompts?|terminal|commands?|pr|dev)(?![a-z])/i, "terminal"],
  [/(?<![a-z])(?:chat|messages?|slack|teams?|discord|texts?|sms|dm|comments?)(?![a-z])/i, "message"],
  [/(?<![a-z])(?:to-?dos?|tasks?|check-?list|actions?)(?![a-z])/i, "check"],
  [/(?<![a-z])(?:notes?|bullets?|lists?|outline|agenda|minutes|summary|standup)(?![a-z])/i, "list"],
  [/(?<![a-z])(?:docs?|document|report|article|blog|post|spec|proposal)(?![a-z])/i, "file"],
  [/(?<![a-z])(?:journal|diary|story|book)(?![a-z])/i, "book"],
  [/(?<![a-z])(?:status|updates?|progress)(?![a-z])/i, "chart"],
  [/(?<![a-z])(?:translat\w*|english|spanish|french|german|japanese|portuguese)(?![a-z])/i, "world"],
];

export function profileLook(profile: Pick<CleanupProfile, "name" | "icon" | "color">, index: number): ProfileLook {
  const color = PROFILE_COLORS.find(c => c === profile.color) ?? PROFILE_COLORS[Math.max(0, index) % PROFILE_COLORS.length];
  const icon = typeof profile.icon === "string" && Object.hasOwn(PROFILE_ICONS, profile.icon)
    ? profile.icon as ProfileIcon
    : suggestions.find(([pattern]) => pattern.test(profile.name))?.[1] ?? "wand";
  return { icon, color };
}

/** A recording stores the profile name it used, even if its title is later edited. */
export function recentProfileName(sourceName?: string | null): string {
  if (!sourceName) return "";
  const marker = "Quick Record · ";
  const prefix = sourceName.indexOf(marker);
  return prefix >= 0 ? sourceName.slice(prefix + marker.length) : "";
}
