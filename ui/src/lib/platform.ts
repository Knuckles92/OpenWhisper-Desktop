/** The WebView2 viewport can include Windows text magnification on top of
 * monitor DPI. Convert it back to window units, preserving actual display DPI.
 * The app applies its own text preference separately. */
export function desktopZoom(nativeScale: number, pixelRatio: number): number {
  if (!Number.isFinite(nativeScale) || !Number.isFinite(pixelRatio) ||
      nativeScale <= 0 || pixelRatio <= nativeScale + 0.01) return 1;
  return nativeScale / pixelRatio;
}

/** Whether the app runs on macOS. */
export const IS_MAC =
  typeof navigator !== "undefined" && /^mac/i.test(navigator.platform ?? "");
