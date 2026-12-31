"""Compare public API declarations in a local Python checkout with the Rust tree.

Read source and schema files only. This never imports OpenWhisper or opens its
settings or database. A match covers declarations, not implementation behavior.
"""
from __future__ import annotations

import argparse
import ast
import json
import os
from pathlib import Path
import re


ROOT = Path(__file__).resolve().parents[2]
RUST = ROOT / "crates/ow-automation/src"


def read(path: Path) -> str:
    return path.read_text(encoding="utf-8-sig")


def declarations(source: Path) -> tuple[dict[str, set[str]], dict[tuple[str, str], str]]:
    tools, routes = {}, {}
    for path in (source / "automation/api.py", source / "agent_api/app.py",
                 *sorted((source / "agent_mcp").glob("*.py"))):
        for fn in ast.walk(ast.parse(read(path), filename=str(path))):
            if not isinstance(fn, (ast.FunctionDef, ast.AsyncFunctionDef)):
                continue
            for dec in fn.decorator_list:
                if not isinstance(dec, ast.Call) or not isinstance(dec.func, ast.Attribute):
                    continue
                if dec.func.attr == "tool" and ast.unparse(dec.func.value) == "mcp":
                    tools[fn.name] = {a.arg for a in (*fn.args.args, *fn.args.kwonlyargs)}
                elif dec.func.attr in {"get", "post", "put", "patch", "delete"}:
                    op = next((ast.literal_eval(k.value) for k in dec.keywords
                               if k.arg == "operation_id"), "")
                    routes[dec.func.attr, ast.literal_eval(dec.args[0])] = op
    return tools, routes


def registry() -> dict[str, set[str]]:
    schema = json.loads(read(RUST / "mcp/app_tools.json"))
    result = {tool["name"]: set(tool["inputSchema"]["properties"]) for tool in schema}
    code = read(RUST / "mcp/tools.rs")
    for name, body in re.findall(r'name: "(\w+)",\s*description:.*?input_schema: json!\((.*?)\),'
                                 r'\s*annotations:', code, re.S):
        result[name] = set(json.loads(body)["properties"])
    # McpToolRegistry::new adds origin selectors only on non-peer sessions.
    history = code.split("const HISTORY_READS:", 1)[1].split("];", 1)[0]
    added = set(re.findall(r'props\["(\w+)"\] = json!', code))
    for name in re.findall(r'"(\w+)"', history):
        result[name].update(added - {"include_clients"})
        if name in {"search_history", "list_transcriptions", "list_meetings"}:
            result[name].update(added & {"include_clients"})
    return result


def http_routes() -> dict[tuple[str, str], str]:
    history = read(RUST / "api/history.rs")
    router = read(RUST / "api/router.rs")
    app = read(RUST / "api/app_routes.rs")
    result = {}
    for path, method, operation in re.findall(
            r'\(\s*"(/v1/[^"]+)",\s*(?:"(get|post|delete)",\s*)?"(\w+)"', history):
        result[method or "get", path] = operation
    for path, method in re.findall(r'\.route\(\s*"([^"]+)",\s*(get|post|delete)\(', router):
        if path == "/v1/skills/{archive}":
            path = "/v1/skills/{slug}.zip"
        result.setdefault((method, path), "")
    reads, writes = app.split("const WRITES:", 1)
    for method, section in (("get", reads), ("post", writes)):
        for path, op in re.findall(r'\(\s*"(/v1/[^"]+)",\s*"(\w+)"', section):
            result[method, path] = op
    return result


def number(node: ast.expr, names: dict[str, int | str]) -> int | str:
    if isinstance(node, ast.Name):
        return names[node.id]
    if isinstance(node, ast.BinOp) and isinstance(node.op, (ast.Add, ast.Mult)):
        a, b = int(number(node.left, names)), int(number(node.right, names))
        return a + b if isinstance(node.op, ast.Add) else a * b
    return ast.literal_eval(node)


