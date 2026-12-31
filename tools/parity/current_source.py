"""Inventory live Python settings, UI and Rust command references without importing either app.

Use this as a review queue. Matches do not establish functional equivalence.
Run from the repository root with OW_QT_SOURCE set to the Python checkout.
"""
import argparse
import ast
import collections
import json
import os
from pathlib import Path
import re
import subprocess


ROOT = Path(__file__).resolve().parents[2]

# The UI uses one name for each operation. Keep checking the older shell
# commands too, including their input and result types and controller calls.
COMMAND_ALIASES = {
    "search_history": ("query_history", "history_sidebar_cards"),
    "get_meeting": ("get_meeting_detail", "get_meeting_detail"),
    "end_meeting": ("stop_meeting", "stop_meeting"),
    "finish_walkthrough": ("stop_walkthrough", "stop_interactive_walkthrough"),
    "list_uploads": ("list_upload_jobs", "list_upload_jobs"),
    "enqueue_upload": ("enqueue_upload_files", "enqueue_upload_batch"),
    **{f"{op}_{kind}": (f"{op}_{kind}_entry", f"{op}_{kind}_entry")
       for op in ("upsert", "delete") for kind in ("dictionary", "snippet")},
}


def setting_contract_issues(settings):
    """Check the evidence for keys whose use is confined to the schema or replaced."""
    schema = "crates/ow-core/src/settings.rs"
    host = "crates/ow-app/src/controller_host.rs"
    reviewed = {
        "custom_whisper_models": ("crates/ow-core/src/custom_speech.rs", ".custom_speech_models"),
        "meeting_cloud_consent_given": ("crates/ow-app/src/consent.rs", "async fn request_insights_consent("),
        "meeting_audio_upload_consent_given": ("crates/ow-app/src/consent.rs", "async fn request_openai_speaker_pass_consent("),
        "hf_hub_offline": (schema, 'all.remove("hf_hub_offline")'),
        "meeting_builtin_agent_last": (schema, "self.meeting_builtin_agent_last.as_str()"),
        "meeting_linux_preview_ack_version": (schema, "meeting_linux_preview_ack_version != LINUX_PREVIEW_VERSION"),
        "meeting_unsupported_platform_ack": (schema, "!self.meetings.meeting_unsupported_platform_ack"),
        "remote_host_invite_enabled": (host, ".generate_remote_pair_code(INVITE_TTL)"),
        "remote_host_invite_cache": (host, ".generate_remote_pair_code(INVITE_TTL)"),
        "remote_client_history": ("crates/ow-app/src/controller/remote.rs", "self.peers.history.active_session()"),
        "remote_host_manage_mcp": ("crates/ow-app/src/controller/remote.rs", "self.peers.mcp.active_grant()"),
        "whisper_device": ("crates/ow-engine/src/runtime.rs", "GpuBackendKind::Vulkan"),
        "whisper_compute_type": ("crates/ow-core/src/speech_models.rs", 'backend: "local_whisper"'),
        "whisper_gpu_offer_declined": ("crates/ow-core/src/speech_models.rs", 'backend: "local_whisper"'),
    }
    notes = (ROOT / "docs/audit/desktop.md").read_text(encoding="utf-8")
    issues = []
    for name, entry in settings.items():
        if entry["active_references"]:
            continue
        if name not in reviewed:
            issues.append(f"No use outside the schema or reviewed replacement for {name}")
            continue
        path, evidence = reviewed[name]
        source = (ROOT / path).read_text(encoding="utf-8").split("#[cfg(test)]", 1)[0]
        if evidence not in source or f"`{name}`" not in notes:
            issues.append(f"Review the implementation and decision for {name}")
        entry["reviewed_in"] = [path, "docs/audit/desktop.md"]
    # A diagnostic field or a selector alone is insufficient. Keep both ends
    # of previously disconnected workflows in the repeat audit.
    for name, paths in {
        "meeting_language": ("ui/src/pages/settings/MeetingPages.tsx", "crates/ow-meeting/src/asr.rs",
                             "crates/ow-app/src/controller/meetings.rs"),
        "meeting_redecode_coverage_guard": ("ui/src/pages/settings/MeetingPages.tsx",
                                             "ui/src/pages/settings/AppSystemPages.tsx"),
        "typesafe_text_model": ("ui/src/pages/settings/MeetingPages.tsx", "crates/ow-ai/src/judge/mod.rs"),
    }.items():
        for path in paths:
            if path not in settings.get(name, {}).get("active_references", []):
                issues.append(f"Check {name} in {path}")
    return issues


