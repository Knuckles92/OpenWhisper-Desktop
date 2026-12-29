import type { ReactNode } from "react";
import { ArrowDownToLine, Camera, ChartColumn, Mic, SlidersHorizontal, Users } from "lucide-react";
import type { ActiveMainTab } from "./CustomTitleBar";

export interface TabbedContentProps {
  activeTab: ActiveMainTab;
  onSelectTab: (tab: ActiveMainTab) => void;
  isRecording: boolean;
  onOpenSettings: () => void;
  onOpenStats: () => void;
  onMinimizeToTray: () => void;
  children: ReactNode;
}

const TABS = [
  { id: "quick_record", label: "Quick Record", Icon: Mic },
  { id: "walkthrough", label: "Walkthrough", Icon: Camera },
  { id: "meeting", label: "Meeting Mode", Icon: Users },
] as const;

export function TabbedContent({
  activeTab, onSelectTab, isRecording, onOpenSettings, onOpenStats, onMinimizeToTray, children,
}: TabbedContentProps) {
  return (
    <div className="ow-tabbed-content">
      <nav className="ow-mode-rail" aria-label="Primary modes">
        <div role="tablist" aria-orientation="vertical" aria-label="Recording modes">
          {TABS.map(({ id, label, Icon }, index) => (
            <button
              key={id}
              id={`mode-${id}`}
              type="button"
              role="tab"
              aria-selected={activeTab === id}
              aria-controls="mode-panel"
              aria-label={label}
              title={label}
              tabIndex={activeTab === id ? 0 : -1}
              disabled={isRecording && activeTab !== id}
              onClick={() => onSelectTab(id)}
              onKeyDown={(event) => {
                if (isRecording) return;
                const offset = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
                if (!offset) return;
                event.preventDefault();
                const next = TABS[(index + offset + TABS.length) % TABS.length].id;
                document.getElementById(`mode-${next}`)?.focus();
                onSelectTab(next);
              }}
            >
              <Icon aria-hidden />
              <span>{label}</span>
              {id === "quick_record" && isRecording && <i className="ow-status-dot ow-status-dot--danger" />}
            </button>
          ))}
        </div>
        <button type="button" aria-label="Stats" title="Stats" onClick={onOpenStats}>
          <ChartColumn aria-hidden /><span>Stats</span>
        </button>
        <button type="button" aria-label="Settings" title="Settings (Ctrl+,)" onClick={onOpenSettings}>
          <SlidersHorizontal aria-hidden /><span>Settings</span>
        </button>
        <button type="button" aria-label="Minimize to Tray" title="Minimize to Tray" onClick={onMinimizeToTray}>
          <ArrowDownToLine aria-hidden /><span>To tray</span>
        </button>
      </nav>
      <div className="ow-tabbed-content__body" id="mode-panel" role="tabpanel" aria-labelledby={`mode-${activeTab}`}>
        {children}
      </div>
    </div>
  );
}
