# Thinking levels and model routing

The Windows comparison used the Python tree at `59407954` and the Rust working tree based on `1c11213`.

| Python source | Rust behavior |
| --- | --- |
| `services/ai/thinking_levels.py` lines 21–107 and `ui_qt/dialogs/settings_models.py` lines 1317–1343 and 1729–1769 | `ow-ai/src/llm/catalog.rs` resolves a supported list per model. The closest level wins, with the lower level winning a tie. A model with no controls uses its default. Displaying a different effective value leaves the saved preference alone. |
| `services/ai/installed_agents.py` and `services/cleanup/transcript_cleanup.py` lines 157 and 457–461 | `InstalledAgentRunner::thinking_levels` shares decisions across live cleanup, the reusable cleanup pipeline and installed meeting agents. Claude Code supports Low through Max including Extra high. OpenCode uses Low, Medium and High. Codex reads the chosen model or configured default from its local cache and uses the intersection for an unknown model, then the three-level fallback. A fake agent needs no real cache. |
| `services/ai/text_model_catalog.py` lines 42–172 and its capabilities table | The checked-in Rust data includes all 28 OpenCode Go and 69 Zen routes, their protocols, limits, tool support and reasoning controls. The generator reads Python literals without importing the app. OpenAI text model routes are recomputed from the base model, including fine-tunes. Local server snapshots preserve previously discovered limits and reasoning metadata for reports and retries. |
| `services/ai/local_text_servers.py` lines 72–191 | Listing models records the server's effort support. vLLM and llama.cpp accept an explicit Off as `none`. LM Studio only offers its advertised subset of Low, Medium and High. LocalAI accepts the current `data` array and older model-keyed replies. Ollama uses the configured `num_ctx` or 4,096, avoiding an architecture limit larger than the allocation. |
| `services/ai/text_generation.py` lines 294–345 and `services/ai/text_llm.py` lines 899–910 | `ow-ai/src/llm/client.rs` and `protocol.rs` apply effective effort and wire translations. Luna's Off sends `none`, OpenRouter uses a reasoning object, and supported DeepSeek models receive their thinking control. OpenCode gateways use their bearer credential with the selected protocol. |
| `ui_qt/dialogs/settings_models.py` lines 1817–1881 | The desktop validates a combined provider and model before changing either model memory. The two pickers keep separate remembered choices. Invalid assignments leave the previously active models and memory intact. |

## Decisions

- Only the selected runner's applied effort changes. Setting Ultra and using a Claude Code model runs at Max, and the original Ultra preference remains available for another model.
- Python can attempt to select a model with no reviewed endpoint and then explain why it cannot run. Rust filters these entries out of the OpenCode list and rejects manually entered unsupported IDs before saving so a working configuration survives. Legacy single-field patches and the empty `local-llm` reset still support clearing selections.
- Native request builders use the reviewed protocol and capabilities directly. The generated data omits JavaScript SDK `pi_compat` flags because Rust sends HTTP requests without that adapter. The built-in meeting runner uses Medium when the model supports reasoning. Installed agents use separate live and final preferences.
- Rust uses local server metadata already learned via explicit model listing. Opening the picker or rendering an approval does not probe servers. The snapshot keeps the resolved capabilities across a restart.

## Verification

```powershell
python -I -B tools/gen/text_model_catalog.py --check
cargo test --offline --locked -p ow-ai --test thinking_levels --test llm_tests --test parity_vectors_extended --test text_endpoints
cargo test --offline --locked -p openwhisper-app --test text_endpoints --test cleanup_picker --test settings_restart
cargo test --offline --locked -p openwhisper-app --test shell_parity_e2e installed_agent_scope_is_strictly_isolated_and_builtin_llm_uses_db_rules
cargo test --offline --locked -p openwhisper-app --test meetings meeting_backup_requires_approval_and_uses_separate_live_and_final_effort
```

The generator matched the checkout. The 29 focused domain tests and 14 desktop checks passed with temporary settings, simulated model responses, fake capture, agent and credential services. The tests inspect the outgoing effort, protocol, request body, authorization type, approved destination, model memory and independent live and final effort. They also check a custom HTTP profile's model list, URL prefix and key diagnostics on both success and HTTP 401. The Chat Completions length-stop fixture now uses GPT-4 because the Python reference routes GPT-4o through Responses. No paid requests, installed agent sessions or hardware checks were used.

## Settings checks

The [shared control](../../ui/src/pages/settings/ThinkingSelect.tsx) shows the closest supported level and explains any adjustment. A model without a reasoning control displays a disabled **Provider default**. Changing a staged model discards stale lookup results. Selecting an installed note taker enables separate live and final choices. The built-in runner displays its Medium behavior in the model card. Selecting an agent as a backup leaves the primary runner’s control unchanged.

The `--meeting-agent` preview selects Medium for live notes and Max for Claude Code reports. After reopening, switching to Codex displays High, then switching back to Claude Code displays Max again. The `--text-endpoints` preview checks offered levels for OpenRouter and the disabled control on an unconfigured local model. The React test also verifies the lower of two equidistant levels without issuing a settings write.