def command_contract_issues(commands, missing):
    shell = (ROOT / "src-tauri/src/ipc.rs").read_text(encoding="utf-8")
    controller = (ROOT / "crates/ow-app/src/controller/uploads.rs").read_text(encoding="utf-8")
    issues = []

    def inspect(name):
        function = re.search(
            rf"pub (?:async )?fn {name}\((.*?)\)\s*->\s*([^{{]+)\{{(.*?)^\}}", shell, re.S | re.M
        )
        if not function:
            raise ValueError(f"Missing or unrecognized command {name}")
        args, result, body = (re.sub(r"\s+", "", s) for s in function.groups())
        return args.rstrip(","), result, body

    for name in missing:
        if name not in COMMAND_ALIASES:
            issues.append(f"No UI binding or documented alias for {name}")
            continue
        primary, method = COMMAND_ALIASES[name]
        if primary not in commands or primary in missing:
            issues.append(f"{name} has no active UI command {primary}")
            continue
        args, result, body = inspect(name)
        target_args, target_result, target_body = inspect(primary)
        if name == "search_history":
            dispatch = "ctrl.history_sidebar_cards(query.unwrap_or_default())"
            if dispatch not in body or dispatch not in target_body:
                issues.append("History aliases must pass the same search filters and defaults")
        if name == "enqueue_upload":
            target_args = target_args.removesuffix(",options:Option<ow_engine::batch::UploadOptions>")
            default_call = "self.enqueue_upload_batch(files,model_id,Default::default())"
            if default_call not in re.sub(r"\s+", "", controller):
                issues.append("Upload alias no longer uses the default options")
            method = "enqueue_upload_files"
        if (args, result) != (target_args, target_result):
            issues.append(f"Signature mismatch between {name} and {primary}")
        if f".{method}(" not in body or f".{COMMAND_ALIASES[name][1]}(" not in target_body:
            issues.append(f"Review the controller calls in {name} and {primary}")
    return issues


def git(directory, *args):
    return subprocess.check_output(["git", "--no-optional-locks", "-C", directory, *args]).decode()


def files(directory):
    names = git(directory, "ls-files", "-z", "--cached", "--others", "--exclude-standard")
    return sorted(f for f in names.split("\0") if f and (directory / f).is_file())


def settings_keys(tree):
    for cls in tree.body:
        if not isinstance(cls, ast.ClassDef) or cls.name != "SettingsKey":
            continue
        for decl in cls.body:
            if isinstance(decl, ast.AnnAssign) and isinstance(decl.value, ast.Call):
                args = decl.value.args
                if args and isinstance(args[0], ast.Constant) and isinstance(args[0].value, str):
                    yield decl.target.id, args[0].value


def collect_python(root):
    modules, tests, sources = {}, {}, []
    refs = collections.defaultdict(set)
    keys = {}
    for name in files(root):
        if not name.endswith(".py"):
            sources.append(name)
            continue
        tree = ast.parse((root / name).read_bytes(), filename=name)
        if name == "services/settings/core.py":
            keys = dict(settings_keys(tree))
        definitions = []
        for node in ast.walk(tree):
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                definitions.append(f"{node.name}:{node.lineno}")
            if isinstance(node, ast.Attribute) and isinstance(node.value, ast.Name):
                if node.value.id == "SettingsKey":
                    refs[node.attr].add(name)
        if name.startswith("tests/"):
            tests[name] = definitions
        else:
            modules[name] = definitions
    if not keys:
        raise RuntimeError("No SettingsKey declarations found. Review the current schema format.")
    return modules, tests, sources, keys, refs


