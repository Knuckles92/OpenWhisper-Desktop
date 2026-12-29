export interface AudioLevelMeterProps {
  /** Normalized loudness level in [0, 1]. */
  level: number;
  active?: boolean;
  bars?: number;
  height?: number;
  label?: string;
}

export function AudioLevelMeter({
  level,
  active = false,
  bars = 28,
  height = 38,
  label = "Input level",
}: AudioLevelMeterProps) {
  const clamped = Math.max(0, Math.min(1, level));
  const dbText =
    active && clamped > 0.01
      ? `${Math.round(20 * Math.log10(Math.max(0.005, clamped)))} dBFS`
      : "Silent";

  return (
    <div className="ow-meter" aria-label={label}>
      <div className="ow-meter__meta">
        <span>{label}</span>
        <span className="ow-mono">{dbText}</span>
      </div>
      <div className="ow-meter__bars" style={{ height: `${height}px` }}>
        {Array.from({ length: bars }, (_, idx) => {
          const threshold = (idx + 1) / bars;
          // Center-weighted waveform contour when active so it feels alive like OpenWhisper's HUD
          const centerDist = Math.abs(idx / (bars - 1) - 0.5) * 2;
          const shape = 1 - centerDist * 0.42;
          const barEnergy = active ? Math.min(1, clamped * shape * 1.18) : 0;
          const lit = active && threshold <= clamped + 0.03;
          const barHeightPct = active
            ? Math.max(16, Math.round(barEnergy * 100 * (0.72 + ((idx * 17) % 10) * 0.035)))
            : 14;

          let barTone = "";
          if (lit) {
            if (threshold > 0.88) barTone = "ow-meter__bar--clip";
            else if (threshold > 0.72) barTone = "ow-meter__bar--peak";
            else if (threshold > 0.42) barTone = "ow-meter__bar--hot";
            else barTone = "ow-meter__bar--active";
          }

          return (
            <span
              key={idx}
              className={`ow-meter__bar ${barTone}`}
              style={{ height: `${Math.min(100, barHeightPct)}%` }}
            />
          );
        })}
      </div>
    </div>
  );
}
