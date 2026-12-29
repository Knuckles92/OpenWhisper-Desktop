/** A record's number, such as R-012. Clicking copies it for use with an assistant. */
export function RefChip({ value }: { value?: string }) {
  if (!value) return null;
  return (
    <span
      role="button"
      tabIndex={0}
      className="ow-hist-card__ref"
      title={`Copy reference ${value}`}
      onClick={(e) => {
        // Rows open their record when clicked.
        e.stopPropagation();
        void navigator.clipboard.writeText(value).catch(() => {});
      }}
      onKeyDown={(e) => {
        if (e.key !== "Enter") return;
        e.stopPropagation();
        void navigator.clipboard.writeText(value).catch(() => {});
      }}
    >
      {value}
    </span>
  );
}
