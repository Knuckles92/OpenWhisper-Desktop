"""Compare the Windows loading DIBs to the original Qt card at the same pulse phase."""
from pathlib import Path
import os
import sys
import tempfile


def compare(folder):
    from PyQt6.QtGui import QColor, QFont, QFontDatabase, QImage, QPainter
    from PyQt6.QtWidgets import QApplication
    from ui_qt.loading_screen import LoadingScreen
    from ui_qt.utils.palette import palette_for, set_current_palette

    app = QApplication([])
    for face in ("segoeui.ttf", "segoeuib.ttf", "seguisb.ttf", "arial.ttf"):
        QFontDatabase.addApplicationFont(str(Path(os.environ["WINDIR"]) / "Fonts" / face))
    app.setFont(QFont("Segoe UI", 10))
    canvas = QImage(928, 624, QImage.Format.Format_RGB32)
    canvas.fill(QColor("#838383"))
    painter = QPainter(canvas)
    try:
        for row, theme in enumerate(("dark", "light")):
            set_current_palette(palette_for(theme))
            screen = LoadingScreen()
            try:
                screen._glow_phase = lambda: 0.0
                screen.update_status("Creating interface...")
                screen.update_progress("Setting up windows...")
                reference = screen.grab().toImage()
                raw = (folder / f"loading-{theme}.bgra").read_bytes()
                if len(raw) != 450 * 300 * 4 or (reference.width(), reference.height()) != (450, 300):
                    raise ValueError("Expected a pair of 450 by 300 loading cards")
                native = QImage(raw, 450, 300, QImage.Format.Format_ARGB32)
                painter.drawImage(9, 8 + row * 308, reference)
                painter.drawImage(469, 8 + row * 308, native)
            finally:
                screen.close()
    finally:
        painter.end()
    if not canvas.save(str(folder / "loading-comparison.png")):
        raise RuntimeError("Could not save the loading screen comparison")


if __name__ == "__main__":
    sys.path.insert(0, str(Path(os.environ["OW_QT_SOURCE"]).resolve()))
    with tempfile.TemporaryDirectory() as profile:
        os.environ.update(OPENWHISPER_DATA_DIR=profile, QT_QPA_PLATFORM="offscreen", QT_SCALE_FACTOR="1")
        compare(Path(os.environ["OW_LOADING_FRAMES"]))
