# Plugins (beta)

A plugin is one Python file. It can change your words before or after AI cleanup, respond to an event such
as a meeting ending, or both. OpenWhisper's own plugins work here unchanged: this is its plugin API 1.

Plugins need Python 3.9 or later on the computer. The app looks for `python3`, `python` and `py`.

## Add one

1. Open Settings > Automate > Plugins (beta).
2. Paste a public GitHub address and choose **Add from GitHub**, or choose or drop a `.py` file. A repository
   address looks for `openwhisper_plugin.py` in its main folder.
3. Open **Details**. Read the code, where it came from, when it runs and its options.
4. Turn it on and confirm that you trust it.

**A plugin that is on runs with your account's permissions.** It can read files, start programs and send data
over the network, including what you dictate. It runs in a process of its own, so a crash cannot take the app
down, but that is not a sandbox.

Adding a plugin reads its header and checks its syntax. None of its code runs until you turn it on. Your
approval covers that exact copy. The app never updates a plugin by itself.

If something goes wrong, choose **Turn all off**, or start the app with `OPENWHISPER_DISABLE_PLUGINS=1` to
pause every plugin and keep your approvals. Details lists each run since the app started, and which line
failed.

## Write one

```python
# /// openwhisper
# {
#   "api": 1,
#   "id": "example.spelling",
#   "name": "Product spelling",
#   "version": "1.0.0",
#   "description": "Use the preferred product spelling after cleanup.",
#   "triggers": ["after_cleanup"],
#   "options": {"preferred_name": "OpenWhisper"}
# }
# ///


def handle(request, options):
    if request["mode"] == "dictation":
        return {"text": request["text"].replace("Open Whisper", options["preferred_name"])}
    return {}
```

[separate_dictations.py](../examples/plugins/separate_dictations.py) is a complete example.

| Header field | What it takes |
|---|---|
| `api` | `1`. |
| `id` | A lowercase letter, then lowercase letters, digits, dots, dashes or underscores. Up to 64. |
| `name`, `version` | A name up to 80 characters, and a version that starts with a digit. |
| `description` | Optional. One line, up to 300 characters. |
| `triggers` | `before_cleanup`, `after_cleanup`, or event names from Settings > Hooks. |
| `options` | Optional. Up to 12 defaults: true or false, a whole number, or a line of text. |
| `ranges` | Optional. Smallest and largest value of a number option: `{"line_breaks": [0, 2]}`. |

Each call starts Python afresh, so nothing is remembered between calls. Use the standard library only. API keys
in your environment are not passed on.

**For words**, the request has `stage`, `mode`, `text`, `language`, `app`, `action_id` and `job_id`. Return
`{"text": "…"}` to replace the words, `{}` or nothing to keep them, or `{"cancel": True}` so nothing is
pasted. A plugin has 1.5 seconds and all filters together have 3. One that fails or runs out of time leaves
the words as they were.

**For events**, the request has `type`, `time` and `data`. A call has 10 seconds. Turning a plugin off stops a
call in progress and drops the events waiting for it.

Your own text filters run first, then plugins in the order they were added, then filters other programs
registered. Plugins do not see words meant for a coding agent unless you allow programs to send words to your
agents.

A file can be up to 32 KB, and you can install 16.
