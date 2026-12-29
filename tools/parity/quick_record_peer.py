"""Offscreen Windows Quick Record reference for studio_smoke.cjs --compare-python."""
import json
import os
from pathlib import Path
import sys
import tempfile


def render(output):
    from services.storage import credentials
    credentials.set_store(credentials.CredentialStore(credentials.memory_backend))
    from ui_qt.app import QtApplication
    from PyQt6.QtCore import QEvent, QPoint
    from PyQt6.QtGui import QFont, QFontDatabase
    from PyQt6.QtTest import QTest

    app = QtApplication()
    # Qt's offscreen plugin doesn't load the Windows system font database.
    for font in ("segoeui.ttf", "segoeuib.ttf", "seguisb.ttf", "arial.ttf", "consola.ttf"):
        QFontDatabase.addApplicationFont(str(Path(os.environ["WINDIR"]) / "Fonts" / font))
    app.app.setFont(QFont("Segoe UI", 10))

    from ui_qt.widgets import quick_record_stage, tabbed_content
    from ui_qt.dialogs import meeting_intro_dialog
    quick_record_stage.read_recent = lambda: []
    tabbed_content.meeting_mode_supported = lambda: True
    meeting_intro_dialog.maybe_show_meeting_mode_intro = lambda *args, **kwargs: None
    from ui_qt.main_window import MainWindow
    from ui_qt.widgets.quick_record_tab import QuickRecordTab
    from transcriber.remote_backend import RemoteLink

    window = MainWindow()
    try:
        window.show()
        # The offscreen screen reports 800 x 800. Use a 1080p work area at 150%.
        window._sync_page_size = lambda *args, **kwargs: None
        QTest.qWait(250)
        tab = window.findChild(QuickRecordTab)
        tab.set_model_selection("remote")
        window.set_remote_link(RemoteLink(
            state="connected", host="Studio computer", route="Tailscale",
            latency_ms=3.0, device="cpu", engine_label="Parakeet Unified EN 0.6B",
        ))
        tab._refresh_engine_status()
        tab.update_hotkeys("Num *", "Num -")
        tab.live_preview_check.blockSignals(True)
        tab.live_preview_check.setChecked(True)
        tab.live_preview_check.blockSignals(False)
        window.setFixedSize(1280, 672)
        QTest.qWait(350)

        def rect(widget):
            assert widget.isVisible()
            p = widget.mapTo(window, QPoint(0, 0))
            return [p.x(), p.y(), widget.width(), widget.height()]

        boxes = {
            "start": rect(tab.record_button),
            "engine": rect(tab.engine_name.parentWidget()),
            "options": rect(tab.options_card),
            "upload": rect(tab.drop_zone),
            "stage": rect(tab.stage),
        }
        if not window.grab().save(str(output / "quick-record-python.png")):
            raise RuntimeError("Could not render the reference")
        (output / "quick-record-python.json").write_text(json.dumps(boxes), encoding="utf8")
    finally:
        window._force_quit = True
        window.close()
        window.deleteLater()
        app.app.sendPostedEvents(None, QEvent.Type.DeferredDelete)
        app.app.processEvents()
        app.quit()


if __name__ == "__main__":
    sys.path.insert(0, str(Path(os.environ["OW_QT_SOURCE"]).resolve()))
    dest = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as profile:
        os.environ.update(OPENWHISPER_DATA_DIR=profile, QT_QPA_PLATFORM="offscreen", QT_SCALE_FACTOR="1")
        render(dest)
