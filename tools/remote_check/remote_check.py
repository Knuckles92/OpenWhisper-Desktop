#!/usr/bin/env python3
"""Run the CI checks for a commit on your own Windows, macOS and Linux machines over SSH.

    python tools/remote_check/remote_check.py                 # HEAD, every configured machine
    python tools/remote_check/remote_check.py my-branch --only windows
    python tools/remote_check/remote_check.py --worktree      # include uncommitted files

The same file is copied to each machine and run there with `--runner`, so it needs only the
standard library and must keep working on Python 3.9. See README.md for the machine setup.
"""

import argparse
import json
import os
import platform
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

SYSTEMS = ("windows", "macos", "linux")
ROOT_NAME = "ow-check"
REF_PREFIX = "refs/ow-check/"
STEP_TIMEOUT_SECONDS = 45 * 60
MIN_FREE_GB = 8
# Windows gives an SSH login no desktop session. The per-session and machine-wide update locks are
# then the same lock, so this test can't pass there. GitHub and "local" runs still cover it.
NEEDS_WINDOWS_SESSION = "setup_app_and_updater_use_one_install_id"
print_lock = threading.Lock()


def say(text):
    with print_lock:
        print(text, flush=True)


# ---------------------------------------------------------------- on this computer


def git(*args, env=None):
    done = subprocess.run(["git", *args], capture_output=True, text=True, env=env)
    if done.returncode != 0:
        sys.exit("git {} failed: {}".format(args[0], done.stderr.strip()))
    return done.stdout.strip()


def snapshot_worktree():
    """Commit the working files, untracked ones included, without touching the index or branch."""
    top = git("rev-parse", "--show-toplevel")
    with tempfile.TemporaryDirectory() as folder:
        env = dict(os.environ, GIT_INDEX_FILE=str(Path(folder) / "index"))
        git("-C", top, "read-tree", "HEAD", env=env)
        git("-C", top, "add", "-A", env=env)
        tree = git("-C", top, "write-tree", env=env)
    return git("commit-tree", tree, "-p", "HEAD", "-m", "Uncommitted files for a remote check")


def configured_hosts():
    hosts = {}
    for system in SYSTEMS:
        done = subprocess.run(
            ["git", "config", "--get", "owcheck." + system], capture_output=True, text=True
        )
        if done.stdout.strip():
            hosts[system] = done.stdout.strip()
    return hosts


