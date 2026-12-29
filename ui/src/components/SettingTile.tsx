import type { ReactNode } from "react";
import { Switch } from "./Switch";

export interface SettingTileProps {
  title: string;
  description: string;
  icon?: ReactNode;
  badge?: ReactNode;
  trailing?: ReactNode;
  checked?: boolean;
  onCheckedChange?: (checked: boolean) => void;
  disabled?: boolean;
  fullWidthBody?: boolean;
  children?: ReactNode;
}

export function SettingTile({
  title,
  description,
  icon,
  badge,
  trailing,
  checked,
  onCheckedChange,
  disabled = false,
  fullWidthBody = false,
  children,
}: SettingTileProps) {
  const isToggleTile = typeof checked === "boolean" && typeof onCheckedChange === "function";

  const handleTileClick = () => {
    if (isToggleTile && !disabled) {
      onCheckedChange(!checked);
    }
  };

  return (
    <div
      className={`ow-tile ${isToggleTile ? "ow-tile--interactive" : ""} ${
        disabled ? "ow-tile--disabled" : ""
      }`.trim()}
      onClick={handleTileClick}
    >
      <div className="ow-tile__row">
        {icon && <span className="ow-tile__icon">{icon}</span>}
        <div className="ow-tile__text">
          <div className="ow-tile__title-line">
            <span className="ow-tile__title">{title}</span>
            {badge}
          </div>
          <span className="ow-tile__description">{description}</span>
        </div>
        <div className="ow-tile__trailing" onClick={(e) => e.stopPropagation()}>
          {trailing}
          {isToggleTile && (
            <Switch
              checked={checked}
              onChange={onCheckedChange}
              disabled={disabled}
              label={title}
            />
          )}
        </div>
      </div>
      {children && (
        <div
          className={`ow-tile__body ${fullWidthBody ? "ow-tile__body--full" : ""}`}
          onClick={(e) => e.stopPropagation()}
        >
          {children}
        </div>
      )}
    </div>
  );
}
