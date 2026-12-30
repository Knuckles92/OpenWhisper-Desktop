import { type ReactNode } from "react";
import { X } from "lucide-react";
import { Dialog } from "./Dialog";

export interface ModalProps {
  open: boolean;
  title: string;
  subtitle?: string;
  wide?: boolean;
  onClose: () => void;
  footer?: ReactNode;
  children: ReactNode;
}

export function Modal({
  open,
  title,
  subtitle,
  wide = false,
  onClose,
  footer,
  children,
}: ModalProps) {
  if (!open) return null;

  return (
    <Dialog label={title} onClose={onClose}>
      <div
        className={`ow-modal ${wide ? "ow-modal--wide" : ""}`}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="ow-modal__header">
          <div>
            <h2 className="ow-modal__title">{title}</h2>
            {subtitle && <p className="ow-modal__subtitle">{subtitle}</p>}
          </div>
          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--icon"
            onClick={onClose}
            aria-label="Close modal"
          >
            <X size={16} />
          </button>
        </div>
        <div className="ow-modal__body">{children}</div>
        {footer && <div className="ow-modal__footer">{footer}</div>}
      </div>
    </Dialog>
  );
}
