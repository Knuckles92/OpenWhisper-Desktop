import { ChevronLeft } from "lucide-react";

export interface SidebarEdgeTabProps {
  open: boolean;
  label: string;
  onToggle: () => void;
}

export function SidebarEdgeTab({ open, label, onToggle }: SidebarEdgeTabProps) {
  const action = open ? "Close" : "Open";
  return (
    <div className="ow-edge-tab-rail">
      <button
        id="historyEdgeTab"
        type="button"
        className={`ow-edge-tab ${open ? "ow-edge-tab--open" : ""}`}
        onClick={onToggle}
        title={`${action} ${label} (Ctrl+H)`}
        aria-label={`${action} ${label} sidebar`}
        aria-expanded={open}
      >
        <ChevronLeft size={14} className="ow-edge-tab__icon" aria-hidden="true" />
      </button>
    </div>
  );
}
