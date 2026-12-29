export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
  detail?: string;
  disabled?: boolean;
  indicator?: boolean;
}

export interface SegmentedControlProps<T extends string> {
  options: ReadonlyArray<SegmentedOption<T>>;
  value: T;
  onChange: (value: T) => void;
  compact?: boolean;
  fullWidth?: boolean;
  ariaLabel?: string;
}

export function SegmentedControl<T extends string>({
  options,
  value,
  onChange,
  compact = false,
  fullWidth = false,
  ariaLabel,
}: SegmentedControlProps<T>) {
  return (
    <div
      className={`ow-segmented ${compact ? "ow-segmented--compact" : ""} ${
        fullWidth ? "ow-segmented--full" : ""
      }`.trim()}
      role="radiogroup"
      aria-label={ariaLabel}
    >
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            type="button"
            role="radio"
            aria-checked={active}
            disabled={opt.disabled}
            className={`ow-segmented__btn ${active ? "ow-segmented__btn--active" : ""}`}
            onClick={() => onChange(opt.value)}
          >
            <span className="ow-segmented__title-row">
              <span>{opt.label}</span>
              {opt.indicator && !active && <span className="ow-segmented__dot" />}
            </span>
            {opt.detail && <span className="ow-segmented__detail">{opt.detail}</span>}
          </button>
        );
      })}
    </div>
  );
}
