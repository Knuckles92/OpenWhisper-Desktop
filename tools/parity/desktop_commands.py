"""Exercise the public desktop command line without opening a native window."""
import argparse
import json
import mmap
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


def check(bin_dir: Path) -> None:
    suffix = ".exe" if os.name == "nt" else ""
    desktop = (bin_dir / ("openwhisper" + suffix)).resolve(strict=True)
    cli = (bin_dir / ("openwhisper-cli" + suffix)).resolve(strict=True)
    # Older desktop builds treated unknown switches as ordinary GUI startup.
    # Refuse to invoke one unless it includes the shared headless dispatcher.
    with desktop.open("rb") as binary, mmap.mmap(binary.fileno(), 0, access=mmap.ACCESS_READ) as image:
        if image.find(b"Usage: openwhisper-cli <command> [options]") < 0 or image.find(b"--workflow-smoke <report.json>") < 0:
            raise ValueError("Build the desktop with headless command support before running this test")
    with TemporaryDirectory(prefix="ow command check ") as directory:
        profile = Path(directory)
        env = {**os.environ, "OPENWHISPER_DATA_DIR": directory, "OPENWHISPER_DISABLE_PLUGINS": "1"}
        logs = profile / "logs"
        logs.mkdir()
        record = "2026-01-02 03:04:05,006 - INFO - check - temporary test record"
        (logs / "openwhisper.log").write_text(record + "\n", encoding="utf-8")

        def run(*args, executable=desktop):
            result = subprocess.run(
                [str(executable), *args], cwd=directory, env=env, timeout=90,
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            )
            if result.returncode:
                raise RuntimeError(f"{args} exited with {result.returncode}: {result.stderr.decode('utf-8', errors='replace')}")
            return result.stdout.decode("utf-8").strip()

        assert run("--version") == run("--version", executable=cli) != ""
        help_text = run("--help")
        for option in ("--export-log", "--diagnostics", "--api", "--channel", "--self-test", "--workflow-smoke"):
            assert option in help_text, option
        for option in ("--api", "--channel", "--mcp"):
            assert "Usage:" in run(option, "--help"), option
        run("--diagnostics", "support.json")
        assert json.loads((profile / "support.json").read_bytes())
        run("--export-log", "2026-01-02", "export.txt")
        assert record in (profile / "export.txt").read_text(encoding="utf-8")
        run("--workflow-smoke", "workflow.json")
        report = json.loads((profile / "workflow.json").read_bytes())
        assert report["passed"] and report["repeats"] > 0
        run("--self-test", "--installed", "--install-dir", str(desktop.parent))
        print(f"{bin_dir.name} desktop flags passed, including {report['repeats']} synthetic dictations")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", type=Path, nargs="+", help="Staged release folder with embedded assets")
    for stage in parser.parse_args().stage:
        check(stage)
