import type { ReactNode } from "react";
import { AlertCircle, AlertTriangle, CheckCircle2, Info, X } from "lucide-react";

export type BannerTone = "info" | "success" | "warning" | "danger";

export interface StatusBannerProps {
  tone?: BannerTone;
  title?: string;
  message: string;
  actions?: ReactNode;
  onDismiss?: () => void;
}

export function StatusBanner({
  tone = "info",
  title,
  message,
  actions,
  onDismiss,
}: StatusBannerProps) {
  const Icon =
    tone === "success"
      ? CheckCircle2
      : tone === "warning"
        ? AlertTriangle
        : tone === "danger"
          ? AlertCircle
          : Info;

  return (
    <div className={`ow-banner ow-banner--${tone}`} role="status">
      <span className="ow-banner__icon" aria-hidden="true">
        <Icon size={18} />
      </span>
      <div className="ow-banner__content">
        {title && <div className="ow-banner__title">{title}</div>}
        <div className="ow-banner__message">{message}</div>
      </div>
      {(actions || onDismiss) && (
        <div className="ow-banner__actions">
          {actions}
          {onDismiss && (
            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--icon"
              onClick={onDismiss}
              aria-label="Dismiss notice"
            >
              <X size={15} />
            </button>
          )}
        </div>
      )}
    </div>
  );
}