def wire_values(source: Path) -> tuple[dict[str, int | str], set[str]]:
    values, ops = {}, set()
    for item in ast.parse(read(source / "remote_asr/protocol.py")).body:
        if not isinstance(item, ast.Assign):
            continue
        key = ast.unparse(item.targets[0])
        if (key.endswith("_OPS") and isinstance(item.value, ast.Call)
                and ast.unparse(item.value.func) == "frozenset"):
            ops.update(ast.literal_eval(item.value.args[0]))
        if key in {"PROTOCOL_VERSION", "DEFAULT_PORT", "PATH", "SAMPLE_RATE",
                   "MAX_AUDIO_SECONDS", "MAX_HEADER_BYTES", "MAX_REPLY_BYTES",
                   "RECORD_CHUNK_BYTES", "MAX_NAME", "MAX_HINT_PHRASES",
                   "MAX_HINT_CHARS", "PAIRING_NONCE_BYTES", "SAS_DIGITS",
                   "CLOSE_UNAUTHORIZED", "CLOSE_BAD_REQUEST", "CLOSE_TIMEOUT",
                   "CLOSE_ENGINE_CHANGED", "CLOSE_BUSY"}:
            values["ENGINE_PATH" if key == "PATH" else key] = number(item.value, values)
    return values, ops


def dashboard_routes(root: Path) -> tuple[set[tuple[str, str]], set[tuple[str, str]]]:
    def normalized(path):
        return re.sub(r"\{[^}]+\}", "{}", path)

    expected = set()
    for node in ast.walk(ast.parse(read(root / "meeting/web/api.py"))):
        if (isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
                and ast.unparse(node.func.value) == "app"
                and node.func.attr in {"get", "post", "delete", "patch", "put", "websocket"}):
            expected.add((node.func.attr, normalized(ast.literal_eval(node.args[0]))))
    code = read(ROOT / "crates/ow-meeting/src/web/routes.rs")
    actual = {("websocket" if handler == "ws_upgrade" else method, normalized(path))
              for path, method, handler in re.findall(
                  r'\.route\(\s*"([^"]+)",\s*(\w+)\((\w+)\)', code)}
    return expected, actual


def stats_contract(source: Path, failures: list[str]) -> tuple[int, int]:
    """Check Python's two Stats summaries across SQLite projections and IPC."""
    ipc = read(ROOT / "ui/src/lib/ipc.ts")
    local = ast.parse(read(source / "storage/dictation_stats.py"))
    host = ast.parse(read(source / "storage/host_stats.py"))
    usage = read(ROOT / "crates/ow-db/src/usage.rs")
    serving = read(ROOT / "crates/ow-db/src/host_stats.rs")
    fields = 0
    for tree, rust, original, projection, interface in [
        (local, usage, "StatsSummary", "UsageSummary", "UsageSummary"),
        (local, usage, "PeriodStats", "PeriodStats", "UsagePeriod"),
        (local, usage, "FeatureStats", "FeatureStats", "UsageFeature"),
        (host, serving, "HostStatsSummary", "HostStatsSummary", "HostStatsSummary"),
        (host, serving, "HostPeriodStats", "HostPeriodStats", "HostPeriod"),
        (host, serving, "HostServiceStats", "HostServiceStats", "HostServiceUsage"),
        (host, serving, "ClientUsage", "ClientUsage", "HostClientUsage"),
    ]:
        cls = next(c for c in tree.body if isinstance(c, ast.ClassDef) and c.name == original)
        expected = {f.target.id for f in cls.body if isinstance(f, ast.AnnAssign)}
        if original == "PeriodStats":
            # Margins are derived from the checked 7 x 24 grid in the webview.
            expected -= {"hours", "weekdays"}
            expected.add("minutes_saved")
        fields += len(expected)
        struct = rust.split(f"pub struct {projection} {{", 1)[1].split("\n}", 1)[0]
        shape = ipc.split(f"export interface {interface} {{", 1)[1].split("\n}", 1)[0]
        native = set(re.findall(r"^\s*pub (\w+):", struct, re.M))
        ui = set(re.findall(r"^\s*(\w+)\??:", shape, re.M))
        if not expected or expected - native or expected - ui:
            failures.append(f"Check {original} missing fields, Rust {sorted(expected-native)}, UI {sorted(expected-ui)}")
    names = {node.targets[0].id: node.value for node in host.body
             if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name)}
    services = [ast.literal_eval(names[ref.id]) for ref in names["SERVICE_KEYS"].elts]
    native = serving.split("pub const SERVICES:", 1)[1].split("];", 1)[0]
    view = read(ROOT / "ui/src/components/StatsModal.tsx").split("const HOST_SERVICES:", 1)[1].split("};", 1)[0]
    if not services or services != re.findall(r'"(\w+)"', native) or set(services) != set(re.findall(r"^  (\w+):", view, re.M)):
        failures.append("Check host Stats service names and display order")
    return fields, len(services)


