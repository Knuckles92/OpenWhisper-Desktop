import type { WalkthroughDetail, WalkthroughShot } from "./ipc";
import type { WriteupDraft } from "./writeupRows";

// The comparison includes omitted rows, which are absent from exported Markdown.
export function spokenSnapshot(detail: WalkthroughDetail) {
  return {
    shots: detail.shots.map(({ id, narration, included }) => ({ id, narration, included: included !== false })),
    trailingNarration: detail.trailingNarration ?? "",
  };
}

export type ReviewMode = "spoken" | "writeup";
export interface StoryboardDraft {
  detail: WalkthroughDetail;
  mode: ReviewMode;
  raw: boolean;
  shots: WalkthroughShot[];
  tail?: string;
  writeup?: WriteupDraft;
}

// Keep the original detail (including the version the edit was based on)
// alongside the pending rows. Only a dirty flag crosses IPC. Never put text or
// screenshot data into webview storage.
export class ReviewSession {
  private draft?: StoryboardDraft;

  constructor(private readonly onDirty: (dirty: boolean) => void) {}

  get dirty() { return !!this.draft; }

  remember(draft: StoryboardDraft) {
    const wasDirty = !!this.draft;
    this.draft = draft;
    if (!wasDirty) this.onDirty(true);
  }

  clear(id: string) {
    if (this.draft?.detail.id !== id) return;
    this.draft = undefined;
    this.onDirty(false);
  }

  restore(id: string) {
    return this.draft?.detail.id === id ? this.draft : undefined;
  }

  // Capture completion, navigation and late refreshes must all defer to an
  // unsaved review, even while a different pane occupies the screen.
  resolve(incoming: WalkthroughDetail | null) {
    return this.draft?.detail ?? incoming;
  }
}
