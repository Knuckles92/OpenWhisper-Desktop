"""Compare synthetic reader documents with the current offscreen Qt app."""
import json
import os
from pathlib import Path
import sys
import tempfile
from unittest.mock import patch


SAMPLES = [
    "## a.mp3\n\nHello **there**",
    "## Topics\n\n- [x] done\n- [ ] send",
    "Hello\nworld\n\nhello **test**\n\none  \ntwo",
    "Name | Status\n--- | ---\n*Sam* | ~~Late~~ [ready](https://example.org)",
    "plain __bold__ **bold** `code` *text*",
    "## Résumé\n\nالعربية עברית 日本語",
]


def examples(folder):
    from PyQt6.QtWidgets import QApplication, QFileDialog
    from ui_qt.dialogs.transcript_viewer_dialog import TranscriptViewerDialog

    app = QApplication([])
    dialog = TranscriptViewerDialog()
    copied = []
    dialog.copy_requested.connect(copied.append)
    records = []
    for index, text in enumerate(SAMPLES):
        title = f"Sample {index}"
        dialog.set_transcript(text, title=title)
        dialog.copy_btn.click()
        dialog.copy_plain_text()
        record = {"source": {"title": title, "text": text}, "copy": copied[-2], "plain": copied[-1]}
        for extension, save in (("md", dialog.save_as_markdown), ("txt", dialog.save_as_text)):
            destination = folder / f"sample-{index}.{extension}"
            with patch.object(QFileDialog, "getSaveFileName", return_value=(str(destination), "")):
                assert save() == destination
            record[extension] = destination.read_text(encoding="utf-8")
        records.append(record)
    dialog.close()
    app.quit()
    return records


if __name__ == "__main__":
    sys.path.insert(0, str(Path(os.environ["OW_QT_SOURCE"]).resolve()))
    with tempfile.TemporaryDirectory() as profile:
        os.environ.update(OPENWHISPER_DATA_DIR=profile, QT_QPA_PLATFORM="offscreen")
        print(json.dumps(examples(Path(profile)), ensure_ascii=True))
