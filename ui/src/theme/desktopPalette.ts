import type { DesktopPalette, ThemeMode } from "../lib/ipc";

export const EMPTY_PALETTE: DesktopPalette = { desktop: false, mode: null, colors: {} };

function followsDesktop(preference: ThemeMode, desktop: boolean) {
  return preference === "omarchy" || (desktop && preference === "system");
}

export function watchPalette(
  preference: ThemeMode,
  read: (preference: ThemeMode) => Promise<DesktopPalette>,
  changed: (palette: DesktopPalette) => void
) {
  let active = true;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let previous = "";
  async function refresh() {
    const palette = await read(preference).catch(() => EMPTY_PALETTE);
    if (!active) return;
    const signature = JSON.stringify(palette);
    if (previous !== signature) changed(palette);
    previous = signature;
    if (followsDesktop(preference, palette.desktop)) timer = setTimeout(refresh, 2000);
  }
  void refresh();
  return () => {
    active = false;
    clearTimeout(timer);
  };
}

function rgb(hex: string) {
  return [1, 3, 5].map((offset) => parseInt(hex.slice(offset, offset + 2), 16));
}

function mix(left: string, right: string, weight: number) {
  const b = rgb(right);
  return "#" + rgb(left).map((a, i) => {
    const value = a + (b[i] - a) * weight;
    // Match Python's round-to-nearest-even for exact ties.
    const rounded = value % 1 === 0.5 ? Math.round(value / 2) * 2 : Math.round(value);
    return rounded.toString(16).padStart(2, "0");
  }).join("");
}

/** Only known roles and RGB literals may become CSS custom properties. */
export function resolvePalette(
  preference: ThemeMode,
  system: "dark" | "light",
  palette: DesktopPalette,
  accentPinned: boolean
): { mode: "dark" | "light"; styles: Record<string, string> } {
  const styles: Record<string, string> = {};
  const fallback = preference === "system" ? system : preference === "light" ? "light" : "dark";
  const color = (key: keyof DesktopPalette["colors"]) => {
    const value = palette.colors[key];
    return value && /^#[0-9a-fA-F]{6}$/.test(value) ? value : undefined;
  };
  const bg = color("background");
  const fg = color("foreground");
  if (!followsDesktop(preference, palette.desktop) || !bg || !fg || !palette.mode) {
    return { mode: fallback, styles };
  }
  const set = (value: string, roles: string) => {
    for (const role of roles.split(" ")) styles["--ow-" + role] = value;
  };
  const surface = color("surface") ?? mix(bg, fg, 0.06);
  const hover = mix(bg, fg, 0.12);
  const border = mix(bg, fg, 0.24);
  set(bg, "bg rail surface-sunken splash-bg slate-bg slate-rail overlay-bg code-bg code-on-surface");
  set(surface, "surface field surface-disabled slate-surface slate-field slate-disabled code-on-bg quote-on-bg quote-on-surface");
  set(hover, "surface-hover surface-active surface-elevated rail-hover slate-surface-hover slate-rail-hover slate-raised slate-check-disabled");
  set(border, "border border-strong border-hover splash-border slate-border slate-border-strong slate-border-hover overlay-border");
  set(mix(bg, fg, 0.13), "border-subtle slate-border-subtle");
  set(fg, "text text-body text-soft overlay-text slate-text slate-text-2");
  set(color("bright") ?? fg, "text-heading knob knob-border");
  set(mix(bg, fg, 0.74), "text-secondary text-secondary-strong text-tertiary slate-text-3");
  set(mix(bg, fg, 0.48), "text-muted text-faint slate-text-4 slate-text-disabled");
  if (!accentPinned) {
    const accent = color("accent") ?? fg;
    set(accent, "accent accent-border accent-soft");
    set(mix(accent, fg, 0.14), "accent-hover");
    set(mix(accent, bg, 0.16), "accent-pressed");
    set(color("cyan") ?? accent, "accent-cyan");
    set(mix(bg, accent, 0.10), "accent-tint");
    set(mix(bg, accent, 0.18), "accent-tint-strong");
    set(mix(bg, accent, 0.4), "accent-tint-border");
    set(mix(bg, accent, 0.6), "accent-tint-border-strong");
    set(mix(bg, accent, 0.22), "accent-muted");
    const channels = rgb(accent);
    set(Math.min(...channels) + Math.max(...channels) > 255 ? bg : "#ffffff", "on-accent");
  }
  for (const role of ["success", "danger", "warning", "purple"] as const) {
    const value = color(role);
    if (!value) continue;
    for (const suffix of ["", "-hover", "-pressed", "-text", "-soft", "-text-soft", "-text-strong"]) {
      set(value, role + suffix);
    }
    set(mix(bg, value, 0.18), role + "-tint " + role + "-tint-border");
  }
  for (const role of ["surface", "surface-hover", "slate-text-3", "accent", "accent-cyan",
    "on-accent", "success", "danger", "warning", "purple"]) {
    const value = styles["--ow-" + role];
    if (value) set(rgb(value).join(", "), role + "-rgb");
  }
  return { mode: palette.mode, styles };
}
