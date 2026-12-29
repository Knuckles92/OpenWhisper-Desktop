import type { ReactNode } from "react";
import { ArrowDownToLine, Camera, ChartColumn, Mic, SlidersHorizontal, Users } from "lucide-react";
import type { ActiveMainTab } from "./CustomTitleBar";
import { formatMeetingClock } from "../lib/format";
import { MeetingClock, OtherRecording, useModeRecordings } from "./useModeRecordings";

export interface TabbedContentProps {
  activeTab: ActiveMainTab;
  hostMode?: boolean;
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
  activeTab, hostMode = false, onSelectTab, isRecording, onOpenSettings, onOpenStats, onMinimizeToTray, children,
}: TabbedContentProps) {
  const { meeting, walkthrough } = useModeRecordings();
  const disabled = (id: ActiveMainTab) => id === "walkthrough" && !!meeting;
  const focusMode = hostMode || disabled(activeTab) ? "quick_record" : activeTab;
  return (
    <div className="ow-tabbed-content">
      <nav className={hostMode ? "ow-mode-rail ow-mode-rail--host" : "ow-mode-rail"} aria-label="Primary modes">
        <div role="tablist" aria-orientation="vertical" aria-label="Recording modes">
          {TABS.map(({ id, label, Icon }, index) => {
            const capture = id === "meeting" ? meeting : id === "walkthrough" ? walkthrough : null;
            const live = !!capture || (id === "quick_record" && isRecording && !walkthrough);
            const clock = id === "meeting" && meeting ? formatMeetingClock(meeting.elapsedSec) : "";
            const description = disabled(id) ? "Available when the meeting ends." :
              live ? [capture?.paused ? "Paused" : "Recording", clock].filter(Boolean).join(" ") : undefined;
            return (
              <button
                key={id}
                id={`mode-${id}`}
                type="button"
                role="tab"
                aria-selected={!hostMode && activeTab === id}
                aria-controls={hostMode ? undefined : "mode-panel"}
                aria-label={label}
                aria-description={description}
                title={description ? label + " · " + description : label}
                tabIndex={focusMode === id ? 0 : -1}
                disabled={disabled(id)}
                onClick={() => onSelectTab(id)}
                onKeyDown={(event) => {
                  const offset = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
                  if (!offset) return;
                  event.preventDefault();
                  let pos = (index + offset + TABS.length) % TABS.length;
                  if (disabled(TABS[pos].id)) pos = (pos + offset + TABS.length) % TABS.length;
                  const next = TABS[pos].id;
                  document.getElementById(`mode-${next}`)?.focus();
                  onSelectTab(next);
                }}
              >
                <Icon aria-hidden />
                <span>{label}</span>
                {live && <i aria-hidden className={`ow-status-dot ow-status-dot--${capture?.paused ? "paused" : "danger"}`} />}
                {clock && <span className="ow-mode-clock" aria-hidden>{clock}</span>}
              </button>
            );
          })}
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
      <div className="ow-tabbed-content__body" id="mode-panel" role={hostMode ? undefined : "tabpanel"}
        aria-labelledby={hostMode ? undefined : `mode-${activeTab}`}>
        <OtherRecording.Provider value={walkthrough ? "walkthrough" : isRecording ? "dictation" : null}>
          <MeetingClock.Provider value={meeting}>{children}</MeetingClock.Provider>
        </OtherRecording.Provider>
      </div>
    </div>
  );
}