def export_contract(source: Path, failures: list[str]) -> tuple[int, int]:
    """Check both dialogs against their own Python renderer and criteria declarations."""
    ui = ROOT / "ui/src/components"
    formats = set()
    controls = set()
    for kind, module, component in (
        ("meeting", source.parent / "meeting/export/bulk.py", "MeetingArchive.tsx"),
        ("history", source / "storage/history_export.py", "ExportModal.tsx"),
    ):
        tree = ast.parse(read(module))
        constants = {node.targets[0].id: ast.literal_eval(node.value)
                     for node in tree.body if isinstance(node, ast.Assign)
                     and isinstance(node.targets[0], ast.Name)
                     and node.targets[0].id.startswith("FORMAT_")
                     and isinstance(node.value, ast.Constant)}
        supported = next(node.value.elts for node in tree.body if isinstance(node, ast.Assign)
                         and ast.unparse(node.targets[0]) == "EXPORT_FORMATS")
        options = {constants[node.id] for node in supported}
        rendered = read(ui / component)
        keys = set(re.findall(r'<option value="(\w+)"' if kind == "meeting"
                              else r'\{ id: "(\w+)", label:', rendered))
        missing = {key for key in options if ("md" if key == "markdown" else key) not in keys}
        if not options or missing:
            failures.append(f"Check {kind} export formats {sorted(missing)}")
        formats.update(options)
        dialog = ast.parse(read(source.parent / f"ui_qt/dialogs/{kind}_export_dialog.py"))
        labels = {ast.literal_eval(node.args[0]) for node in ast.walk(dialog)
                  if isinstance(node, ast.Call) and ast.unparse(node.func) == "QCheckBox" and node.args}
        if not labels or "ExportScope" not in rendered:
            failures.append(f"Check {kind} export scope and criteria")
        for label in labels:
            if label not in rendered:
                failures.append(f"Missing {kind} export control {label!r}")
        controls.update(labels)
    return len(formats), len(controls)


