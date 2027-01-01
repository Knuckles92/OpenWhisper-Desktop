/**
 * Public exports for the OpenWhisper floating waveform overlay system (a07-overlays).
 */

export * from "./types";
export * from "./loudness";
export * from "./overlayPosition";
export * from "./particles";
export * from "./moments";
export * from "./tidyLines";
export * from "./looks";
export * from "./oceanLooks";
export * from "./stateMachine";
export {
  WaveformOverlay,
  formatLanguageLabel,
  resolveOverlayRailKind,
  type OverlayRailKind,
  type WaveformOverlayProps,
} from "./WaveformOverlay";