def check_host(system, host, sha, bundle, results):
    """Copy the commit to one machine, run the checks there, and store its report."""
    ssh_options = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=15", "-o", "ServerAliveInterval=20"]
    python = "python" if system == "windows" else "python3"
    label = "[{}]".format(system).ljust(10)
    results[system] = {"ok": False, "error": "could not reach the machine", "steps": []}

    if host == "local":
        incoming = Path.home() / ROOT_NAME / "incoming"
        incoming.mkdir(parents=True, exist_ok=True)
        runner = incoming / (sha + ".py")
        shutil.copyfile(str(bundle), str(incoming / (sha + ".bundle")))
        shutil.copyfile(__file__, str(runner))
        command = [sys.executable, str(runner), "--runner", sha]
    else:
        make_folder = "import os; os.makedirs('{}/incoming', exist_ok=True)".format(ROOT_NAME)
        target = "{}:{}/incoming/{}".format(host, ROOT_NAME, sha)
        for copy in (
            ["ssh", *ssh_options, host, '{} -c "{}"'.format(python, make_folder)],
            ["scp", "-q", *ssh_options, str(bundle), target + ".bundle"],
            ["scp", "-q", *ssh_options, __file__, target + ".py"],
        ):
            done = subprocess.run(copy, capture_output=True, text=True, errors="replace")
            if done.returncode != 0:
                results[system]["error"] = done.stderr.strip()[-600:]
                return
        run = "{} {}/incoming/{}.py --runner {}".format(python, ROOT_NAME, sha, sha)
        if system == "linux":
            # Give way to whatever else the machine does: an idle CPU share and a memory ceiling.
            run = (
                "if command -v systemd-run >/dev/null; then systemd-run --user --scope -q "
                "-p CPUWeight=20 -p MemoryMax=8G {0}; else {0}; fi".format(run)
            )
        command = ["ssh", *ssh_options, host, run]
    process = subprocess.Popen(
        command,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        stdin=subprocess.DEVNULL,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    results[system]["error"] = "the connection ended before the checks finished"
    for line in process.stdout:
        line = line.rstrip()
        if line.startswith("REPORT "):
            results[system] = json.loads(line[len("REPORT "):])
        elif line and line != "ALIVE" and not line.startswith("** "):
            say("{} {}".format(label, line))
    process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("ref", nargs="?", default="HEAD", help="commit or branch (default HEAD)")
    parser.add_argument("--worktree", action="store_true", help="check the uncommitted files too")
    parser.add_argument("--only", help="comma-separated: windows,macos,linux")
    args = parser.parse_args()

    hosts = configured_hosts()
    if args.only:
        wanted = args.only.split(",")
        missing = [name for name in wanted if name not in hosts]
        if missing:
            sys.exit("No machine is configured for: {}".format(", ".join(missing)))
        hosts = {name: hosts[name] for name in wanted}
    if not hosts:
        sys.exit("No machines are configured. See tools/remote_check/README.md.")

    sha = snapshot_worktree() if args.worktree else git("rev-parse", args.ref + "^{commit}")
    say("Checking {} on {}".format(sha[:10], ", ".join(hosts)))
    started = time.time()
    results = {}
    with tempfile.TemporaryDirectory() as folder:
        bundle = Path(folder) / "source.bundle"
        git("update-ref", REF_PREFIX + sha, sha)
        try:
            git("bundle", "create", "-q", str(bundle), REF_PREFIX + sha)
        finally:
            git("update-ref", "-d", REF_PREFIX + sha)
        threads = [
            threading.Thread(target=check_host, args=(system, host, sha, bundle, results), daemon=True)
            for system, host in hosts.items()
        ]
        for thread in threads:
            thread.start()
        for thread in threads:
            while thread.is_alive():
                thread.join(0.5)  # short waits keep Ctrl+C working on Windows

    say("\n{} in {}".format(sha[:10], minutes(time.time() - started)))
    for system in hosts:
        report = results[system]
        timings = ", ".join("{} {}".format(s["name"], minutes(s["seconds"])) for s in report["steps"])
        say("  {} {}  {}".format(system.ljust(8), "passed" if report["ok"] else "FAILED", timings))
        if report.get("error"):
            say("           {}".format(report["error"]))
    sys.exit(0 if all(results[system]["ok"] for system in hosts) else 1)


def minutes(seconds):
    return "{}:{:02d}".format(int(seconds) // 60, int(seconds) % 60)


# ---------------------------------------------------------------- on the build machine


class Stopped(Exception):
    """The computer that asked for the checks went away."""


class Runner:
    def __init__(self, sha):
        self.sha = sha
        self.system = {"Windows": "windows", "Darwin": "macos"}.get(platform.system(), "linux")
        self.root = Path.home() / ROOT_NAME
        self.repo = self.root / "repo"
        self.logs = self.root / "logs"
        self.steps = []
        self.processes = set()
        self.stopped = threading.Event()
        self.env = self.build_env()

    def build_env(self):
        env = dict(os.environ, CARGO_TERM_COLOR="never", CARGO_INCREMENTAL="0", CI="true")
        env["CARGO_TARGET_DIR"] = str(self.root / "target")
        cores = os.cpu_count() or 4
        env["CARGO_BUILD_JOBS"] = str(cores if cores <= 4 else cores * 2 // 3)
        path = []
        if (self.root / "rustup").is_dir():
            env["RUSTUP_HOME"] = str(self.root / "rustup")
            env["CARGO_HOME"] = str(self.root / "cargo")
            path.append(str(self.root / "cargo" / "bin"))
        node = self.root / "node"
        if node.is_dir():
            path.append(str(node if self.system == "windows" else node / "bin"))
        env["PATH"] = os.pathsep.join(path + [env.get("PATH", "")])
        # Keep tests away from the owner's OpenWhisper data, keychain and desktop session.
        home = self.root / "home"
        home.mkdir(parents=True, exist_ok=True)
        if self.system == "windows":
            env["APPDATA"] = str(home / "Roaming")
            env["LOCALAPPDATA"] = str(home / "Local")
            for name in ("APPDATA", "LOCALAPPDATA"):
                Path(env[name]).mkdir(exist_ok=True)
        else:
            env["HOME"] = str(home)
            for name in ("DISPLAY", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"):
                env.pop(name, None)
        return env

    def step(self, name, command, cwd=None):
        """Run one check. Returns True when it passes; prints the end of its log when it fails."""
        if self.stopped.is_set():
            raise Stopped()
        log = self.logs / (name.replace(" ", "-") + ".log")
        started = time.time()
        program = shutil.which(command[0], path=self.env["PATH"]) or command[0]
        options = {}
        if self.system == "windows":
            options["creationflags"] = subprocess.BELOW_NORMAL_PRIORITY_CLASS
        else:
            options["start_new_session"] = True
        with open(log, "wb") as output:
            process = subprocess.Popen(
                [program, *command[1:]],
                cwd=str(cwd or self.repo),
                env=self.env,
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=subprocess.STDOUT,
                **options
            )
            self.processes.add(process)
            try:
                code = process.wait(timeout=STEP_TIMEOUT_SECONDS)
            except subprocess.TimeoutExpired:
                self.kill(process)
                code = "timeout"
            finally:
                self.processes.discard(process)
        if self.stopped.is_set():
            raise Stopped()
        seconds = time.time() - started
        ok = code == 0
        self.steps.append({"name": name, "ok": ok, "seconds": round(seconds)})
        self.tell("{} {} ({})".format("ok  " if ok else "FAIL", name, minutes(seconds)))
        if not ok:
            self.tell("exit {}; full log: {}".format(code, log))
            for line in failure_lines(log.read_text(encoding="utf-8", errors="replace")):
                self.tell("  | " + line)
        return ok

    def kill(self, process):
        if self.system == "windows":
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True)
        else:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass

    def tell(self, text):
        try:
            say(text)
        except OSError:
            self.stop()

    def stop(self):
        self.stopped.set()
        for process in list(self.processes):
            self.kill(process)

    def heartbeat(self):
        while not self.stopped.wait(15):
            self.tell("ALIVE")

    def together(self, *jobs):
        """Run independent groups of steps at once, and wait for all of them."""
        outcomes = [False] * len(jobs)

        def work(index, job):
            try:
                outcomes[index] = job()
            except Stopped:
                pass

        threads = [threading.Thread(target=work, args=item) for item in enumerate(jobs)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        if self.stopped.is_set():
            raise Stopped()
        return all(outcomes)

    def git(self, *args):
        done = subprocess.run(
            ["git", "-C", str(self.repo), *args], capture_output=True, text=True, errors="replace"
        )
        if done.returncode != 0:
            raise RuntimeError("git {}: {}".format(args[0], done.stderr.strip()))

    def checkout(self):
        if not (self.repo / ".git").is_dir():
            self.repo.mkdir(parents=True, exist_ok=True)
            self.git("init", "-q")
        ref = REF_PREFIX + "current"
        bundle = self.root / "incoming" / (self.sha + ".bundle")
        self.git("fetch", "-q", "--force", str(bundle), REF_PREFIX + self.sha + ":" + ref)
        # Checking out in place touches only the files that differ, so Cargo rebuilds only those.
        self.git("checkout", "-q", "--force", "--detach", ref)
        self.git("clean", "-q", "-ffdx", "-e", "node_modules")
        bundle.unlink()

    def make_room(self):
        target = self.root / "target"
        free = shutil.disk_usage(str(self.root)).free / 1e9
        if free < MIN_FREE_GB and target.is_dir():
            self.tell("Only {:.1f} GB free, so this build starts clean.".format(free))
            shutil.rmtree(str(target))
            free = shutil.disk_usage(str(self.root)).free / 1e9
        if free < MIN_FREE_GB:
            raise RuntimeError("only {:.1f} GB of disk is free".format(free))

    def ui(self):
        npm = ["npm", "--prefix", "ui"]
        if not self.step("ui install", npm + ["ci", "--no-audit", "--no-fund"]):
            return False
        return self.together(
            lambda: self.step("ui typecheck", npm + ["run", "typecheck"]),
            lambda: self.step("ui test", npm + ["test"]),
            lambda: self.step("ui build", npm + ["run", "build"]),
        )

    def packaging(self):
        if self.system == "windows":
            script = str(Path("packaging") / "tests" / "windows-editions.ps1")
            shell = "pwsh" if shutil.which("pwsh", path=self.env["PATH"]) else "powershell"
            return self.step("packaging", [shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script])
        if self.system == "linux":
            entry = "packaging/linux/openwhisper.desktop"
            return self.step(
                "packaging",
                ["bash", "-ec", "for f in packaging/linux/build-deb.sh packaging/macos/build-dmg.sh "
                 "packaging/unix-edition.sh; do bash -n $f; done; "
                 "bash packaging/tests/unix-editions.sh; desktop-file-validate " + entry],
            )
        return True

    def checks(self):
        """The same checks as .github/workflows/ci.yml. Keep the two in step."""
        cargo = ["cargo"]
        # The Tauri crate embeds ui/dist, so the workspace steps wait for the UI build.
        ok = self.together(
            lambda: self.step("format", cargo + ["fmt", "--all", "--", "--check"]),
            self.packaging,
            self.ui,
            lambda: self.step("rune ui", cargo + ["run", "--locked", "--", "--verify-bundled-ui"]),
        )
        tests = ["test", "--workspace", "--locked", "--no-fail-fast"]
        if self.system == "windows" and "SSH_CONNECTION" in os.environ:
            self.tell("Skipping {}: it can't run over SSH.".format(NEEDS_WINDOWS_SESSION))
            tests += ["--", "--skip", NEEDS_WINDOWS_SESSION]
        rust = [
            ("clippy", ["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]),
            ("tests", tests),
        ]
        if self.system == "linux":
            rust.append(("ui types", ["test", "-p", "openwhisper-app", "--features", "bindings",
                                      "--lib", "bindings::"]))
        rust.append(("cli self-test", ["run", "-p", "ow-cli", "--", "--self-test"]))
        for name, command in rust:
            ok = self.step(name, cargo + command) and ok
        return ok

    def run(self):
        if self.system != "windows":
            os.nice(10)
        self.logs.mkdir(parents=True, exist_ok=True)
        threading.Thread(target=self.heartbeat, daemon=True).start()
        report = {"ok": False}
        with open(self.root / "lock", "a+") as lock:
            try:
                self.wait_for_turn(lock)
                self.make_room()
                self.checkout()
                report["ok"] = self.checks()
            except Stopped:
                return
            except (RuntimeError, OSError) as error:
                report["error"] = str(error)
        report["steps"] = self.steps
        self.tell("REPORT " + json.dumps(report))

    def wait_for_turn(self, lock):
        """One run at a time per machine. The system drops the lock if this process dies."""
        told = False
        while not try_lock(lock):
            if self.stopped.wait(2):
                raise Stopped()
            if not told:
                self.tell("Waiting for another run on this machine to finish.")
                told = True


def try_lock(file):
    try:
        if os.name == "nt":
            import msvcrt

            file.seek(0)
            msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return True
    except OSError:
        return False


def failure_lines(text):
    """The lines that say what failed, then the end of the log."""
    lines = text.splitlines()
    marks = ("error", "FAILED", "panicked at", "test result: FAILED")
    named = [line for line in lines[:-25] if line.startswith(marks) or "panicked at" in line
             or line.endswith("... FAILED")]
    return named[:40] + lines[-25:]


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--runner":
        if hasattr(sys.stdout, "reconfigure"):
            sys.stdout.reconfigure(encoding="utf-8", errors="replace")
        Runner(sys.argv[2]).run()
        Path(__file__).unlink()
    else:
        try:
            main()
        except KeyboardInterrupt:
            sys.exit("Stopped. The machines stop their work within a minute.")
