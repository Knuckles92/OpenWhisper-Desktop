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
  ja: "Japanese",
  ko: "Korean",
  zh: "Chinese",
  ar: "Arabic",
  hi: "Hindi",
  uk: "Ukrainian",
  tr: "Turkish",
  he: "Hebrew",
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

export function formatLanguageLabel(code: string): string {
  const key = code.trim().toLowerCase();
  return LANGUAGE_DISPLAY_NAMES[key] ?? code.toUpperCase();
}
