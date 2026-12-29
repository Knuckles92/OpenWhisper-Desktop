import type { WalkthroughDetail } from "./ipc";

/** The spoken version an edit started from. Includes omitted rows, which are absent from exported Markdown. */
export function spokenSnapshot(detail: WalkthroughDetail) {
  return {
    shots: detail.shots.map(({ id, narration, included }) => ({ id, narration, included: included !== false })),
    trailingNarration: detail.trailingNarration ?? "",
  };
}