def compare(source: Path) -> list[str]:
    failures = []
    export_formats, export_controls = export_contract(source, failures)
    dashboard, implemented = dashboard_routes(source.parent)
    if not dashboard or dashboard - implemented:
        failures.append(f"Check meeting dashboard routes {sorted(dashboard - implemented)}")

    stats = ast.parse(read(source / "storage/dictation_stats.py"))
    stat_fields, services = stats_contract(source, failures)
    features = next(ast.literal_eval(node.value) for node in stats.body if isinstance(node, ast.Assign)
                    and any(isinstance(t, ast.Name) and t.id == "FEATURES" for t in node.targets))
    backend = read(ROOT / "crates/ow-db/src/usage.rs").split("fn features(", 1)[1].split(".into_iter()", 1)[0]
    frontend = read(ROOT / "ui/src/lib/ipc.ts").split("interface UsageFeature ", 1)[1].split(";", 1)[0]
    if not features or list(features) != re.findall(r'"(\w+)"', backend):
        failures.append("Check local Stats feature order")
    if set(features) != set(re.findall(r'"(\w+)"', frontend)):
        failures.append("Check desktop Stats feature names")
    # The settings page advertises a subset of the API as copyable
    # examples. Verify the method and the templated path, including order.
    settings_ui = ast.parse(read(source.parent / "ui_qt/dialogs/settings_mcp.py"))
    examples = next(ast.literal_eval(node.value) for node in settings_ui.body
                    if isinstance(node, ast.Assign)
                    and any(isinstance(t, ast.Name) and t.id == "LIVE_ENDPOINTS" for t in node.targets))
    page = read(ROOT / "ui/src/pages/settings/AutomatePages.tsx")
    buttons = re.findall(r'\["(GET|POST|DELETE|PUT|PATCH)", "(/v1/[^"]+)"', page)
    if not examples or buttons != [(method, path) for method, path, _ in examples]:
        failures.append("Check the Settings > Live API address examples")

    entry = ast.parse(read(source.parent / "main.py"))
    usage = next(ast.literal_eval(node.value) for node in entry.body if isinstance(node, ast.Assign)
                 and any(isinstance(t, ast.Name) and t.id == "_USAGE" for t in node.targets))
    flags = re.findall(r"^  (?:-h, )?(--[\w-]+)", usage, re.M)
    if not flags:
        failures.append("Could not find public CLI options")
    for command in ("crates/ow-rune/src/main.rs", "src-tauri/src/main.rs", "crates/ow-cli/src/lib.rs"):
        dispatcher = read(ROOT / command)
        for flag in flags:
            if f'"{flag}"' not in dispatcher:
                failures.append(f"Missing {flag} in {command}")
    schema = ast.parse(read(source / "settings/core.py"))
    keys = {node.target.id: ast.literal_eval(node.value.args[0])
            for cls in schema.body if isinstance(cls, ast.ClassDef) and cls.name == "SettingsKey"
            for node in cls.body if isinstance(node, ast.AnnAssign) and isinstance(node.value, ast.Call)
            and node.value.args and isinstance(node.value.args[0], ast.Constant)}
    preferences = ast.parse(read(source / "agent_mcp/controls.py"))
    expected_preferences = [
        (keys[node.args[0].attr], *map(ast.literal_eval, node.args[1:3]),
         ast.literal_eval(node.args[3]) if len(node.args) > 3 else "boolean")
        for node in ast.walk(preferences)
        if isinstance(node, ast.Call) and ast.unparse(node.func) == "SettingControl"
    ]
    controls = json.loads(read(ROOT / "crates/ow-core/src/mcp_preferences.json"))
    if not expected_preferences or expected_preferences != [
            (p["key"], p["label"], p["group"], p["type"]) for p in controls]:
        failures.append("Check MCP preference keys, labels, groups and types")
    tools, routes = declarations(source)
    actual = registry()
    for name, keys in tools.items():
        if name not in actual:
            failures.append(f"Missing MCP tool {name}")
        elif keys - actual[name]:
            failures.append(f"{name} is missing parameters {sorted(keys - actual[name])}")
    registered = http_routes()
    for route, operation in routes.items():
        if registered.get(route) != operation:
            failures.append(f"Check route {route} with operation {operation!r}")
    model = ast.parse(read(source / "actions/model.py"))
    presets = [ast.literal_eval(node.args[0]) for node in ast.walk(model)
               if isinstance(node, ast.Call) and ast.unparse(node.func) == "Preset" and node.args
               and isinstance(node.args[0], ast.Constant)]
    catalog = read(RUST / "actions/catalog.rs")
    desktop = re.findall(r'ActionPreset \{\s*id: "([^"]+)"', catalog)
    preview = [row["id"] for row in json.loads(read(ROOT / "ui/src/lib/actionPresets.json"))]
    if not presets or presets != desktop or presets != preview:
        failures.append(f"Check preset order {presets}, Rust {desktop}, UI {preview}")
    expected, ops = wire_values(source)
    remote = ROOT / "crates/ow-remote/src"
    code = read(remote / "wire.rs")
    constants = dict(re.findall(r'pub const (\w+): [^=]+ = ([^;]+);', code))
    rust_values = {"MAX_MESSAGE_BYTES": number(ast.parse(constants["MAX_MESSAGE_BYTES"], mode="eval").body, {})}
    for key, value in expected.items():
        raw = constants.get(key)
        if raw is None or number(ast.parse(raw, mode="eval").body, rust_values) != value:
            failures.append(f"Check wire constant {key} = {value!r}")
    handlers = read(remote / "ai_host.rs") + read(remote / "file_decode.rs")
    for op in sorted(ops):
        if f'"{op}"' not in handlers:
            failures.append(f"Missing remote operation {op}")
    if not all([tools, routes, expected, ops]):
        failures.append("An expected declaration group was empty")
    print(f"Compared {len(dashboard)} meeting dashboard routes, {len(features)} Stats features, "
          f"{services} host services, {stat_fields} Stats fields, "
          f"{export_formats} export formats, {export_controls} export controls, "
          f"{len(flags)} public CLI options, {len(buttons)} Live API examples, "
          f"{len(tools)} MCP tools, {len(controls)} preference controls, "
          f"{len(routes)} HTTP routes, {len(presets)} action "
          f"presets, {len(expected)} wire constants and {len(ops)} remote operations.")
    return failures


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=os.getenv("OW_QT_SOURCE", r"D:\coding\whisper_local"))
    problems = compare(parser.parse_args().source / "services")
    for problem in problems:
        print(problem)
    raise SystemExit(bool(problems))
