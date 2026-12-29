# Text endpoint selection and meeting connections

## Reference

The comparison uses Python checkout `59407954`. The relevant paths are
`ui_qt/dialogs/settings_models.py` lines 895–928 and 1458–1570,
`ui_qt/dialogs/text_endpoint_dialog.py`, `services/ai/local_text_servers.py`
lines 237–355, and `services/ai/text_llm.py` lines 332–362 and 954–967.
This covers A15-49 and the endpoint behavior it delegates to A13.

## Desktop behavior

- `ow-ai/src/llm/endpoints.rs` uses the same profile list as the model pickers. It edits a local preset's address and optional API key variable, creates named custom Chat Completions or Responses endpoints and keeps the assigned ID during edits. Cloud defaults stay fixed. A saved Cleanup or Insights selection prevents deletion, including when the model field is being edited.
- `src-tauri/src/text_endpoints.rs` saves changes under the settings write lock. The five local presets use their original address and variable settings. Custom servers use `text_llm_profiles`. The desktop, preview and commands share types in `ui/src/lib/ipc.ts`.
- A user request probes configured loopback presets and the five defaults concurrently. Each distinct candidate is tried once with short timeouts. LocalAI, Ollama, llama.cpp, vLLM and LM Studio are identified by their individual response signatures. A generic success page is ignored. Discovery sends no keys. The HTTP transport bypasses proxies for loopback and does not follow redirects.
- Verification, catalog fetches, cleanup, Fast judgments and meeting requests resolve credentials for the chosen server. Each editable endpoint has a separate system credential account derived from its ID, normalized address, variable and protocol. Changing a display name preserves the account. Changing any of the four connection fields selects a different account. The API Keys page gets status only.
- Active meeting grants in `ow-meeting/src/consent.rs` include the original connection. The note taker writes its non-secret snapshot atomically with provider and model to `metadata_json.agent_endpoint_json`, which also holds imported Python snapshots. A switch to another agent clears the old snapshot. Reports and retries resolve the saved address after a profile edit or deletion. Remote requests still require a fresh approval naming the original destination. No approval or key is written to the meeting.

## Intentional differences

- Python probes when Settings opens. The Rust desktop waits for **Find local servers** so opening preferences cannot start network activity. It reports one address per detected server type, preferring a configured port over the default.
- The editor refuses embedded credentials, query strings and fragments. This keeps connection data suitable for storing in plain settings and meeting metadata. Verification rejects unknown providers and attempts to override the saved URL. A changed URL cannot inherit an existing OS key.
- A dedicated process variable can supply an editable server's key. The desktop does not search the checkout's `.env` or another service's keyring entry for it, to prevent silent reuse of unrelated credentials. Names reserved for OpenWhisper and built-in providers cannot borrow those credentials. Historical connections that no longer match current settings can use only an exact destination's saved system key. This preserves retries without allowing imported meeting metadata to select process secrets. A malformed or mismatched saved connection blocks that retry. Legacy meetings with no snapshot follow the saved provider as in Python.
- The five presets and both wire protocols are tested with injected providers. The checks use temporary profiles, fake capture and an in-memory credential store. They do not contact live model services or the machine's keychain.

## Checks

OpenCode Go and Zen have separate key status, save, delete and verify paths.
Their public model catalogs establish reachability only. The desktop explains
that a model request is required to validate the credential.

```powershell
cargo test --locked --offline -p ow-ai --test text_endpoints --test llm_tests --test parity_vectors_extended
cargo test --locked --offline -p openwhisper-app --test text_endpoints --test cleanup_picker
npm --prefix ui test -- src/__tests__/ipc.test.ts src/__tests__/ipc_tauri_contract.test.ts
```

All 23 domain tests, five desktop tests and 42 IPC checks passed. The discovery
fixture now serves the Ollama root banner from `/` as Python expects. It still
checks that model discovery filters embeddings and uses the saved server's key
when explicitly fetching its catalog.

## Browser workflow

`node tools/parity/studio_smoke.cjs --text-endpoints` passed at 1216 × 740 and 650 × 660 with 130% text on the smaller viewport. It adds a Responses endpoint from Cleanup, corrects an invalid variable name, cancels a discard, confirms a change of server, checks simulated local discovery and edits an inactive profile. The API keys page shows the saved address without an override. The Meeting AI picker stages a selection before applying it. A selected server cannot be deleted. Changing the meeting catalog order leaves the cleanup order alone. Selecting a different model preserves the previous choice in that server's memory. Deletion requires confirmation. This preview used mock providers and synthetic key names.