def collect_rust():
    refs = collections.defaultdict(set)
    for name in files(ROOT):
        if not name.startswith(("crates/", "src-tauri/src/", "ui/src/")):
            continue
        if not name.endswith((".rs", ".ts", ".tsx")) or "/src/" not in name:
            continue
        if "/__tests__/" in name or "/tests/" in name or name.endswith((".test.ts", ".test.tsx")):
            continue
        source = (ROOT / name).read_text(encoding="utf-8")
        if name.endswith(".rs"):
            source = re.sub(r"(?ms)^#\[cfg\(test\)\]\s*mod \w+\s*\{.*?^}", "", source)
        source = re.sub(r"(?m)^[ \t]*//.*$", "", source)
        for word in set(re.findall(r"\b[a-zA-Z][a-zA-Z0-9_]+\b", source)):
            refs[word].add(name)
    shell = (ROOT / "src-tauri/src/lib.rs").read_text(encoding="utf-8")
    bridge = (ROOT / "ui/src/lib/ipc.ts").read_text(encoding="utf-8")
    if "with_commands!(tauri::generate_handler)" not in shell:
        raise ValueError("Review how the legacy desktop registers its command list")
    registered = (ROOT / "src-tauri/src/commands.rs").read_text(encoding="utf-8")
    commands = sorted(set(re.findall(r"\$crate::\w+::([a-z_0-9]+)\s*,", registered)))
    if not commands:
        raise ValueError("No registered desktop commands found")
    return refs, commands, [name for name in commands if f'"{name}"' not in bridge]


def inventory(root):
    modules, tests, sources, keys, refs = collect_python(root)
    target, commands, missing = collect_rust()
    settings = {}
    for key, name in sorted(keys.items()):
        camel = re.sub("_([a-z])", lambda match: match.group(1).upper(), name)
        matches = target[name] | target[camel]
        matches.discard("crates/ow-core/src/settings.rs")
        # These paths can document, export, reset or type a key without using it.
        passive = {"crates/ow-cli/src/diagnostics.rs", "crates/ow-db/src/backup.rs",
                   "ui/src/lib/ipc.ts"}
        settings[name] = {
            "constant": key,
            "python": sorted(file for file in refs[key] if not file.startswith("tests/")),
            "rust_or_ui": sorted(matches),
            "active_references": sorted(matches - passive),
        }
    return {
        "python_head": git(root, "rev-parse", "HEAD").strip(),
        "python_status": git(root, "status", "--short").splitlines(),
        "rust_head": git(ROOT, "rev-parse", "HEAD").strip(),
        "rust_status": git(ROOT, "status", "--short").splitlines(),
        "settings": settings,
        "setting_contract_issues": setting_contract_issues(settings),
        "registered_commands": commands,
        "commands_without_literal_in_ipc": missing,
        "command_contract_issues": command_contract_issues(commands, missing),
        "python_modules": modules,
        "python_tests": tests,
        "other_source_files": sources,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", default=os.getenv("OW_QT_SOURCE", r"D:\coding\whisper_local"), type=Path)
    parser.add_argument("--output", type=Path, default=ROOT / "target" / "parity" / "current-source.json")
    args = parser.parse_args()
    report = inventory(args.source)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print("Python", report["python_head"], "local changes", len(report["python_status"]))
    print("Rust", report["rust_head"], "local changes", len(report["rust_status"]))
    for group in ("python_modules", "python_tests", "other_source_files", "settings", "registered_commands"):
        print(group, len(report[group]))
    print("Settings without a use beyond schema, backup, diagnostics and IPC (Python references shown)")
    for key, entry in report["settings"].items():
        if not entry["active_references"]:
            print(key, len(entry["python"]))
    print("Commands without a literal in ipc.ts", report["commands_without_literal_in_ipc"])
    print("Command alias contract issues", report["command_contract_issues"])
    print("Setting contract issues", report["setting_contract_issues"])
    print("Review candidates only. The full index is in", args.output)
    if report["command_contract_issues"] or report["setting_contract_issues"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
