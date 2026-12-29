import { afterEach, describe, expect, it, vi } from "vitest";
import type { DesktopPalette } from "../lib/ipc";
import { EMPTY_PALETTE, resolvePalette, watchPalette } from "../theme/desktopPalette";

const theme: DesktopPalette = {
  desktop: true,
  mode: "dark",
  colors: { background: "#1a1b26", foreground: "#a9b1d6", accent: "#7aa2f7" },
};

describe("Omarchy theme", () => {
  afterEach(() => vi.useRealTimers());

  it("preserves roles, RGB channels and explicit theme and accent choices", () => {
    const { mode, styles } = resolvePalette("system", "light", theme, false);
    expect(mode).toBe("dark");
    expect(styles["--ow-slate-bg"]).toBe("#1a1b26");
    expect(styles["--ow-accent-rgb"]).toBe("122, 162, 247");
    expect(styles["--ow-on-accent"]).toBe("#1a1b26");
    expect(resolvePalette("light", "dark", theme, false)).toEqual({ mode: "light", styles: {} });
    expect(resolvePalette("dark", "light", theme, false)).toEqual({ mode: "dark", styles: {} });
    expect(resolvePalette("system", "light", EMPTY_PALETTE, false).mode).toBe("light");
    expect(resolvePalette("omarchy", "light", EMPTY_PALETTE, false).mode).toBe("dark");
    const pinned = resolvePalette("omarchy", "light", theme, true).styles;
    expect(pinned["--ow-accent"]).toBeUndefined();
    expect(pinned["--ow-bg"]).toBe("#1a1b26");
  });

  it("keeps monochrome colors in each role and never interpolates untrusted data", () => {
    const colors = { background: "#000000", foreground: "#ffffff", accent: "red; }", cyan: "url(x)" };
    const { styles } = resolvePalette("omarchy", "light", { ...theme, colors }, false);
    for (const key of ["text", "text-heading", "accent", "accent-cyan", "slate-text"]) {
      expect(styles["--ow-" + key]).toBe("#ffffff");
    }
    expect(styles["--ow-surface"]).toBe("#0f0f0f");
    expect(styles["--ow-border"]).toBe("#3d3d3d");
    expect(styles["--ow-text-muted"]).toBe("#7a7a7a");
    expect(JSON.stringify(styles)).not.toMatch(/url|red;/);
  });

  it("tracks same-mode file changes every two seconds and cancels stale replies", async () => {
    vi.useFakeTimers();
    let current = theme;
    const read = vi.fn(async () => current);
    const changed = vi.fn();
    const stop = watchPalette("system", read, changed);
    await vi.advanceTimersByTimeAsync(2000);
    expect(read).toHaveBeenCalledTimes(2);
    expect(changed).toHaveBeenCalledTimes(1);
    current = { ...theme, colors: { ...theme.colors, background: "#333333" } };
    await vi.advanceTimersByTimeAsync(2000);
    expect(changed).toHaveBeenLastCalledWith(current);
    stop();
    const cancel = watchPalette("omarchy", read, changed);
    cancel();
    await vi.advanceTimersByTimeAsync(4000);
    expect(changed).toHaveBeenCalledTimes(2);
    expect(vi.getTimerCount()).toBe(0);
    const leave = watchPalette("light", read, changed);
    await vi.advanceTimersByTimeAsync(4000);
    expect(vi.getTimerCount()).toBe(0);
    leave();
  });
});
