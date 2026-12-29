import { useRef, type KeyboardEvent, type ReactNode } from "react";
import { PanelLeftClose, PanelLeftOpen } from "lucide-react";

export interface NavRailItem {
  id: string;
  label: string;
  icon: ReactNode;
  value?: string;
  badge?: string | number;
  section?: string;
}

export interface NavRailProps {
  brandTitle?: string;
  brandSubtitle?: string;
  brandIcon?: ReactNode;
  items: ReadonlyArray<NavRailItem>;
  activeId: string;
  onSelect: (id: string) => void;
  compact?: boolean;
  onToggleCompact?: () => void;
  footer?: ReactNode;
}

export function NavRail({
  brandTitle = "OpenWhisper",
  brandSubtitle = "Local Voice Studio",
  brandIcon,
  items,
  activeId,
  onSelect,
  compact = false,
  onToggleCompact,
  footer,
}: NavRailProps) {
  const buttonRefs = useRef<Array<HTMLButtonElement | null>>([]);

  const handleKeyDown = (index: number, e: KeyboardEvent<HTMLButtonElement>) => {
    let nextIndex: number | null = null;
    if (e.key === "ArrowDown") {
      nextIndex = (index + 1) % items.length;
    } else if (e.key === "ArrowUp") {
      nextIndex = (index - 1 + items.length) % items.length;
    } else if (e.key === "Home") {
      nextIndex = 0;
    } else if (e.key === "End") {
      nextIndex = items.length - 1;
    }
    if (nextIndex !== null) {
      e.preventDefault();
      const target = items[nextIndex];
      onSelect(target.id);
      buttonRefs.current[nextIndex]?.focus();
    }
  };

  let lastSection: string | undefined;

  return (
    <aside
      className={`ow-rail ${compact ? "ow-rail--compact" : ""}`}
      aria-label="Primary navigation"
    >
      <div className="ow-rail__brand">
        <div className="ow-rail__brand-main">
          {brandIcon && <span className="ow-rail__logo">{brandIcon}</span>}
          {!compact && (
            <div className="ow-rail__brand-text">
              <span className="ow-rail__title">{brandTitle}</span>
              <span className="ow-rail__subtitle">{brandSubtitle}</span>
            </div>
          )}
        </div>
        {onToggleCompact && !compact && (
          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--icon"
            onClick={onToggleCompact}
            title="Collapse sidebar (Ctrl+B)"
            aria-label="Collapse sidebar"
          >
            <PanelLeftClose size={16} />
          </button>
        )}
      </div>

      <nav className="ow-rail__list" role="tablist" aria-orientation="vertical">
        {items.map((item, idx) => {
          const showSection = !compact && item.section && item.section !== lastSection;
          if (item.section) {
            lastSection = item.section;
          }
          const isActive = item.id === activeId;
          return (
            <div key={item.id}>
              {showSection && <div className="ow-rail__section-label">{item.section}</div>}
              <button
                ref={(el) => {
                  buttonRefs.current[idx] = el;
                }}
                type="button"
                role="tab"
                aria-selected={isActive}
                title={compact ? item.label : undefined}
                className={`ow-rail__item ${isActive ? "ow-rail__item--active" : ""}`}
                onClick={() => onSelect(item.id)}
                onKeyDown={(e) => handleKeyDown(idx, e)}
              >
                <span className="ow-rail__item-icon">{item.icon}</span>
                {!compact && (
                  <>
                    <span className="ow-rail__item-copy">
                      <span className="ow-rail__item-label">{item.label}</span>
                      {item.value && <span className="ow-rail__item-value">{item.value}</span>}
                    </span>
                    {item.badge !== undefined && item.badge !== "" && (
                      <span className="ow-rail__item-badge">{item.badge}</span>
                    )}
                  </>
                )}
              </button>
            </div>
          );
        })}
      </nav>

      {(footer || (compact && onToggleCompact)) && (
        <div className="ow-rail__footer">
          {compact && onToggleCompact ? (
            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--icon"
              style={{ margin: "0 auto" }}
              onClick={onToggleCompact}
              title="Expand sidebar (Ctrl+B)"
              aria-label="Expand sidebar"
            >
              <PanelLeftOpen size={16} />
            </button>
          ) : (
            footer
          )}
        </div>
      )}
    </aside>
  );
}
