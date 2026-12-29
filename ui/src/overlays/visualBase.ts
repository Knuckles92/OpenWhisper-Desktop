/**
 * Shared base class for all 11 voice-reactive overlay visuals.
 */

import type { NativeOverlayMotion } from "../lib/ipc";
import type { VoiceRibbon } from "./loudness";
import type { ParticleStyle } from "./particles";
import {
  OVERLAY_BASE_HEIGHT,
  OVERLAY_WIDTH,
  type OverlayLookId,
  type OverlayTheme,
  type SmallLookMode,
} from "./types";

export interface VisualHost {
  readonly ribbon: VoiceRibbon;
  readonly particles: ParticleStyle;
  readonly overlayWidth: number;
  readonly baseHeight: number;
  readonly theme: OverlayTheme;
}

export abstract class OverlayVisual {
  public abstract readonly id: OverlayLookId;
  /** Whether recording particles are drawn alongside this look. */
  public readonly usesParticles: boolean = false;
  /** Optional override for particle emission rate. */
  public readonly emissionRate: number | null = null;
  /** How this look renders inside the compact streaming preview header. */
  public readonly smallMode: SmallLookMode = "shrink";
  /** Temporary width override when drawing inside the compact preview header. */
  public bandWidth: number | null = null;

  protected host: VisualHost;
  protected snapshot: number[] = [0, 0];

  constructor(host: VisualHost) {
    this.host = host;
  }

  public get width(): number {
    return this.bandWidth ?? this.host.overlayWidth ?? OVERLAY_WIDTH;
  }

  public get baseHeight(): number {
    return this.host.baseHeight ?? OVERLAY_BASE_HEIGHT;
  }

  public get ribbon(): VoiceRibbon {
    return this.host.ribbon;
  }

  public get theme(): OverlayTheme {
    return this.host.theme;
  }

  /** Dynamic hue anchored to the user's selected accent preset. */
  public hue(): number {
    return this.host.particles.hue(this.host.theme.accentHue);
  }

  /** Optional custom particle launch curve y(x). */
  public emitter(): ((x: number) => number) | null {
    return null;
  }

  public reset(): void {
    this.snapshot = [0, 0];
  }

  public resume(_motion: NativeOverlayMotion, _elapsed: number): void {
    // History-based looks need only the shared ribbon.
  }

  public advance(_dt: number): void {
    // Subclasses override if they run internal physics.
  }

  public abstract draw(ctx: CanvasRenderingContext2D, grow: number): void;

  public beginWork(): void {
    this.snapshot = this.ribbon.history;
  }

  public resumeWork(_elapsed: number, _rate: number): void {
    this.beginWork();
  }

  public advanceWork(_dt: number, _rate: number): void {
    // Subclasses override if their work state advances physics.
  }

  public abstract drawWork(
    ctx: CanvasRenderingContext2D,
    morph: number,
    clock: number
  ): void;

  /** Sample the frozen recording snapshot at normalized x in [0..1]. */
  protected snapAt(f: number): number {
    const values = this.snapshot;
    if (values.length === 0) return 0;
    const pos = Math.max(0, Math.min(1, f)) * (values.length - 1);
    const i = Math.floor(pos);
    const j = Math.min(i + 1, values.length - 1);
    return values[i] + (values[j] - values[i]) * (pos - i);
  }
}
