// The panel stores only heights, never microphone samples. The recorder
// already applies the same logarithmic level_to_height curve as the Qt app.
export interface VoiceLine {
  note: boolean;
  ticks: number[];
  duration: number;
}
type Shot = { id: string; timestampSec: number };
const gate = 0.14;
export const tickInterval = 75;

function join(before: VoiceLine[], after: VoiceLine[]): VoiceLine[] {
  const last = before.at(-1);
  const first = after[0];
  if (!last || !first || last.note || first.note) return before.concat(after);
  return [...before.slice(0, -1), { ...last, ticks: last.ticks.concat(first.ticks) }, ...after.slice(1)];
}

export class WalkthroughVoice {
  private order: string[] = [];
  private closed = new Map<string, VoiceLine[]>();
  private peak = 0;
  private noteStart = 0;
  private row?: VoiceLine;
  holding = false;
  open: VoiceLine[] = [];

  forShot(id: string) { return this.closed.get(id); }

  hear(height: number) {
    if (Number.isFinite(height)) this.peak = Math.max(this.peak, Math.min(1, height));
  }

  tick() {
    const peak = this.peak;
    this.peak = 0;
    if (peak < gate) return false;
    if (!this.row) {
      this.row = { note: this.holding, ticks: [], duration: 0 };
      this.open.push(this.row);
    }
    this.row.ticks.push(3 + 9 * (peak - gate) / (1 - gate));
    return true;
  }

  private endRow(at: number) {
    this.tick();
    if (this.row?.note) this.row.duration = Math.max(0, at - this.noteStart);
    this.row = undefined;
    this.noteStart = at;
  }

  hold(on: boolean, at: number) {
    if (on === this.holding) return;
    this.endRow(at);
    this.holding = on;
  }

  // A shot closes the words before it. Undo removes only the image.
  // Keep the original IDs even when the board renumbers its rows.
  sync(shots: Shot[]) {
    const next = shots.map((shot) => shot.id);
    if (next.length === this.order.length && next.every((id, i) => id === this.order[i])) return false;
    const keep = new Set(next);
    let carry: VoiceLine[] = [];
    for (const id of this.order) {
      const rows = this.closed.get(id) ?? [];
      if (!keep.has(id)) {
        carry = join(carry, rows);
        this.closed.delete(id);
      } else if (carry.length) {
        this.closed.set(id, join(carry, rows));
        carry = [];
      }
    }
    if (carry.length) {
      this.open = join(carry, this.open);
      if (this.row || !this.holding && !this.open.at(-1)?.note) this.row = this.open.at(-1);
    }
    for (const shot of shots) {
      if (this.closed.has(shot.id)) continue;
      this.endRow(shot.timestampSec);
      this.closed.set(shot.id, this.open);
      this.open = [];
    }
    this.order = next;
    return true;
  }
}
