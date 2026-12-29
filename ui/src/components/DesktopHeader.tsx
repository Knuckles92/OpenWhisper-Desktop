import type { ReactNode } from "react";
import { Monitor, Moon, Search, Sun } from "lucide-react";
import { useTheme } from "../theme";

export interface DesktopHeaderProps {
  title: string;
  subtitle?: string;
  crumb?: string;
  statusSlot?: ReactNode;
  actions?: ReactNode;
  onOpenCommandPalette?: () => void;
}

export function DesktopHeader({
  title,
  subtitle,
  crumb,
  statusSlot,
  actions,
  onOpenCommandPalette,
}: DesktopHeaderProps) {
  const { themeMode, cycleThemeMode } = useTheme();

  const ThemeIcon =
    themeMode === "dark" ? Moon : themeMode === "light" ? Sun : Monitor;

  const themeLabel =
    themeMode === "dark"
      ? "Theme: Dark (click to cycle)"
      : themeMode === "light"
        ? "Theme: Light (click to cycle)"
        : themeMode === "omarchy"
          ? "Theme: Omarchy (click to cycle)"
          : "Theme: System (click to cycle)";

  return (
    <header className="ow-header">
      <div className="ow-header__left">
        <div className="ow-header__titles">
          {crumb && <span className="ow-header__crumb">{crumb}</span>}
          <div className="ow-header__title-row">
            <h1 className="ow-header__title">{title}</h1>
            {statusSlot}
          </div>
          {subtitle && <p className="ow-header__subtitle">{subtitle}</p>}
        </div>
      </div>

      <div className="ow-header__right">
        {actions}
        {onOpenCommandPalette && (
          <button
            type="button"
            className="ow-header__search-trigger"
            onClick={onOpenCommandPalette}
            title="Quick jump & search (Ctrl+K)"
          >
            <Search size={14} />
            <span>Quick Search</span>
            <kbd className="ow-kbd">Ctrl+K</kbd>
          </button>
        )}
        <button
          type="button"
          className="ow-btn ow-btn--ghost ow-btn--icon"
          onClick={cycleThemeMode}
          title={themeLabel}
          aria-label={themeLabel}
        >
          <ThemeIcon size={16} />
        </button>
      </div>
    </header>
  );
}
