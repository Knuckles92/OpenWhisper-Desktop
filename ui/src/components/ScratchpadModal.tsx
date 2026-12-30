import { ExternalLink, StickyNote, X } from "lucide-react";
import { isTauriRuntime, showWindow } from "../lib/ipc";
import { ScratchpadView } from "../pages/ScratchpadView";
import { Dialog } from "./Dialog";

export interface ScratchpadModalProps {
  open: boolean;
  onClose: () => void;
  onNotify?: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

export function ScratchpadModal({ open, onClose, onNotify }: ScratchpadModalProps) {
  if (!open) return null;

  const handlePopOut = async () => {
    try {
      await showWindow("scratchpad");
      onClose();
    } catch (err) {
      onNotify?.("error", `Could not open Scratchpad window: ${String(err)}`);
    }
  };

  return (
    <Dialog label="Scratchpad" onClose={onClose}>
      <div className="ow-scratchpad-modal" onClick={(e) => e.stopPropagation()}>
        <div className="ow-scratchpad-modal__head">
          <div className="ow-row" style={{ gap: "8px" }}>
            <StickyNote size={16} style={{ color: "var(--ow-accent)" }} />
            <h2 className="ow-scratchpad-modal__title">Scratchpad</h2>
          </div>
          <div className="ow-row" style={{ gap: "6px" }}>
            {isTauriRuntime() && (
              <button
                type="button"
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => void handlePopOut()}
              >
                <ExternalLink size={12} />
                Pop out
              </button>
            )}
            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--icon"
              onClick={onClose}
              aria-label="Close Scratchpad"
            >
              <X size={16} />
            </button>
          </div>
        </div>

        <div className="ow-scratchpad-modal__body">
          <ScratchpadView
            onNotify={(msg) => onNotify?.("info", msg)}
          />
        </div>
      </div>
    </Dialog>
  );
}
