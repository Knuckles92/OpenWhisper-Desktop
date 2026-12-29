export interface FooterBarProps {
  compactMode: boolean;
  showTrayButton?: boolean;
  minimizeHotkey?: string;
  onMinimizeToTray: () => void;
  onOpenStats: () => void;
  onOpenSettings: () => void;
  onQuit: () => void;
}

export function FooterBar({
  compactMode,
  showTrayButton = true,
  minimizeHotkey,
  onMinimizeToTray,
  onOpenStats,
  onOpenSettings,
  onQuit,
}: FooterBarProps) {
  return (
    <footer id="footerBar" className="ow-footerbar">
      {showTrayButton && (
        <button
          type="button"
          className="ow-footerbar__btn ow-footerbar__btn--tray"
          onClick={onMinimizeToTray}
          title={minimizeHotkey ? `Minimize to Tray (${minimizeHotkey})` : "Minimize to Tray"}
        >
          Minimize to Tray
        </button>
      )}

      {!compactMode && (
        <button
          type="button"
          className="ow-footerbar__btn ow-footerbar__btn--stats"
          onClick={onOpenStats}
          title="View dictation and host statistics"
        >
          Stats
        </button>
      )}

      <button
        type="button"
        className="ow-footerbar__btn ow-footerbar__btn--settings"
        onClick={onOpenSettings}
        title="Settings (Ctrl+,)"
      >
        Settings
      </button>

      <button
        type="button"
        className="ow-footerbar__btn ow-footerbar__btn--quit"
        onClick={onQuit}
        title="Quit (Ctrl+Q)"
      >
        Quit
      </button>
    </footer>
  );
}
