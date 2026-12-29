import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import type { AccentPreset, FontScalePercent, ThemeMode } from "../lib/ipc";
import "./tokens.css";
import "./global.css";

export type ResolvedTheme = "dark" | "light";

export interface ThemeContextValue {
  themeMode: ThemeMode;
  resolvedTheme: ResolvedTheme;
  accent: AccentPreset;
  fontScale: FontScalePercent;
  setThemeMode: (mode: ThemeMode) => void;
  setAccent: (accent: AccentPreset) => void;
  setFontScale: (scale: FontScalePercent) => void;
  cycleThemeMode: () => void;
}

const ThemeContext = createContext<ThemeContextValue | null>(null);

export const ACCENT_PRESETS: ReadonlyArray<{
  id: AccentPreset;
  label: string;
  swatch: string;
}> = [
  { id: "blue", label: "System Blue", swatch: "#0a84ff" },
  { id: "indigo", label: "Indigo", swatch: "#5e5ce6" },
  { id: "violet", label: "Violet", swatch: "#bf5af2" },
  { id: "emerald", label: "Emerald", swatch: "#28c76f" },
  { id: "amber", label: "Amber", swatch: "#ff9f0a" },
  { id: "rose", label: "Rose", swatch: "#ff375f" },
];

export const FONT_SCALE_OPTIONS: ReadonlyArray<{
  value: FontScalePercent;
  label: string;
}> = [
  { value: 90, label: "90%" },
  { value: 100, label: "100%" },
  { value: 115, label: "115%" },
  { value: 130, label: "130%" },
];

function getSystemTheme(): ResolvedTheme {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return "dark";
  }
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

export interface ThemeProviderProps {
  initialThemeMode?: ThemeMode;
  initialAccent?: AccentPreset;
  initialFontScale?: FontScalePercent;
  onThemeChange?: (patch: {
    themeMode?: ThemeMode;
    accentColor?: AccentPreset;
    fontScale?: FontScalePercent;
  }) => void;
  children: ReactNode;
}

export function ThemeProvider({
  initialThemeMode = "dark",
  initialAccent = "blue",
  initialFontScale = 100,
  onThemeChange,
  children,
}: ThemeProviderProps) {
  const [themeMode, setThemeModeState] = useState<ThemeMode>(initialThemeMode);
  const [accent, setAccentState] = useState<AccentPreset>(initialAccent);
  const [fontScale, setFontScaleState] = useState<FontScalePercent>(initialFontScale);
  const [systemTheme, setSystemTheme] = useState<ResolvedTheme>(getSystemTheme);

  // Sync when persisted settings hydrate from Rust/IPC
  useEffect(() => {
    setThemeModeState(initialThemeMode);
  }, [initialThemeMode]);

  useEffect(() => {
    setAccentState(initialAccent);
  }, [initialAccent]);

  useEffect(() => {
    setFontScaleState(initialFontScale);
  }, [initialFontScale]);

  // Listen for OS color-scheme changes while in "system" mode
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const listener = (e: MediaQueryListEvent) => {
      setSystemTheme(e.matches ? "dark" : "light");
    };
    setSystemTheme(mq.matches ? "dark" : "light");
    mq.addEventListener("change", listener);
    return () => mq.removeEventListener("change", listener);
  }, []);

  const resolvedTheme: ResolvedTheme =
    themeMode === "system" ? systemTheme : themeMode;

  useEffect(() => {
    const root = document.documentElement;
    root.setAttribute("data-theme", resolvedTheme);
    root.setAttribute("data-accent", accent);
    root.style.setProperty("--ow-font-scale", String(fontScale / 100));
  }, [resolvedTheme, accent, fontScale]);

  const setThemeMode = useCallback(
    (mode: ThemeMode) => {
      setThemeModeState(mode);
      onThemeChange?.({ themeMode: mode });
    },
    [onThemeChange]
  );

  const setAccent = useCallback(
    (next: AccentPreset) => {
      setAccentState(next);
      onThemeChange?.({ accentColor: next });
    },
    [onThemeChange]
  );

  const setFontScale = useCallback(
    (scale: FontScalePercent) => {
      setFontScaleState(scale);
      onThemeChange?.({ fontScale: scale });
    },
    [onThemeChange]
  );

  const cycleThemeMode = useCallback(() => {
    const order: ThemeMode[] = ["dark", "light", "system"];
    const next = order[(order.indexOf(themeMode) + 1) % order.length];
    setThemeMode(next);
  }, [themeMode, setThemeMode]);

  const value = useMemo<ThemeContextValue>(
    () => ({
      themeMode,
      resolvedTheme,
      accent,
      fontScale,
      setThemeMode,
      setAccent,
      setFontScale,
      cycleThemeMode,
    }),
    [themeMode, resolvedTheme, accent, fontScale, setThemeMode, setAccent, setFontScale, cycleThemeMode]
  );

  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>;
}

export function useTheme(): ThemeContextValue {
  const ctx = useContext(ThemeContext);
  if (!ctx) {
    throw new Error("useTheme must be used within a ThemeProvider");
  }
  return ctx;
}
