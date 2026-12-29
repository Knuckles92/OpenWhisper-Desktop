import { Search, X } from "lucide-react";

export interface SearchInputProps {
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  shortcutHint?: string;
  autoFocus?: boolean;
  ariaLabel?: string;
  onSubmit?: () => void;
}

export function SearchInput({
  value,
  onChange,
  placeholder = "Search…",
  shortcutHint,
  autoFocus = false,
  ariaLabel,
  onSubmit,
}: SearchInputProps) {
  return (
    <div className="ow-search">
      <span className="ow-search__icon" aria-hidden="true">
        <Search size={15} />
      </span>
      <input
        type="text"
        className="ow-search__input"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        autoFocus={autoFocus}
        aria-label={ariaLabel ?? placeholder}
        onKeyDown={(e) => {
          if (e.key === "Escape" && value) {
            e.stopPropagation();
            onChange("");
          } else if (e.key === "Enter" && onSubmit) {
            onSubmit();
          }
        }}
      />
      <span className="ow-search__trailing">
        {value ? (
          <button
            type="button"
            className="ow-search__clear"
            onClick={() => onChange("")}
            aria-label="Clear search"
          >
            <X size={12} />
          </button>
        ) : (
          shortcutHint && <kbd className="ow-kbd">{shortcutHint}</kbd>
        )}
      </span>
    </div>
  );
}
