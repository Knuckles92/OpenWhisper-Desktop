import { useState, type ReactNode } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";

export interface CardProps {
  title?: string;
  subtitle?: string;
  icon?: ReactNode;
  actions?: ReactNode;
  variant?: "default" | "flat" | "sunken";
  flush?: boolean;
  collapsible?: boolean;
  defaultCollapsed?: boolean;
  className?: string;
  children: ReactNode;
}

export function Card({
  title,
  subtitle,
  icon,
  actions,
  variant = "default",
  flush = false,
  collapsible = false,
  defaultCollapsed = false,
  className = "",
  children,
}: CardProps) {
  const [collapsed, setCollapsed] = useState(defaultCollapsed);
  const hasHeader = Boolean(title || subtitle || icon || actions);

  const variantClass =
    variant === "flat"
      ? "ow-card--flat"
      : variant === "sunken"
        ? "ow-card--sunken"
        : "";

  return (
    <section className={`ow-card ${variantClass} ${className}`.trim()}>
      {hasHeader && (
        <div
          className={`ow-card__header ${collapsible ? "ow-card__header--collapsible" : ""}`}
          onClick={collapsible ? () => setCollapsed((c) => !c) : undefined}
          role={collapsible ? "button" : undefined}
          tabIndex={collapsible ? 0 : undefined}
          onKeyDown={
            collapsible
              ? (e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    setCollapsed((c) => !c);
                  }
                }
              : undefined
          }
          aria-expanded={collapsible ? !collapsed : undefined}
        >
          <div className="ow-card__header-main">
            {collapsible && (
              <span className="ow-muted" style={{ display: "inline-flex" }}>
                {collapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
              </span>
            )}
            {icon && <span className="ow-card__icon">{icon}</span>}
            <div className="ow-card__titles">
              {title && <h2 className="ow-card__title">{title}</h2>}
              {subtitle && <p className="ow-card__subtitle">{subtitle}</p>}
            </div>
          </div>
          {actions && (
            <div
              className="ow-card__actions"
              onClick={(e) => {
                if (collapsible) e.stopPropagation();
              }}
            >
              {actions}
            </div>
          )}
        </div>
      )}
      {!collapsed && (
        <div className={`ow-card__body ${flush ? "ow-card__body--flush" : ""}`}>
          {children}
        </div>
      )}
    </section>
  );
}
