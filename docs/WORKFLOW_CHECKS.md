# Workflow checks

Use these scenarios to compare the Rust desktop with the [current Python app](PARITY.md). Each section describes the behavior to exercise and, where available, a focused test. Run commands from the repository root. Set the [Python peer environment](../tools/parity/README.md#python-peers) before running cross-app checks.

| To check | Start here |
| --- | --- |
| Recording and upload | [Desktop layout](#desktop-layout-and-behavior), [live dictation](#live-dictation), [languages](#dictation-languages-and-paired-speech), [file transcription](#checking-file-transcription) |
| Personalization | [Dictionary, snippets and app context](#dictionary-snippets-and-app-context), [shortcuts and Actions](#keyboard-shortcuts-and-actions) |
| Walkthroughs | [Review, documents and clipboard](#walkthrough-review-documents-and-clipboard) |
| Remote engines | [Discovery](#finding-a-remote-engine), [invitations](#opening-invitations), [copying records](#copying-records-to-a-paired-computer), [backups](#saving-paired-records-and-backups) |
| History and meetings | [Meeting playback](#meeting-playback), [originals and AI versions](#dictation-originals-and-ai-versions), [history access for agents](#history-access-for-agents) |
| Visual comparisons | [Layout checks](#running-the-layout-checks), [1080p comparison](RUST_PARITY_AUDIT.md#quick-record-on-a-1080p-display) |

Check settings after reopening the app. A control that changes only the visible page can appear to work until the next session. For settings written through `AppSettings::with_ui_patch`, check both the `UI_SETTING_KEYS` entry and the code that reads it.

## Desktop layout and behavior

- Quick Record, Walkthrough and Meeting Mode use the same window size. The default is 1216 × 740
  logical pixels at 100% text size. Controls stack when the available area is narrow. Opening History
  and returning from Compact or Host Mode preserve the main window size within the monitor work area.
- Quick Record has separate Plain dictation and Standard cleanup tiles. Selecting a saved cleanup
  profile leaves the cleanup preference for unprofiled files unchanged.
- From a profile's options choose **Record once with this profile**. Check the active
  name and Stop hint. Choose **Another style** twice, then **Raw**. Each rewrite starts
  from the original words. History, paste and the default Start format stay unchanged.
  If a file was waiting before dictation, **Done** brings the queue back.
- **Edit profile** opens that draft. Choose an icon and color, add an app with Enter,
  remove its chip, then use **Try it**. Preview sends the sample to the selected text
  model without changing History. Leave Settings and reopen the profile. Valid changes
  save automatically. Check that an incomplete draft stays recoverable and that Cancel
  in the delete dialog keeps both the profile and its shortcut. Change its shortcut
  from Hotkeys, return to the editor and verify that a later save preserves the change.
  From **All profiles**, open a saved tile with and without reduced motion enabled.
- During a meeting Quick Record shows the configured mic policy and locks uploads and
  capture options. Private dictation silences the mic in the meeting recording only.
  Mute the conference app separately if other participants should not hear you.
- The audio drop area is the last control in the idle recording column. Command Mode
  shortcuts stay in Settings whether a shortcut is assigned or empty. A connected
  engine shows the host's model, route, reported latency when available and compute device.
  **+ New profile** opens an empty draft. Up to eight recent recordings fit in a scrollable list.
- On Windows, WebView2 can apply the Windows text size to every pixel in the window.
  At startup the app compares the WebView pixel ratio with the monitor DPI factor and
  removes only the extra magnification. The app's Font size setting still adjusts text
  and the recording column. At 100% that column is 320 logical pixels wide, at 115%
  it is 368. The title bar stays 32 logical pixels tall.
- File uploads accept a profile drop or a selection in the queue. Separate, consecutive and
  custom batch preferences persist. Consecutive parts are joined before cleanup and saved once.
  A missing or canceled part discards the group. Separate files can succeed independently.
  The raw view, copy buttons and result statistics refer to the uploaded recordings.
- The local decoder streams WAV samples through the resampler. Other supported media use FFmpeg
  for decoding and FFprobe for duration previews. Use the installed tools, PATH or explicit
  `OPENWHISPER_FFMPEG` and `OPENWHISPER_FFPROBE` paths. Local and paired speech use quiet cuts from 24 to 30 seconds. The OpenAI
  route keeps its existing whole-file PCM buffer, upload limit and overlap logic.
- A paired engine normally receives decoded audio. Checking **Decode on the paired host** sends
  original media for the current batch, including any video and metadata. Hosts with FFmpeg
  accept up to 512 MiB per file, verify the hash and support header probes, paged 16 kHz PCM
  and direct transcription. Private temporary files expire after 30 minutes idle, or are released
  after an abort, completed transcription or final page. These are independent of record sync.
- On Windows and macOS, enabling Auto Mode before starting a walkthrough captures the clicked monitor after a
  delay. Pausing cancels pending captures. The tray and global shortcut honor the saved
  Auto Mode preference. MCP starts stay manual. The walkthrough has its own minimize
  preference. Disk previews load when needed, including after restart.
- Meeting Mode shows dashboard access and the choice of note taker before recording. Guest link
  copying refuses a missing guest URL or a URL identical to the host link.
- Actions in the Python-format `actions` setting appear alongside the Rust desktop list. Toggles keep
  their additional fields. Existing Rust entries win a duplicate ID. The HTTP and MCP action lists
  use the public view, which omits destination URLs, program paths, arguments and working folders.

### Quitting while work is running

Using a disposable profile, start a dictation. Choose **File > Exit** or use
Ctrl+Q (Cmd+Q on macOS). Press Enter. **Keep working** should leave the
recording intact. Repeat with Escape over Settings and check Settings stays
open. Stop the recording and start another while the first prompt is open.
An old approval must not stop a new recording. Test approval with disposable
audio only. Check that Close still hides the window when close-to-tray is on.

Use `cargo test --locked -p openwhisper-app --test quit` for fake-device
coverage, including an unavailable confirmation bridge and the interval when
a Walkthrough has stopped recording and its document is still being saved.

Edit the last paragraph in both the Walkthrough tab and the Library in separate runs.
Use Quit from the tray and from the main window. Check that **Keep working**
retains the text. Try a layout shortcut and a tray action during an edit. Neither
should replace the draft. The browser test `--busy-quit` and the Rust quit suite
exercise these checks on opposite sides of the native event bridge.

### Profile preferences and Scratchpad

Run `cargo test --locked -p openwhisper-app --test desktop_preferences` with
the isolated test profiles. Check the two `--desktop-*` scenarios in the
[browser instructions](../tools/parity/README.md#ui-comparisons).
For a native run use a disposable profile. Put the Scratchpad on a second
display, unpin it, type and close immediately. Reopen, check the note and
position, select part of the note, and apply a saved transform. A late action
answer should append separately, preserving focus, selection and the pin.
Clear the editor and reopen after a restart. History snapshots should still
be available through **Load Saved**. Verify the draft in a backup made
immediately after an edit.

## Walkthrough review, documents and clipboard

Export a guide and a write-up with Cyrillic, Chinese, Greek and Arabic in the
title, notes, caption and code. Render page one and inspect the shapes as well
as copying the original text. Check the last page for missing or repeated
steps. The [PDF test instructions](../tools/parity/README.md#walkthrough-pdf-text)
produce both examples without a screen recording.

- New guides use Python's timestamped folders, numbered PNGs, audio.wav and walkthrough.json.
  Finish publishes Markdown, PDF and Word together. Omitted screenshots keep their narration.
  A review also preserves the first manifest. Rust reads completed Python folders and older
  desktop guides. It keeps extra UI state in walkthrough_meta.json. Python's safe delete
  can reject folders that have this extra file.
- The capture response carries only the latest image. Older frames load by ID and the
  frontend reuses the images it already has. A markup save uses a fresh filename.
  Changing the order while recording keeps the narration with the correct screenshot.
- Recording links draft.json to the audio journal and checkpoints screenshots and held notes.
  The Library reads Python drafts, retries a matching journal or accepts a selected WAV.
  Resume appends audio with the original timing. Cancel restores the previous draft.
  A failed transcription keeps the recording available for retry. Recover draft runs
  local transcription and publishes the original without copying or requesting a write-up.
- In Rune, enable **Minimize to tray** and start a walkthrough with the main window
  visible. Focus another app, then choose **Cancel > Discard** in the floating
  column. The main window should come to the front. Repeat with a resumed draft.
  **Finish** should leave the paste target focused. A window already hidden before
  recording should stay hidden on either path.
- Hold for note in the recording panel or floating column captures instructions for the
  writer. The audio splitter removes those intervals from spoken sections before decoding,
  even with an engine that only returns plain text. Review shows notes separately.
  The regression tests use temporary folders and a simulated input device.
- The Library and Walkthrough tab share the same storyboard editor. Both load
  previews as needed and protect unsaved edits. The Library asks for confirmation
  before applying an expiry period. It reads Python's per-folder retention setting
  at startup and defaults to Forever. Expiry skips interrupted drafts and keeps
  folders with unrecognized files. Changing the folder invalidates an open confirmation.
- In a generated version, drag a screenshot row, then move it with Alt+Arrow Up or
  Alt+Arrow Down. Verify its words move with it. Open the full-size image, edit the
  text, switch to Markdown and back, then save. Reopen to check order and image links.
- Stop automatic writing from the panel. Confirm that the spoken guide still opens.
  Start a retry from Review or Library, then cancel it. The last saved version and
  any edits saved before the retry should remain. A delayed stop for an older request
  must leave the new request running.
- Editing a write-up prompt saves it as you type. A named style can be saved, replaced
  or deleted. A one-time redo can also save a style without replacing the default prompt.
  The `python_and_rust_exchange_walkthrough_styles_and_retention` regression verifies
  that Python and Rust read each other's changes using temporary storage.
- While recording, choose Cancel and then Keep or let five seconds elapse. The
  recording should continue. Discard removes a new session and restores the
  prior draft for a resumed session. A missing click observer or display leaves
  recording in manual mode and preserves the saved Auto Mode preference.
- On macOS, start Auto Mode interactively. Deny Screen Recording once, then
  grant access and retry. Check physical clicks in another app with a Retina
  display above and below the primary screen. Compare pinned redactions to
  the captured pixels. A background start should never request permission.
- Keep the last thumbnail visible when a write-up starts. On the completion
  card, click the filename to open it. Drag it to a temporary folder to make a
  copy, then cancel a second drag. Check that the original remains openable.
  Try an earlier guide after a newer card appears. Use Show in folder where
  native dragging is unavailable. Wayland does not show the floating card.
- Use Copy screenshot on a saved screenshot from either editor. Paste into an image
  editor, file manager and text editor to check the image, file and full path.
  Try an older write-up, omitted image and unsaved edits. Copying one image
  leaves pending changes untouched and resolves only the saved screenshot.
- **Send to** offers T3 Code projects, recent threads and installed Claude Code,
  Codex or OpenCode sessions. Choose a folder for a local session and verify
  it is remembered. The list shows up to six recent folders after omitting
  missing locations and duplicates of T3 Code projects. Editing a guide and
  sending uses the selected version after a successful save.
- Finishing in the desktop UI or tray copies the selected format. Automated finishes
  leave the clipboard alone. Windows supports PDF, Word, Markdown, instructions for an
  agent and PDF with Markdown. Linux file copy uses wl-copy or xclip. macOS uses
  osascript. The combined file and text choice currently requires Windows.
- The **Paste latest walkthrough** shortcut uses the most recent completed guide and its
  latest write-up. It pastes a PDF followed by instructions, with an 800 ms pause for
  the receiving app to read the attachment. Agent mode uses the same sequence on
  interactive finish when Auto-paste is on. Both leave sending to the user.
- The walkthrough writer is selected independently from cleanup. Claude Code, Codex
  and OpenCode receive the spoken Markdown and the included PNGs. Paired hosts use
  their own configured writer. The Rust Claude Code adapter attaches the images
  directly instead of granting a directory read tool for the PDF. Write-up failures
  leave the spoken guide intact. Review can save changes to an earlier version.
- The MCP read tool skips excluded images and limits its response to ten images,
  1 MiB per image and 2 MiB total. Only the requested local guide supplies files.
- With OW_QT_SOURCE and OW_QT_PYTHON set, run
  `cargo test -p openwhisper-app --test parity_regression python_review_roundtrips_rust_walkthrough -- --ignored`.
  Qt runs offscreen on a temporary profile. The test opens a Rust guide in Python,
  reorders and omits a screenshot, saves, then opens the updated guide in Rust.

## Dictionary, snippets and app context

- On first open of a profile with Python settings, Rust copies valid dictionary terms and
  snippets to SQLite. Each list has a receipt in the same transaction as its rows. Existing
  spellings and triggers win conflicts. Deleting an imported word or snippet survives a restart.
  The Python lists stay in the settings file as the import source. Later edits use SQLite.
- The dictionary accepts up to five alternate spellings per word. Starred words take priority
  in cleanup and speech prompts. Engines with vocabulary support can receive up to 50 words
  for live transcription, preview and file uploads. Turning off speech hints keeps literal
  replacements available. The MCP bulk editor uses the same validation and merge rules.
- A whole-snippet dictation skips AI cleanup. For inline snippets the model sees placeholders.
  Expansion happens locally and falls back to the local text if cleanup loses a placeholder.
  Formatted snippets provide HTML and plain text. A filter that changes the result drops the HTML.
  File uploads and recording retries apply dictionary replacements without expanding triggers.
- The snippet editor can duplicate a snippet or insert date, time, weekday, app, clipboard and
  snippet variables. Dynamic values are inserted after Markdown rendering and never become link
  targets or additional variables. Only personal dictation can read clipboard text, and only
  after enabling it on that snippet. Imported and duplicated entries require fresh local consent.
  Clipboard content in the finished text can appear in history, connected tools and backups.
- Windows cursor text is off by default. Opting in permits a bounded read at the end of
  dictation and sends context to the built-in cleanup model if enabled. A busy accessibility
  reader skips new requests. The 400 ms deadline overlaps speech inference. Password fields,
  excluded apps, terminals and changes of target suppress nearby text.
- If correction learning is also enabled, a successful paste with a known caret schedules a
  second check after four seconds. Two matching corrections teach a spelling. A correction
  that unambiguously restores a word changed by AI protects it after one sighting.
- App awareness, text access, exclusions, tone preferences, snippet expansion, speech hints,
  learning and cleanup reasoning persist through the settings bridge. New profiles use casual
  work and personal messages. Older profiles without tone settings keep formal writing.
  See the [installed-agent restrictions](port/differences.md) when comparing context access.

## Keyboard shortcuts and Actions

- On X11, use the [private X server](../tools/parity/README.md#linux-desktop-controls)
  first. Verify Num * and Num - independently with Num Lock and Caps Lock.
  In Hold mode, release Ctrl before the main key. Try both side buttons over
  another window and check that the window still receives the clicks. Change
  the binding and start shortcut capture while holding a key. Stop the listener
  mid-hold and check that recording ends once and focused shortcuts return.
- On Hyprland, start with an isolated bus using the [test guide](../tools/parity/README.md#linux-desktop-controls).
  Check an actual compositor only on a dedicated test desktop. Assign recording to
  a keypad key and verify that the corresponding punctuation key still types.
  Try a key owned by another application. It should remain unchanged. Reload
  Hyprland and verify a single press and release per shortcut. On exit, check
  that OpenWhisper relinquishes its keys and clears the status preview.
- With global registration unavailable, try the same binding in the Linux main
  window and Scratchpad. Hold the key, switch to another window and release.
  The recording must finish once. Recording a new shortcut in Settings should
  leave dictation idle.
- Check the default desktop process launcher with the [hook and plugin tests](../tools/parity/README.md#background-programs-and-imported-meetings).
  A saved hook that times out must stop its running helper. Check that an approved
  filter plugin starts in the user's home directory with only its allowed variables.
  An unapproved copy must leave the dictation unchanged.
- In Actions, select an installed agent and choose **Set it up**. Set a shortcut,
  leave and reopen the page. Verify the chosen agent, shortcut and working folder.
  Use **Try it** only with a test account. Stop the trial and check for a late
  launch or duplicate answer. Use **Customize** to verify the full editor still
  has explicit Save and Cancel controls.

- Windows reserves keypad Record and Cancel independently and also listens through
  the keyboard hook. Both delivery paths share a debouncer per action. With the
  default shortcuts, `Num *` starts or stops recording and `Num -` discards an active
  recording. With an automatic write-up running at the same time, the first Cancel
  stops dictation and the next stops writing. Capturing a binding or disabling
  shortcuts releases both keys. Hold mode uses the hook to retain release events.
- With Num Lock off, bind Num 8 and Num decimal. Press and release each, then try
  the dedicated Up and Delete keys. Those should remain separate. In Hold mode,
  toggle Num Lock between press and release and verify that recording stops.
  After a hands-free double tap, Quick Record and Compact show the key to press
  to stop. Cancel and repeat to verify that the next recording starts unlatched.
- Minimize while recording with an automatic profile or agent. Verify the floating
  waveform shows the profile or agent name. In a meeting the Private or Shared
  badge takes priority. Start another dictation without a profile or meeting
  and check that the previous destination is gone.
- A missing key-up cannot suppress future presses forever. Physical modifier state is
  checked on potential matches. The hook refreshes every five minutes and when another
  launch wakes the desktop. The old hook stays in place until its replacement succeeds.
- macOS registers global shortcuts through Carbon, as Python does. They need no
  Accessibility permission. Presses and releases go through the shared matcher, so toggle,
  hold and pause match Windows. While shortcuts are paused or the editor captures a key,
  macOS releases them to other apps. Mouse buttons are not available.
- The shortcut editor on macOS reads physical keys, because Option changes the typed
  character. Escape with a modifier can be assigned. Defaults follow the Python Mac keys.
- Settings → App → Hotkeys → Check shortcut listens for Record or Cancel for ten
  seconds and identifies the action without opening a microphone. The checker
  shows both configured keys. During recording, Quick Record shows the Cancel
  shortcut and, in toggle mode, the Stop shortcut. Selecting a different editor
  ends the previous capture. The narrow layout wraps the mouse button choices.
  Tests exercise simulated Windows key events, switching between editors,
  rebinding `Num -` and cancellation with a fake recorder. See the [Windows results](RUST_PARITY_AUDIT.md#evidence-and-remaining-checks) for the separate global shortcut check.
- Assign three different shortcuts to a saved profile, a transform and an action in
  **Hotkeys**. Switch to Hold mode, cancel **Reset to defaults** once and confirm it
  the second time. Only the 13 standard shortcuts should reset. Verify that Hold,
  the hands-free latch, global enablement and all three custom bindings survive.
  Clear each custom binding and reopen Settings.
- Import conflicting profile, transform and action shortcuts. Standard keys keep
  priority. Conflicting dynamic bindings stay inactive until the conflict is removed.
- With Route by voice disabled, missing a judge, missing an enabled action or missing
  a shortcut, check the warning before recording. Declining consent sends no words.
  Cancel during action approval or a pending Quick answer should leave no pasted,
  copied or saved response. Repeat after a completed copy to verify it remains intact.
- Start two pending Quick answers through the API and MCP. With capture idle, press
  Cancel and check for late writes. In Settings stop a trial explicitly, then repeat by
  leaving Actions. A canceled trial must not deliver a late answer or launch a request
  after cancellation. A local program that is still running owns its helpers until
  cancellation or timeout. Helpers left by a program that exited normally may continue.
- The Actions editor saves new actions in the Python settings document. Editing an earlier
  desktop action moves that entry out of automation_actions.json after saving it.
  Unrelated settings, private extensions and concurrent changes to the enabled flag survive.
  The preset test uses a snapshot. Check the current Python catalog for new or changed presets.
- The editor handles program arguments, timeouts, webhook signing keys, spoken names,
  shortcuts, formatting and reply destinations. Explicitly chosen profiles and transforms
  run after routing. A paste reply is copied when the original target no longer has focus.
  Program-supplied Copy actions use the Scratchpad.
- The desktop still requires confirmation for external delivery. The prompt shows the
  full material. Broadcast to unnamed script listeners remains unavailable, and Route by
  voice only runs on its own shortcut. The link opener accepts HTTP(S) and the Claude and
  Codex chat links. A webhook must be saved before its signing key can be copied or renewed.

### Quick answers on a paired computer

In **Settings > Actions**, choose **Paired host** and check that **Quick answer**
is selected. The confirmation should identify the computer receiving the request.
Declining keeps the request local. Replace the pairing while the pending request
is running, then cancel. Only the original host should receive that cancellation.
Check that a late response does not appear on the Scratchpad. Repeat with a
missing local coding agent and verify the local action fails without a remote request.

## Live dictation

- With **Recording sounds** on, start with the shortcut. The waveform and start
  sound should arrive together once the mic opens. Stop or release Hold while
  finishing a word. Listen for the falling sound as Processing appears, then a
  short paper flick as the text is pasted and the overlay fades. Check the
  last word and listen to the saved recording for speaker bleed.
- Try copy-only delivery, Scratchpad, a blocked paste, Cancel, and another
  recording during fade-out. The paper flick should play only for a successful
  paste, intentional copy, or Scratchpad insertion. Meetings and **Recording
  sounds** off should silence all recording cues.
- With app awareness on and a matching automatic profile, choose Plain dictation.
  Verify that no cleanup request is sent. An explicit profile shortcut should still work.
- During a meeting, start private dictation. The microphone must remain private while
  the capture stream opens and through the last post-roll frame. Test Cancel and device
  failure and verify meeting speech resumes afterward.

- Parakeet Unified EN uses the buffered Parakeet stream in transcribe.cpp 0.6.0.
  The Rust bindings check the native data layouts at load time. The speech worker
  feeds new 16 kHz samples every 750 ms, including silence. It uses the Python
  buffer settings of 5600 ms left context, 1040 ms per chunk and 1040 ms lookahead.
- Nemotron 3.5 uses the streaming interface in NeMo-Speech.cpp 0.1.0. Each
  speech worker drains all available results, keeping completed utterances and
  replacing the current partial. It releases the stream before the final decode.
  The CPU test matched Python's 13 revisions and offline result for two synthetic
  sentences separated by a pause. Both CPU and CUDA produced 41 live revisions
  for the longer keypad fixture. Nemotron always decodes the entire clip at Stop.
- Model loading runs a one-second warmup on Parakeet, Parakeet Unified, Nemotron
  and Cohere. Models with native preview also finish a disposable half-second
  stream. The worker resets that stream even on error. Live preview keeps up to
  14 blocks of 750 ms so that it covers the full ten-second queue budget.
- Capture starts after the preview attaches and drains before it detaches. Preview
  updates revise the previous line. Quick Record keeps Stop and Cancel visible and
  follows the newest words unless the reader has scrolled up.
- Starting a whole-recording decode or loading a new model ends the active stream.
  A late reply from a canceled job cannot replace the next recording's preview.
  The recorder keeps writing even if the preview queue fills.
- The final streamed text can replace a separate decode only for the same model
  instance and generation, at least 30 seconds of audible recording, no dropped
  blocks and a reported duration within 100 ms of the captured length. A missing,
  interrupted or slow final result falls back to decoding the saved audio. The
  wait for a final stream result is bounded to five seconds.
- The 110M Parakeet model still uses window previews. Cloud destinations cannot
  receive preview jobs, including queued work from an earlier speech selection.
  Echo cancellation and dictation during meetings pause live previews.

## Finding a remote engine

Start with a saved Python pairing and a temporarily inaccessible credential
store. Check that the host remains named. Unlock the credential store and
choose **Reconnect**. Check a refreshed token takes precedence over the old
one. After **Forget**, another retry must not revive the cleared credential.
The fake credential and route tests stop before opening a network connection.

- Settings → Dictation → Remote engine and the pairing dialog search the LAN and
  Tailscale concurrently. Search again refreshes the list without loading history
  or meetings. The LAN search sends three queries over 1.2 seconds on UDP 47821,
  including directed broadcasts for local interfaces. A reply can advertise a
  different TCP port. Check every address is an explicit fallback for private LANs
  that block broadcasts.
- Delay the host's Tailscale response past the direct discovery timeout. Confirm
  the host still appears, then refresh after account verification completes.
  Connect two clients. Change only the language or style on the host and verify
  idle clients reconnect. During model loading and rollback, check the second
  client gets a busy reply before any speech reaches the decoder.
- Tailscale discovery checks online desktop peers for an OpenWhisper response.
  Results from different routes are combined by certificate fingerprint. Connecting
  without a code requires a fresh check of account ownership, host opt-in and the
  host certificate. Other computers use approval or a pairing code. When the
  comparison digits appear, the owner approves on the host. The certificate
  fingerprint is available separately. Closing the page cancels a pending request.
- Simulate a credential store failure after the host has approved the computer.
  The previous pairing should remain usable. Choose **Retry saving key** after
  unlocking the store. Check that no second request reaches the host. Repeat with
  **Discard key**, a replacement approval and quitting the app. A previous button or
  approval must never install a different host. Pending keys are held only in memory.
- Saved Python connections use the host and port from the profile and the matching
  keyring entry. Earlier Rust profiles can still use their original entry. The
  Python loopback test `rust_uploads_to_original_python_host` uses a temporary
  profile, a fake recognizer and synthetic audio to cover discovery, code and
  approval pairing, reopening a saved connection and file transcription. Python
  reads the saved connection and checks the six comparison digits before approval.
- The optional command `cargo test -p openwhisper-app --test discover_existing -- --ignored --nocapture`
  runs normal discovery on the current network and prints counts only. It does
  not pair, read remote records or send audio. End-to-end testing across separate
  machines still needs a deliberately approved pairing. History sharing remains opt-in.

### Copying records to a paired computer

- Choose records opens the same picker from Remote engine and the pairing dialog.
  It loads one page at a time. Select dictations, finished meetings or finished
  Walkthroughs, then check the destination and use Send selected. Nothing is
  preselected. Changing the record type clears the selection and audio option.
  Audio is optional for dictations. For meetings the recording option also sends
  timestamped screenshots. Leave it off for a text-only transfer. Walkthroughs include screenshots
  and documents. Drafts, capture audio and the local UI cache stay on this computer.
- Copy and bring-back jobs run off the window thread. Returning records is
  limited to dictations. New recordings stay local until explicitly shared.
  The desktop skips IDs already in local history before opening a remote copy.
  It streams missing recordings to disk one at a time, removes the new file if
  the history insert fails and reports only the entries it added. Uploads send
  attachments in chunks of up to 1 MiB and resume at the host's acknowledged
  offsets. Reconnecting never schedules a transfer.
- The host advertises Walkthrough support only with the adapter present and
  storage turned on. Each owner has a separate folder. The host checks file
  names, declared sizes and the Walkthrough manifest before installing a copy.
  An update can reuse unchanged files without exposing another computer's copies.
- With `OW_QT_SOURCE` and `OW_QT_PYTHON` set as below, use
  `cargo test -p openwhisper-app --test remote_records_interop -- --ignored`
  to run both clients against the other implementation's host. These tests
  use temporary profiles, synthetic records and localhost TLS. The Python
  process reads the imported database rows and compares its original
  Walkthrough metadata to the Rust export. Its second meeting upload
  reuses the WAV already stored by Rust. A separate Rust test covers
  resuming an interrupted upload and rejecting a damaged replacement.

Check a partial upload when a device or shared quota is reached. A refused retry
must preserve the partial copy. Raise the limit and resume from its last offset.
Verify free space in both staging and the destination, including a previous
destination for a record updated after a folder change. The fake disk tests in
`cargo test --locked -p ow-remote --test record_locations` exercise low space
without filling a drive.

### Creating backups and changing the schedule

- In **Settings → Backup & restore**, cancel **Create backup…** and check
  that no archive appears. Save one in a different folder, then reopen Settings.
  Check the most recent archive, destination, frequency and retention separately.
- Schedule a backup on a test drive with a retention count of two. Disconnect
  it before the next backup and reconnect after the due time. An unavailable
  drive or busy session retries on the next minute check. A failed archive
  write waits ten minutes. Verify that pruning leaves manual archives intact.
- In a temporary profile, restore Python backup preferences. Verify the weekly
  schedule and latest archive. Test choosing an inaccessible folder and
  entering zero or more than 100 for **Keep latest**.

### Saving paired records and backups

- In Settings, open Models & storage → Host Mode → Host save folders. Choose a main
  folder or set an override for one computer. Reset removes the selected override.
  With **New records only**, earlier files stay available in place. Uploading a
  revision updates its existing copy. **Move existing records** relocates records
  from the affected computers. Changing the main folder leaves individual overrides
  alone. Neither option starts a transfer to or from another computer.
- The host uses the Python folder preferences and keeps each computer's records
  separate from local History. Under the main folder each computer has its own
  `recordings`, `meetings` and `captures` directories. The Rust host stores each
  dictation and meeting as a directory with `record.json` and any audio. Python
  indexes these records in its database. Older Rust records and the original
  `walkthroughs` location remain readable.
- Moves pause transfers and roll back on a settings write failure. Across drives,
  the original stays in place until the copy and settings write finish. Full
  backups include managed records at `data/{recordings,meetings,captures}/devices/<id>`.
  Restore uses local defaults and drops machine-specific host paths and pairings.
  Backups without recordings omit the paired files and their search entries.
- Host Mode refreshes storage totals separately from connection status. It scans
  once a minute while the storage card is available, refreshes on return, and
  skips the scan in the map, behind Settings and while the window is hidden.
  The map groups saved pairings by their route and shows up to six named nodes.
  The Paired computers card lists all of them.
- `cargo test -p ow-remote --test record_locations` checks moves, rollback, folder
  conflicts and access after changing personal save folders. The localhost Python
  transfer tests above also change the host folder while connected, update a meeting,
  and restore records, meeting audio and a screenshot into a temporary profile.

### Recovering old pairings

- In Settings, open Models & storage → Host Mode → Recover stored records. The
  control also appears with paired computers under Remote engine. Pair the
  computer again first. Select the old records and the new pairing. Compare the
  short IDs when names match. Neither selector is prefilled. The dialog shows
  counts and explains that the selected computer can read, edit and delete these
  records. Cancel leaves access unchanged.
- Recovery saves `record_owner_ids` on the recipient's pairing. The original
  owner, folder and audio stay in place. Additional records count toward the
  receiving computer's quota. Forgetting the pairing makes the old records
  available for recovery again. Storage settings show the original folders
  separately so the host can see which files a move or deletion affects.
- The Python transfer test restores a backup into a fresh test profile, pairs
  two clients with the same name, and checks access on their open connections.
  Only the selected client can read all three kinds and update a recovered
  meeting. The test checks the original audio bytes, revocation and reassignment
  while the listener is off. The storage tests also cover a failed settings
  write, a paused backup and a grant reloaded from a saved registry.

### History and Past Meetings on the host

- Open History or Past Meetings on the computer keeping the records. A `From`
  label identifies the source computer. History searches literal text, including
  that name. History Calendar can show all computers, local records or one
  source. Computers with matching names have separate IDs in the picker.
- The host indexes completed dictations and meetings in SQLite, including
  segments, speakers, questions and insights. Version 7 gives each combination
  of computer, kind and original ID its own desktop ID. Sender IDs cannot
  replace local rows or consume the local reference numbers. The files stay
  under the original owner when a new pairing receives access.
- Quick Record, personal statistics, temporary history sharing, the Scratchpad
  and the Send selected picker use local records. Clearing visible history
  leaves paired records alone. Deleting one hosted copy removes its files and
  search results. The confirmation names the computer losing access.
- Transfers update the index before acknowledging success. A failed database
  update restores the previous folder. At launch the desktop compares manifest
  timestamps and sizes against the index and reconciles restored, changed and
  missing records. Playback and Open folder resolve the current owner folder
  after moves. Open folder takes the meeting ID and opens the system file
  manager. The web view cannot supply a directory.
- `cargo test -p ow-db --test host_index` covers duplicate record IDs, filtering,
  local numbering, search updates and recovery. The Python loopback test also
  checks History and meeting details before and after a move, a recovered edit,
  failure to forward another computer's dictation, and a restore without recordings.

### Restoring paired records from a Python profile

- Restoring a Python backup or importing its data folder converts dictations and
  meetings with an original computer ID into paired records. The converter works
  inside the temporary restore folder. It moves only that computer’s listed WAV
  files, meeting chunks, session tracks, sidecars and named screenshots into
  the new record folder. A shared recording or ambiguous meeting folder stops
  the import before it can replace the current profile.
- Local annotations follow the new desktop ID. App names, host credentials and
  provider settings stay out of downloads. A Python text-only backup can still
  contain paired transcripts. Those recover without audio. A Rust text-only
  backup omits paired records and their search entries.
- Under Host Mode, assign the former computer’s records to the new pairing.
  Matching a computer name grants no access. A fresh pairing also needs the
  assignment when both clients have the same display name.
- `cargo test -p ow-db --test backup_import_tests legacy_host` checks the
  older schema, changed files and conflicting ownership. With `OW_QT_SOURCE`
  and `OW_QT_PYTHON` set, run
  `cargo test -p openwhisper-app --test remote_records_interop -- --ignored`.
  Python writes full and text-only archives. A new Python client downloads
  from the restored Rust host and sends a meeting edit back. The test also
  imports the source folder, plays both WAVs through fake output, deletes
  the recovered records and reopens the database.

### Browsing this computer’s copies on a paired host

- History and Past Meetings load local cards immediately. The desktop asks
  the active pairing for this computer’s saved records over pinned TLS. A
  slow host gets a status message after 400 ms. An unreachable host gets
  30 seconds to recover before the next automatic listing attempt.
- `On` identifies a remote copy. `Also on` means both computers have a copy.
  The local title, edits and reference take priority. A `From` record kept
  here for another device stays separate, even when IDs match. History
  Calendar → Where → Kept on shows the actual host versions.
- The sidebar loads up to 100 recent host records per kind. Calendar and
  sidebar search load up to 500 per kind. Search text stays on the client.
  This view uses the host’s `records_list` permission for the authenticated
  device. It neither opens a live history-sharing session nor exposes the
  results to HTTP, MCP, Quick Record or the transfer picker.
- Opening a host-only meeting downloads its manifest into a disposable
  in-memory database. Transcript, notes and insights are read-only. Playback
  downloads the recording on demand. Rust retains the most recent track in
  a temporary file and rechecks the host's manifest and attachment list
  before reuse. A missing chunk makes a chunk-only recording unavailable.
  **Save editable copy** downloads a local version. Include recording and
  screenshots independently, edit the local version, and reopen the original.
  Confirm the original is unchanged and that a changed pairing cancels a stale transfer.
- Deleting a local record leaves its remote copy alone. Deleting a host-only
  record names the computer in the confirmation. The request includes the
  pairing identity from the listing so switching hosts cannot redirect it.
  Clearing visible history skips both incoming and remote copies.
- Past Meetings → Export past meetings lets you select finished local
  meetings from the visible list. The ZIP goes to `exports` inside the
  configured meetings folder. Each file is Markdown, plain
  text or JSON. No recordings or host-only sessions are downloaded.
- The loopback test `remote_records_interop` checks both Python and Rust
  hosts using isolated profiles, including Python-native dictations and
  meetings, WAV decoding, duplicate IDs, foreign records and deletion.
  The browser check exercises the copies with synthetic records, including
  review and confirmation at 650 px wide with 130% text.

## Interrupted and paused meetings

1. Use disposable recordings. Start with two interrupted meetings. On Quick
   Record, use **Recover** to see both. Choose **Discard** and press Enter on
   the default **Keep meeting** button. Both recordings must remain available.
   Close the list and reopen it from the banner.
2. Make the final save fail. Retry after restoring write access. The original
   stop time and available audio must survive. Verify the incomplete recording
   warning when only partial audio is available.
3. Pause, switch tabs, then reopen Meeting Mode. The clock must stay stopped.
   If the audio device or database rejects Resume, check that audio, captions,
   the saved status and the displayed clock all remain paused. Retry successfully.
   End the meeting and check that a late Resume cannot reopen capture.
4. Run the [Python writer test](../tools/parity/README.md#python-peers). Check the
   two one-second sections meet at 1.5 seconds and the source PCM is unchanged.
   With a copied profile, also check paused meetings, chunks missing from the
   database and transcripts with manual edits. Reopen after recovery to detect
   duplicated turns. Discard a second copy and verify the source is untouched.
5. Repeat the [import tests](../tools/parity/README.md#background-programs-and-imported-meetings)
   with short Windows paths or a profile beneath a symlinked parent. The selected
   and resolved path should both work. Two meetings claiming one folder must
   block discard. A different profile with the same meeting ID must be rejected.
6. In Guided Setup or **Settings > Backup & restore**, choose the old profile.
   Select **Review import**. Custom locations suggested by Python should start
   unchecked. Change the source and check that the old choices disappear.
   Choose the meeting folder, prepare the import and restart. Compare counts
   and audio with the original. Only the Rust copy should change on discard.
   The CLI equivalents are `openwhisper-cli import <source_dir>` with one or
   more absolute paths in `--meetings-dir`, `--recordings-dir` and `--captures-dir`.
   Use a disposable `--data-dir`. The `--apply` option applies the replacement immediately.
7. Move a recording to a folder that already has an unrelated item with the
   same name. Switch back to the default location and leave the recording in
   place. Restart, make a backup including recordings, then restore into a fresh
   profile. Verify the audio and chunks play from the restored folder. The
   unrelated item and permission to read the old location must stay behind.

## Meeting screenshots and reader

While recording, choose **Snap screenshot**, select a region, annotate it, then keep
or discard it. The image uses the meeting time at selection. Pausing or ending the
meeting invalidates an open capture. Check that the screen picker restores the main
window. Capturing a meeting screenshot should leave the clipboard untouched.

Open the screenshot count during recording or from **Read meeting** afterward. Check
the selected time, arrow navigation, **Copy image**, **Save as** and Escape. The most
recent screenshot opens first. Guest dashboards never show these pictures. An explicitly
transferred recording can be opened by the receiving host. Browsing a remote meeting
must never pick up pictures from a different local recording with the same ID.

Open a finished meeting from its wrap-up, History and Calendar. Check the available
report, notes and transcript against the saved session. With both notes and speech,
switch to **Full Document** and compare the saved Markdown, HTML, PDF and Print output.
From the Transcript tab, choose a whole-meeting export and verify the notes are included.
Search for a phrase in the direct PDF, copy a multilingual line and import the
document as meeting knowledge. See [PDF behavior](port/differences.md#rust-decisions).

In **Edit**, add a speaker, fix two lines and change the notes. Switch lines before
saving to check that both edits remain. Reopen and press F5. Verify the selected
section, speaker names, corrections and notes. Clearing the notes must leave the
report intact. Check **Agent Notes** separately. Private annotations must stay out
of exports. Verify **Show Recording Folder** on the local computer. Paired read-only
meetings must not expose local edit or folder controls. After **Save editable copy**, check those controls on the new local meeting.

## Meeting playback

- Change the host title and add three separate live notes. Check the title on the
  dashboard and keep all three timestamps through a generated summary refresh.
  Edit saved notes, reopen the meeting and export. Check that generated text and
  captured notes remain separate, including when a saved edit clears the text.

- Past Meetings can play, stop and seek through recordings saved locally,
  held for another computer or stored on the paired host. Arrow keys on
  the slider move five seconds. The dashboard streams the host's recording
  with HTTP byte ranges and rejects a guest request before opening audio.
- An existing mix takes priority. If there is one complete channel, Rust
  plays it directly. For two channels or a chunk-only session, it uses the
  meeting timeline when available. Without a usable timeline it can still
  play one complete channel. Paired files must match the meeting ID and
  the attachment names and sizes in the manifest.
- The mixer works in ten-second blocks at 16 kHz. It fills gaps with silence
  and averages simultaneous microphone and system samples, rounding down
  as Python does. Local playback caches the mix beside the manifest and
  checks the chunk identities, timestamps, names, sizes and timing. Host
  copies and downloaded chunks use temporary files.
- Playback decodes WAV files in a bounded queue. Seeking goes directly to
  the requested frame. The previous 256 MiB preview limit is gone. The
  recording still has to fit a standard RIFF WAV and the host transfer
  limits. Paired playback downloads the selected audio to disk before it starts.

The following checks use synthetic audio and a simulated output device. Set
`OW_QT_SOURCE` and `OW_QT_PYTHON` to the Python checkout and its interpreter.
The Python comparison checks every sample across a block boundary, replay
after the host loses a chunk, and an optional 150-minute WAV transfer and seek.

```powershell
cargo test -p ow-meeting --lib playback
cargo test -p ow-audio --lib player::source -- --include-ignored
$env:OW_TEST_LARGE_RECORD = "1"
cargo test -p openwhisper-app --test remote_records_interop -- --ignored
Remove-Item Env:OW_TEST_LARGE_RECORD
```

## Dictation originals and AI versions

- The History dialog can preview, copy and select either version of a local
  dictation. Schema 8 stores the choice separately from both texts. Opening
  an upgraded Python database recovers the choice from its `text` column.
- Paste original uses the newest live dictation from this computer, even after
  a restart. It skips uploads, commands, Scratchpad notes and other computers'
  recordings. A successful paste selects Original. Tray copy and blocked
  pastes leave the selection alone.
- A manual record transfer includes the selected text and both alternatives.
  An edit here leaves an existing host copy alone until the next transfer,
  following `a18-records-transfer-by-hand`.

### History access for agents

- The history HTTP API and saved-history MCP tools exclude records from other
  computers by default. Local callers can request stored database copies with
  `include_remote=true` and select one original owner with `device_id`. Filters
  apply before counting, paging or limiting search hits. A page cursor from
  another origin filter is rejected. Meeting segments and insights follow the
  parent meeting's visibility.
- `include_clients` does not open connections. Live remote access still needs
  an explicit session under `a20-peer-history-session`. The paired MCP listener
  exposes read-only tools and rejects requests for other computers' copies on
  both the MCP and HTTP routes. Record recovery grants no MCP access.
- These filters cover the Rust host index and imported SQLite history with
  Python origin columns or metadata. The file transfer protocol still resolves
  the original record ID within the authenticated computer's permitted folders.

## Dictation languages and paired speech

- Voice model shows the selected engine's models, device and language presets.
  Adding a language keeps the current engine language available. Switching from
  Quick Record, the tray, the overlay or a shortcut leaves the engine default
  intact. The final pass reads the latest choice, including changes during capture.
- A model change keeps saved choices that the new engine cannot use. The shortcut
  skips those choices and Voice model marks them with a dashed outline. English-only
  engines explain the limit. The active choice and all presets come from Rust.
  The Python comparison checks accepted and chosen languages, engine fallback,
  the current choice and cycling for each of the 24 models in the Rust catalog.
- Choosing a paired computer opens the pinned speech connection. Its ready frame
  supplies supported languages and the host default. Quick Record can reconnect
  without a new pairing. Forgetting the host clears the live session and credentials.
- A desktop host uses its local model for incoming transcripts even if its owner
  chose a different provider for personal dictation. The two-instance loopback
  test uses temporary profiles, fake microphones and fake recognizers over real TLS.

### Checking the installed speech engine

The native tests feed a synthetic speech WAV to the simulated microphone and deliver
Windows multiply press and release events through the fake keyboard backend. They run
the actual Parakeet Unified recognizer and check history, saved audio and a fake clipboard.
Set OPENWHISPER_RUNTIME_DIR to the installed asr-transcribe folder, OW_PARAKEET_MODEL
to the matching GGUF, OW_SPEECH_WAV to a fixture and OW_EXPECTED_PHRASE to part of its
transcript. The two native_stream tests require parakeet-unified-en. They repeat
the fixture past 30 seconds, check several live revisions, and count calls to
the whole-clip decoder to detect a silent fallback. Select individual CPU tests
on machines without Vulkan.

For the separate nemotron_ tests set OPENWHISPER_RUNTIME_DIR to the NeMo-Speech
component directory, OW_PARAKEET_MODEL to the Nemotron 3.5 GGUF, OW_QT_SOURCE
to the Python checkout and OW_QT_PYTHON to its interpreter. Keep the WAV and
expected text set as above. The CUDA test requires a compatible GPU and runtime.

```text
cargo test --locked -p openwhisper-app --test local_dictation native_ -- --ignored --test-threads=1
cargo test --locked -p openwhisper-app --test local_dictation nemotron_ -- --ignored --test-threads=1
cargo test --locked -p openwhisper-app --test remote_ai remote_dictation
cargo test --locked -p openwhisper-app --test parity_regression python_and_rust_agree_on_dictation_languages_across_models -- --ignored
cargo test --locked -p openwhisper-app --test parity_regression python_editor_roundtrips_rust_actions -- --ignored
```

## Running the layout checks

Build with `npm run ui:build`. With the Playwright Node module and its Chromium browser available,
run `node tools/parity/studio_smoke.cjs --screenshots`. The check serves the built UI in memory,
uses the browser preview data and writes PNGs under `target/ui-check`. It checks that a
long live transcript follows new text while the recording controls stay visible. It also
verifies that scrolling up pauses automatic scrolling. Other checks cover recording, file
ordering, a profile drop, cancel and retry, combined and separate transcripts,
walkthrough recording, agent and copy choices, unsaved edits, earlier write-ups,
Library editing, retention confirmation, saved styles and one-time prompts. It covers
meeting consent, History and Settings at 1216 × 740 with 100% text and 650 × 660 with
130% text. It also exercises priority changes, long alternate spellings, snippet preferences
and app exclusions across page changes. It checks the Actions gallery, editing, saved arguments,
spoken names, link previews, agent options and the shortcut check control. It switches between
Toggle and Push and hold, measures the labels against the available space, checks clipboard
consent on snippet drafts and detects oversized notifications. It also adds and removes
languages, changes engines, checks that the selected language survives a reload and
reconnects a simulated remote speech service. The Host Mode checks change and reset
save folders, exercise both options for existing files, cancel and complete recovery of
a former computer’s records, switch between dashboard views
and start and stop sharing with a simulated client. Add `--scaled` to repeat the
workflows at 900 by 610 with a simulated 125% display scale and 1024 by 640 at 150% with 110% text.
The browser checks use simulated devices. See the [Windows checks](RUST_PARITY_AUDIT.md#evidence-and-remaining-checks) for separate native input and capture results. Moving the window between monitors with different scaling still needs a desktop check.

Use `node tools/parity/studio_smoke.cjs --quick-record --screenshots` for the
paired-engine layout at 1098 × 712 logical pixels and 125% monitor scale, 1216 × 740
at 100%, and 1335 × 774 with 115% text. This checks the column width and title bar
height, the upload area, the new profile draft and the absence of Command Mode prompts.
A separate native check on a 1920 × 1080 display with 125% Windows text size showed
that a 1335-pixel WebView changed from 1068 to 1335 layout pixels. Monitor scaling
was 100% in that test.

## Opening invitations

The app checks `openwhisper://pair` links and `.openwhisper-invite` files on launch.
A second launch sends the validated invite to the running window. macOS can also
deliver invitations through Finder and browser open events. The main window asks
for confirmation before pairing and handles queued invites one at a time.

The Windows installer uses a separate Rust install directory and profile. It leaves
an existing protocol handler in place, so a link may still open Python OpenWhisper.
In that case, paste the link in Remote engine or use **Open with** on an invite file.
Linux packages advertise the URL scheme and invite MIME type. The macOS bundle
declares both the URL scheme and document type.

## Checking file transcription

The Rust tests use temporary recordings and an in-memory speech backend. The checks below
also need FFmpeg for decoding and FFprobe for duration previews. Use the installed tools, PATH or explicit
  `OPENWHISPER_FFMPEG` and `OPENWHISPER_FFPROBE` paths. The interop check uses the Python client from
`OW_QT_SOURCE` and its interpreter in `OW_QT_PYTHON`. It pairs over loopback and exercises
an 80-second FLAC recording through the Rust host, including the second page of PCM. The
reverse check sends a 34-second WAV to the Python host with PyAV and its test engine.
Neither check starts a microphone or requires a downloaded speech model.

```text
cargo test -p ow-audio --lib media:: -- --include-ignored
cargo test -p openwhisper-app --test parity_regression python_uploads_flac_to_rust_host -- --ignored
cargo test -p openwhisper-app --test parity_regression rust_uploads_to_original_python_host -- --ignored
```
