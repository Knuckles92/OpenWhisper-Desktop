import { ChevronLeft, ChevronRight } from "lucide-react";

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
        {open ? <ChevronRight size={14} /> : <ChevronLeft size={14} />}
      </button>
    </div>
  );
}
