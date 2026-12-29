const LANGUAGE_DISPLAY_NAMES: Record<string, string> = {
  auto: "Auto-detect",
  en: "English",
  es: "Spanish",
  fr: "French",
  de: "German",
  it: "Italian",
  pt: "Portuguese",
  nl: "Dutch",
  pl: "Polish",
  ru: "Russian",
  uk: "Ukrainian",
  tr: "Turkish",
  ar: "Arabic",
  he: "Hebrew",
  hi: "Hindi",
  zh: "Chinese",
  ja: "Japanese",
  ko: "Korean",
  vi: "Vietnamese",
  th: "Thai",
  id: "Indonesian",
  sv: "Swedish",
  da: "Danish",
  no: "Norwegian",
  fi: "Finnish",
  cs: "Czech",
  el: "Greek",
  ro: "Romanian",
  hu: "Hungarian",
};

// Meetings have their own language preference, independent of the currently
// selected dictation engine's supported subset.
export const MEETING_LANGUAGES = Object.entries(LANGUAGE_DISPLAY_NAMES).map(([code, name]) => ({
  code, label: code === "auto" ? "Detect automatically" : name,
}));

export function formatLanguageLabel(code: string): string {
  const key = code.trim().toLowerCase();
  return LANGUAGE_DISPLAY_NAMES[key] ?? code.toUpperCase();
}
