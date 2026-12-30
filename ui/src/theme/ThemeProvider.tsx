import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import { getDesktopPalette, isTauriRuntime, setTextZoom, type AccentPreset, type FontScalePercent, type ThemeMode } from "../lib/ipc";
import { EMPTY_PALETTE, resolvePalette, watchPalette } from "./desktopPalette";
import "./tokens.css";
import "./global.css";

export type ResolvedTheme = "dark" | "light";

export interface ThemeContextValue {
  themeMode: ThemeMode;
  resolvedTheme: ResolvedTheme;
  omarchyDesktop: boolean;
  desktopAccent: boolean;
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
  initialAccentPinned?: boolean;
  initialFontScale?: FontScalePercent;
  /** Apply the text size by zooming the page, so everything grows together. Leave it off
   * for windows the app sizes to their content: those only scale their fonts. */
  zoomWindow?: boolean;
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
  initialAccentPinned = false,
  initialFontScale = 100,
  zoomWindow = false,
  onThemeChange,
  children,
}: ThemeProviderProps) {
  const [themeMode, setThemeModeState] = useState<ThemeMode>(initialThemeMode);
  const [accent, setAccentState] = useState<AccentPreset>(initialAccent);
  const [accentPinned, setAccentPinned] = useState(initialAccentPinned);
  const [palette, setPalette] = useState(EMPTY_PALETTE);
  const [fontScale, setFontScaleState] = useState<FontScalePercent>(initialFontScale);
  const [systemTheme, setSystemTheme] = useState<ResolvedTheme>(getSystemTheme);

  // Sync when persisted settings hydrate from Rust/IPC
  useEffect(() => {
    setThemeModeState(initialThemeMode);
  }, [initialThemeMode]);

  useEffect(() => {
    setAccentState(initialAccent);
    setAccentPinned(initialAccentPinned);
  }, [initialAccent, initialAccentPinned]);

  useEffect(() => watchPalette(themeMode, getDesktopPalette, setPalette), [themeMode]);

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

  const { mode: resolvedTheme, styles } = useMemo(
    () => resolvePalette(themeMode, systemTheme, palette, accentPinned),
    [themeMode, systemTheme, palette, accentPinned]
  );
  const omarchyDesktop = palette.desktop;
  const desktopAccent = Boolean(styles["--ow-accent"]);

  useEffect(() => {
    const root = document.documentElement;
    root.setAttribute("data-theme", resolvedTheme);
    root.setAttribute("data-accent", accent);
    root.setAttribute("data-desktop", omarchyDesktop ? "omarchy" : "classic");
    for (const [key, value] of Object.entries(styles)) root.style.setProperty(key, value);
    return () => {
      for (const key of Object.keys(styles)) root.style.removeProperty(key);
    };
  }, [resolvedTheme, accent, styles, omarchyDesktop]);

  useEffect(() => {
    const scaleFonts = (percent: number) =>
      document.documentElement.style.setProperty("--ow-font-scale", String(percent / 100));
    if (!zoomWindow || !isTauriRuntime()) {
      scaleFonts(fontScale);
      return;
    }
    let active = true;
    setTextZoom(fontScale).then(() => scaleFonts(100), error => {
      console.warn("Could not zoom the window to the text size", error);
      if (active) scaleFonts(fontScale);
    });
    return () => { active = false; };
  }, [fontScale, zoomWindow]);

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
      setAccentPinned(true);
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
    if (omarchyDesktop || themeMode === "omarchy") order.push("omarchy");
    const next = order[(order.indexOf(themeMode) + 1) % order.length];
    setThemeMode(next);
  }, [themeMode, setThemeMode, omarchyDesktop]);

  const value = useMemo<ThemeContextValue>(
    () => ({
      themeMode,
      resolvedTheme,
      omarchyDesktop,
      desktopAccent,
      accent,
      fontScale,
      setThemeMode,
      setAccent,
      setFontScale,
      cycleThemeMode,
    }),
    [themeMode, resolvedTheme, omarchyDesktop, desktopAccent, accent, fontScale, setThemeMode, setAccent, setFontScale, cycleThemeMode]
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
