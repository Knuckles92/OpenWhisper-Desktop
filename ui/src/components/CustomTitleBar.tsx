import { useEffect, useRef, useState } from "react";
import { Check, ChevronRight, Download } from "lucide-react";
import {
  isTauriRuntime,
  subscribeEvent,
  windowClose,
  windowIsMaximized,
  windowMinimize,
  windowStartDragging,
  windowToggleMaximize,
} from "../lib/ipc";
import type { HostViewMode } from "./HostDashboard";

export type ActiveMainTab = "quick_record" | "walkthrough" | "meeting";

export interface CustomTitleBarProps {
  clientOnly?: boolean;
  activeTab: ActiveMainTab;
  compactMode: boolean;
  hostMode: boolean;
  hostView: HostViewMode;
  sidebarOpen: boolean;
  availableUpdateVersion?: string | null;
  onOpenSettings: (destination?: string) => void;
  onOpenGuidedSetup: () => void;
  onExportHistory: () => void;
  onOpenWalkthroughLibrary: () => void;
  onMinimizeToTray: () => void;
  onQuit: () => void;
  onToggleSidebar: () => void;
  onOpenCalendar: () => void;
  onToggleCompactMode: () => void;
  onToggleHostMode: () => void;
  onSelectHostView: (view: HostViewMode) => void;
  onOpenScratchpad: () => void;
  onOpenStats: () => void;
  onOpenMeetingDashboard: () => void;
  onViewLogs: () => void;
  onExportLogs: () => void;
  onOpenLogsFolder: () => void;
  onCheckForUpdates: () => void;
  onOpenWhatsNew: () => void;
  onOpenAbout: () => void;
  onNotify?: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

type OpenMenuId = "file" | "view" | "help" | null;

const HOST_VIEW_LABELS: ReadonlyArray<{ id: HostViewMode; label: string }> = [
  { id: "flow", label: "Signal flow" },
  { id: "deck", label: "Bento deck" },
  { id: "map", label: "Constellation" },
];

export function CustomTitleBar({
  clientOnly = false,
  activeTab,
  compactMode,
  hostMode,
  hostView,
  sidebarOpen,
  availableUpdateVersion,
  onOpenSettings,
  onOpenGuidedSetup,
  onExportHistory,
  onOpenWalkthroughLibrary,
  onMinimizeToTray,
  onQuit,
  onToggleSidebar,
  onOpenCalendar,
  onToggleCompactMode,
  onToggleHostMode,
  onSelectHostView,
  onOpenScratchpad,
  onOpenStats,
  onOpenMeetingDashboard,
  onViewLogs,
  onExportLogs,
  onOpenLogsFolder,
  onCheckForUpdates,
  onOpenWhatsNew,
  onOpenAbout,
  onNotify,
}: CustomTitleBarProps) {
  const [openMenu, setOpenMenu] = useState<OpenMenuId>(null);
  const [hostSubmenuOpen, setHostSubmenuOpen] = useState(false);
  const [isMaximized, setIsMaximized] = useState(false);
  const menuBarRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;
    if (isTauriRuntime()) {
      void windowIsMaximized()
        .then((max) => {
          if (active) setIsMaximized(Boolean(max));
        })
        .catch(() => {});
    }
    void subscribeEvent("openwhisper://window-maximized", ({ maximized }) => {
      if (active) setIsMaximized(Boolean(maximized));
    })
      .then((fn) => {
        if (!active) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (!openMenu) {
      setHostSubmenuOpen(false);
      return;
    }
    const handlePointerDown = (e: MouseEvent) => {
      if (menuBarRef.current && !menuBarRef.current.contains(e.target as Node)) {
        setOpenMenu(null);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpenMenu(null);
      }
    };
    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [openMenu]);

  const sidebarLabel =
    activeTab === "walkthrough"
      ? "Walkthroughs"
      : activeTab === "meeting"
        ? "Past Meetings"
        : "History";

  const runAction = (fn: () => void) => {
    // The chosen row is about to disappear. A pop-up it opens returns focus to the menu button.
    menuBarRef.current?.querySelector<HTMLElement>(".ow-menubar-trigger--open")?.focus();
    setOpenMenu(null);
    setHostSubmenuOpen(false);
    fn();
  };

  const handleMinimize = () => {
    if (isTauriRuntime()) {
      void windowMinimize().catch(() => {
        onNotify?.("info", "Window minimize unavailable");
      });
    } else {
      onNotify?.("info", "Minimize (desktop window action)");
    }
  };

  const handleToggleMaximize = () => {
    if (compactMode) return;
    void windowToggleMaximize()
      .then((next) => setIsMaximized(Boolean(next)))
      .catch(() => {
        onNotify?.("info", "Window maximize unavailable");
      });
  };

  const handleClose = () => {
    if (isTauriRuntime()) {
      void windowClose(false).catch((err) => {
        onNotify?.("error", `Could not close this window. ${String(err)}`);
      });
    } else {
      onQuit();
    }
  };

  const handleDragMouseDown = (e: React.MouseEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    if (e.detail === 2) {
      handleToggleMaximize();
      return;
    }
    if (isTauriRuntime()) {
      void windowStartDragging().catch(() => {});
    }
  };

  return (
    <header id="customTitleBar" className="ow-titlebar" role="banner">
      {/* Left: 3-menu bar (File / View / Help) */}
      <div className="ow-titlebar__menus" ref={menuBarRef} role="menubar" aria-label="Application menu">
        {/* File menu */}
        <div className="ow-menubar-item">
          <button
            type="button"
            role="menuitem"
            aria-haspopup="menu"
            aria-expanded={openMenu === "file"}
            className={`ow-menubar-trigger ${openMenu === "file" ? "ow-menubar-trigger--open" : ""}`}
            onClick={() => setOpenMenu((m) => (m === "file" ? null : "file"))}
            onMouseEnter={() => {
              if (openMenu) setOpenMenu("file");
            }}
          >
            File
          </button>
          {openMenu === "file" && (
            <div className="ow-menu-dropdown" role="menu">
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(() => onOpenSettings())}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Settings</span>
                <span className="ow-menu-row__shortcut">Ctrl+,</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onOpenGuidedSetup)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Guided setup…</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(() => onOpenSettings("downloads"))}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Models &amp; engines...</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(() => onOpenSettings("hotkeys"))}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Hotkeys</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onExportHistory)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Export History…</span>
              </button>
              <div className="ow-menu-sep" role="separator" />
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onMinimizeToTray)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Minimize to Tray</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onQuit)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Exit</span>
                <span className="ow-menu-row__shortcut">Ctrl+Q</span>
              </button>
            </div>
          )}
        </div>

        {/* View menu */}
        <div className="ow-menubar-item">
          <button
            type="button"
            role="menuitem"
            aria-haspopup="menu"
            aria-expanded={openMenu === "view"}
            className={`ow-menubar-trigger ${openMenu === "view" ? "ow-menubar-trigger--open" : ""}`}
            onClick={() => setOpenMenu((m) => (m === "view" ? null : "view"))}
            onMouseEnter={() => {
              if (openMenu) setOpenMenu("view");
            }}
          >
            View
          </button>
          {openMenu === "view" && (
            <div className="ow-menu-dropdown" role="menu">
              <button
                type="button"
                role="menuitemcheckbox"
                aria-checked={sidebarOpen}
                disabled={compactMode || hostMode}
                className="ow-menu-row"
                onClick={() => runAction(onToggleSidebar)}
              >
                <span className="ow-menu-row__check">{sidebarOpen && !compactMode && !hostMode ? <Check size={12} /> : null}</span>
                <span className="ow-menu-row__label">{sidebarLabel}</span>
                <span className="ow-menu-row__shortcut">Ctrl+H</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onOpenCalendar)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">History Calendar</span>
                <span className="ow-menu-row__shortcut">Ctrl+Shift+D</span>
              </button>
              <button
                type="button"
                role="menuitemcheckbox"
                aria-checked={compactMode}
                disabled={hostMode}
                className="ow-menu-row"
                onClick={() => runAction(onToggleCompactMode)}
              >
                <span className="ow-menu-row__check">{compactMode ? <Check size={12} /> : null}</span>
                <span className="ow-menu-row__label">Compact Mode</span>
                <span className="ow-menu-row__shortcut">Ctrl+Shift+C</span>
              </button>
              {!clientOnly && <><button
                type="button"
                role="menuitemcheckbox"
                aria-checked={hostMode}
                className="ow-menu-row"
                onClick={() => runAction(onToggleHostMode)}
              >
                <span className="ow-menu-row__check">{hostMode ? <Check size={12} /> : null}</span>
                <span className="ow-menu-row__label">Host Mode</span>
                <span className="ow-menu-row__shortcut">Ctrl+Shift+H</span>
              </button>

              {/* Host View submenu */}
              <div
                className="ow-menu-subwrap"
                onMouseEnter={() => {
                  if (hostMode) setHostSubmenuOpen(true);
                }}
                onMouseLeave={() => setHostSubmenuOpen(false)}
              >
                <button
                  type="button"
                  role="menuitem"
                  aria-haspopup="menu"
                  aria-expanded={hostSubmenuOpen}
                  disabled={!hostMode}
                  className="ow-menu-row"
                  onClick={() => {
                    if (hostMode) setHostSubmenuOpen((v) => !v);
                  }}
                >
                  <span className="ow-menu-row__check" />
                  <span className="ow-menu-row__label">Host View</span>
                  <ChevronRight size={12} className="ow-menu-row__chevron" />
                </button>
                {hostMode && hostSubmenuOpen && (
                  <div className="ow-menu-dropdown ow-menu-dropdown--sub" role="menu">
                    {HOST_VIEW_LABELS.map((item) => (
                      <button
                        key={item.id}
                        type="button"
                        role="menuitemradio"
                        aria-checked={hostView === item.id}
                        className="ow-menu-row"
                        onClick={() => runAction(() => onSelectHostView(item.id))}
                      >
                        <span className="ow-menu-row__check">
                          {hostView === item.id ? <Check size={12} /> : null}
                        </span>
                        <span className="ow-menu-row__label">{item.label}</span>
                      </button>
                    ))}
                  </div>
                )}
              </div></>}

              <div className="ow-menu-sep" role="separator" />
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onOpenScratchpad)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Scratchpad</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onOpenStats)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Stats</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onOpenWalkthroughLibrary)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Walkthrough Library</span>
              </button>
              <div className="ow-menu-sep" role="separator" />
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onOpenMeetingDashboard)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Open Meeting Dashboard</span>
              </button>
            </div>
          )}
        </div>

        {/* Help menu */}
        <div className="ow-menubar-item">
          <button
            type="button"
            role="menuitem"
            aria-haspopup="menu"
            aria-expanded={openMenu === "help"}
            className={`ow-menubar-trigger ${openMenu === "help" ? "ow-menubar-trigger--open" : ""}`}
            onClick={() => setOpenMenu((m) => (m === "help" ? null : "help"))}
            onMouseEnter={() => {
              if (openMenu) setOpenMenu("help");
            }}
          >
            Help
          </button>
          {openMenu === "help" && (
            <div className="ow-menu-dropdown" role="menu">
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onViewLogs)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">View Logs…</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onExportLogs)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Export Logs…</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onOpenLogsFolder)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Open Logs Folder</span>
              </button>
              <div className="ow-menu-sep" role="separator" />
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onCheckForUpdates)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">Check for Updates...</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onOpenWhatsNew)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">What's New…</span>
              </button>
              <button type="button" role="menuitem" className="ow-menu-row" onClick={() => runAction(onOpenAbout)}>
                <span className="ow-menu-row__check" />
                <span className="ow-menu-row__label">About</span>
              </button>
            </div>
          )}
        </div>
      </div>

      {/* Center: Draggable window title */}
      <div
        className="ow-titlebar__drag"
        data-tauri-drag-region
        onMouseDown={handleDragMouseDown}
      >
        {!compactMode && (
          <span className="ow-titlebar__title" data-tauri-drag-region>
            {hostMode ? "RustyWhisper Host" : "RustyWhisper"}
          </span>
        )}
      </div>

      {/* Right: UpdateNoticeButton, Host Mode pill, and 3 crisp SVG window buttons */}
      <div className="ow-titlebar__right">
        {availableUpdateVersion && (
          <button
            id="updateNoticeButton"
            type="button"
            className="ow-update-notice-btn"
            onClick={onCheckForUpdates}
            title={`Update to ${availableUpdateVersion}`}
          >
            <Download size={13} />
            <span>{compactMode ? "Update" : `Update to ${availableUpdateVersion}`}</span>
          </button>
        )}

        {!compactMode && !clientOnly && (
          <button
            id="titleHostModeButton"
            type="button"
            role="switch"
            aria-checked={hostMode}
            className={`ow-host-pill ${hostMode ? "ow-host-pill--active" : ""}`}
            onClick={onToggleHostMode}
            title="Toggle Host Mode (Ctrl+Shift+H)"
          >
            Host Mode
          </button>
        )}

        <div className="ow-winbtns">
          <button
            type="button"
            className="ow-winbtn"
            onClick={handleMinimize}
            title="Minimize"
            aria-label="Minimize window"
          >
            <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
              <line x1="0" y1="5" x2="10" y2="5" stroke="currentColor" strokeWidth="1" />
            </svg>
          </button>

          {!compactMode && (
            <button
              type="button"
              className="ow-winbtn"
              onClick={handleToggleMaximize}
              title={isMaximized ? "Restore" : "Maximize"}
              aria-label={isMaximized ? "Restore window" : "Maximize window"}
            >
              {isMaximized ? (
                <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                  <rect x="0.5" y="2.5" width="7" height="7" fill="none" stroke="currentColor" strokeWidth="1" />
                  <path d="M2.5 2.5V0.5H9.5V7.5H7.5" fill="none" stroke="currentColor" strokeWidth="1" />
                </svg>
              ) : (
                <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                  <rect x="0.5" y="0.5" width="9" height="9" fill="none" stroke="currentColor" strokeWidth="1" />
                </svg>
              )}
            </button>
          )}

          <button
            type="button"
            className="ow-winbtn ow-winbtn--close"
            onClick={handleClose}
            title="Close"
            aria-label="Close window"
          >
            <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
              <line x1="0.5" y1="0.5" x2="9.5" y2="9.5" stroke="currentColor" strokeWidth="1" />
              <line x1="9.5" y1="0.5" x2="0.5" y2="9.5" stroke="currentColor" strokeWidth="1" />
            </svg>
          </button>
        </div>
      </div>
    </header>
  );
}
