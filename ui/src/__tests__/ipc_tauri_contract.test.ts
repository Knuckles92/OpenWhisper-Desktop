import { checkMicrophone, monitorMicrophone } from "../lib/micMonitor";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();
const listenMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
  Channel: class { onmessage?: unknown },
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => listenMock(...args),
}));

import {
  DEFAULT_SETTINGS,
  getDesktopState,
  openReaderWindow,
  openStatsWindow,
  navigateFromStats,
  readReaderWindow,
  openModelsFolder,
  notifyMainInterfaceReady,
  syncTray,
  openHostFolder,
  cleanHostTemporaryFiles,
  macAccess,
  macAccessTrusted,
  updatedAppNeedsRestart,
  restartUpdatedApp,
  readScratchpad,
  editScratchpad,
  takeScratchpadInput,
  transformScratchpad,
  getOverlayState,
  overlayPainted,
  waitForInvite,
  actionLibrary,
  saveActionEdit,
  tryActionEdit,
  setActionEnabled,
  checkRecordShortcut,
  cancelRecordCheck,
  pickActionProgram,
  adoptExistingModels,
  annotateHistoryEntry,
  recordAnnotation,
  openRecordReference,
  annotateMeeting,
  applyCleanupRunner,
  askMeetingQuestion,
  audioPlaybackPause,
  audioPlaybackPlay,
  audioPlaybackSeek,
  audioPlaybackState,
  audioPlaybackStop,
  bringBackRemoteDictations,
  checkoutPairedMeeting,
  buildMcpClientConfigJson,
  configureMeetingAgent,
  getMeetingAgentAccess,
  previewMcpSetup,
  copyMcpSetup,
  cancelDictation,
  cancelWalkthrough,
  captureWalkthroughShot,
  checkForUpdates,
  confirmRemotePair,
  resolvePairingSave,
  copyLastRawDictation,
  createBackupArchive,
  saveBackupArchive,
  getBackupStatus,
  setBackupSchedule,
  deleteApiKey,
  deleteAppStyle,
  deleteAutomationAction,
  deleteCleanupRule,
  deleteDictionaryEntry,
  setDictionaryStarred,
  deleteHistoryEntry,
  clearLocalHistory,
  recordingRetryQueue,
  retryRecording,
  listSpeechServerModels,
  speechEndpointChoices,
  retranscribeRecording,
  keepFailedRecording,
  openRecordingsFolder,
  deleteMeeting,
  deleteSnippetEntry,
  deleteWalkthrough,
  deleteHook,
  detectHotkeyConflicts,
  setBindingHotkey,
  dismissGpuCrashOffer,
  downloadAndApplyUpdate,
  appUpdateProgress,
  cancelAppUpdate,
  updateReleasePage,
  downloadComponent,
  emitMockEvent,
  enqueueUploadFiles,
  probeUploadFile,
  exportHistory,
  saveHistoryExport,
  exportMeeting,
  saveReaderDocument,
  copyWalkthrough,
  openWalkthroughDocument,
  copyWalkthroughReference,
  dragWalkthroughDocument,
  getWalkthroughReady,
  dismissWalkthroughReady,
  resizeWalkthroughReady,
  walkthroughSendOptions, walkthroughSendThreads, sendWalkthroughToAgent,
  walkthroughStyles,
  walkthroughRetention,
  setWalkthroughRetention,
  editWalkthroughPrompt,
  exportWalkthrough,
  forgetRemoteHost,
  generateMeetingReport,
  generateRemotePairCode,
  generateWalkthroughWriteup,
  getWalkthroughWriting,
  cancelWalkthroughWriteup,
  getAppBreakdownStats,
  getAppInfo,
  getDiagnosticsSummary,
  getDictationState,
  getHistoryEntry,
  getMeetingDetail,
  getRemoteStatus,
  testMeetingConnection,
  getRuntimeStatus,
  getServerStatuses,
  getSettings,
  getDesktopPalette,
  getStatsSummary,
  getHostTelemetry,
  getWalkthroughDetail,
  getWalkthroughPreview,
  getWalkthroughWriteupScreenshots,
  getWalkthroughScreenshot,
  copyWalkthroughScreenshot,
  grantRemoteSession,
  hideWindow,
  importOpenWhisperData,
  inspectOpenWhisperImport,
  inspectBackupArchive,
  isTauriRuntime,
  listApiKeyStatus,
  listAppStyles,
  listAudioDevices,
  listAutomationActions,
  listCleanupRules,
  dictateCleanupRule,
  stopCleanupRule,
  polishCleanupRule,
  listComponents,
  listDictionary,
  listInstalledAgents,
  listCleanupModels,
  listCleanupProviders,
  listMeetings,
  recordingMeetingId,
  getModeRecordings,
  skipMeetingFinalization,
  listPeerHistory,
  listRecoverableMeetings,
  listSnippets,
  listSpeechModels,
  pickSpeechModelFile,
  inspectCustomSpeechModel,
  listCustomSpeechModels,
  discoverSpeechModels,
  listHubSpeechModels,
  downloadHubSpeechModel,
  cancelHubSpeechDownload,
  dismissSpeechModels,
  registerCustomSpeechModel,
  forgetCustomSpeechModel,
  listUploadJobs,
  listWalkthroughs,
  walkthroughAnnotation,
  openWalkthroughReference,
  getHooks,
  hookNeedsHttps,
  openMeetingDashboard,
  openMeetingFolder,
  pauseMeeting,
  pauseWalkthrough,
  pickUploadFiles,
  queryHistory,
  removeComponent,
  removeUploadJob,
  requestRemotePair,
  rerunMeetingStep,
  resetSettings,
  patchCoreSettings,
  saveCleanupProfile,
  selectCleanupProfile,
  deleteCleanupProfile,
  saveTransform,
  deleteTransform,
  resolveRecoverableMeeting,
  respondConsent,
  respondRemotePairApproval,
  resumeMeeting,
  retitleHistoryEntry,
  revokeRemoteClient,
  revokeRemoteSession,
  saveScratchpadToHistory,
  saveWalkthroughShotMarkup,
  scanRemoteHosts,
  setApiKey,
  setMeetingInsightsEnabled,
  setRemoteHostMode,
  setServerEnabled,
  showWindow,
  stageBackupRestore,
  stageRestore,
  startDictation,
  startProfileDictation,
  getRecordingProfile,
  restyleDictation,
  tryCleanupProfile,
  startMeeting,
  startMicTest,
  startWalkthrough,
  stopDictation,
  stopMeeting,
  stopMicTest,
  stopWalkthrough,
  subscribeEvent,
  testAutomationAction,
  testHook,
  transferRemoteRecords,
  updateHistoryEntry,
  updateMeeting,
  updateSettings,
  updateWalkthrough,
  upsertAppStyle,
  upsertAutomationAction,
  upsertCleanupRule,
  upsertDictionaryEntry,
  upsertSnippetEntry,
  saveHook,
  webhookSecret,
  verifyApiKey,
  requestMeetingSnap, listMeetingScreenshots, readMeetingScreenshot, saveMeetingScreenshotAs,
} from "../lib/ipc";

describe("Full Phases 1–8 Tauri runtime IPC invoke & event contracts", () => {
  const originalWindow = globalThis.window;

  beforeEach(() => {
    invokeMock.mockReset();
    listenMock.mockReset();
    invokeMock.mockResolvedValue({ ok: true });
    listenMock.mockResolvedValue(() => {});
    Object.defineProperty(globalThis, "window", {
      value: { __TAURI_INTERNALS__: {} },
      configurable: true,
      writable: true,
    });
  });

  afterEach(() => {
    Object.defineProperty(globalThis, "window", {
      value: originalWindow,
      configurable: true,
      writable: true,
    });
  });

  it("requests a new audio probe without granting consent and calls only named macOS actions", async () => {
    await respondConsent("meeting-audio-1", false, true);
    expect(invokeMock).toHaveBeenCalledWith("respond_consent", { requestId:"meeting-audio-1", approved:false, retryAudio:true });
    for (const action of ["open_keychain","open_screen_recording","open_microphone"] as const) {
      await macAccess(action);
      expect(invokeMock).toHaveBeenLastCalledWith("mac_access", {action});
    }
  });

  it("opens the default model cache or the folder for a selected model by ID", async () => {
    await openModelsFolder();
    expect(invokeMock).toHaveBeenCalledWith("open_models_folder", { id: null });
    await openModelsFolder("custom-abc");
    expect(invokeMock).toHaveBeenLastCalledWith("open_models_folder", { id: "custom-abc" });
  });

  it("opens Stats independently and sends feature selections to the main window", async () => {
    await openStatsWindow(true);
    expect(invokeMock).toHaveBeenLastCalledWith("open_stats_window", { host: true });
    for (const destination of ["quick_record", "meeting", "host_dashboard", "toggle_host_mode", "snippets"] as const) {
      await navigateFromStats(destination);
      expect(invokeMock).toHaveBeenLastCalledWith("navigate_from_stats", { destination });
    }
  });

  it("hands reader pages to the native window and requests only the caller's own document", async () => {
    const payload = { title: "Interview", text: "", pageId: "detail", raw: true,
      pages: [{ id: "detail", label: "Transcript", text: "Fixed.", rawText: "raw" }] };
    await openReaderWindow(payload);
    expect(invokeMock).toHaveBeenCalledWith("open_reader_window", { document: payload });
    invokeMock.mockResolvedValueOnce(payload);
    expect(await readReaderWindow()).toEqual(payload);
    expect(invokeMock).toHaveBeenLastCalledWith("read_reader_window");
  });

  it("exports complete local JSON while keeping colliding paired records separate", async () => {
    const display = {
      id:"hist-1", title:"T", text:"body", rawText:"body", createdAt:"2026-01-01", durationMs:1000,
      wordCount:1, source:"dictation" as const, modelId:"asr", tags:[], starred:false, cleanedUp:false,
    };
    const saved = { ...display, showOriginal:true, cleanedText:"Body.", metadataJson:'{"file_size":500}' };
    const native = JSON.stringify({ format_version:1, exported_at:"today", entries:[saved] });
    invokeMock.mockResolvedValueOnce(native);
    expect((await exportHistory("json", [display])).content).toBe(native);
    const paired = { ...display, text:"on host", storedOn:{host:"paired",scope:"scope",hasAudio:false} };
    const origin = { ...display, id:"owned-elsewhere", originDeviceId:"phone" };
    invokeMock.mockResolvedValueOnce(native);
    const mixed = await exportHistory("json", [paired, display, origin]);
    expect(JSON.parse(mixed.content)).toEqual({
      format_version:1, exported_at:"today", entries:[paired, saved, origin],
    });
    expect(invokeMock).toHaveBeenLastCalledWith("export_history", {format:"json", entryIds:["hist-1"]});
    const shared = await exportHistory("json", [paired, origin]);
    expect(JSON.parse(shared.content)).toMatchObject({format_version:1, entries:[paired, origin]});
    expect(invokeMock).toHaveBeenCalledTimes(2);
    invokeMock.mockResolvedValueOnce('{"entries":[]}');
    await expect(exportHistory("json", [display])).rejects.toThrow("Refresh History");
  });

  it("sends History documents to the native picker without accepting a renderer destination", async () => {
    const documents = [{stem:"unknown_date", content:"transcript"}];
    invokeMock.mockResolvedValueOnce(null);
    await expect(saveHistoryExport("md", true, documents)).resolves.toBeNull();
    expect(invokeMock).toHaveBeenLastCalledWith("save_history_export", {format:"md", separate:true, documents});
  });

  it("requests an approved host folder and only sends a confirmed temporary cleanup", async () => {
    await expect(cleanHostTemporaryFiles(false)).rejects.toThrow("Confirm cleanup");
    await openHostFolder("D:/Data/openwhisper.db");
    await cleanHostTemporaryFiles(true);
    expect(invokeMock.mock.calls).toEqual([
      ["open_host_folder", {path:"D:/Data/openwhisper.db"}],
      ["clean_host_temporary_files", {confirmed:true}],
    ]);
  });

  it("routes desktop and update actions through the native shell", async () => {
    await syncTray(true, "2.9.26");
    await syncTray(false, null);
    await macAccess("inspect");
    await macAccessTrusted();
    await updatedAppNeedsRestart();
    await restartUpdatedApp();
    expect(invokeMock.mock.calls).toEqual([
      ["sync_tray", {host: true, version: "2.9.26"}],
      ["sync_tray", {host: false, version: null}],
      ["mac_access", {action: "inspect"}],
      ["mac_access_trusted"],
      ["updated_app_needs_restart"],
      ["restart_updated_app"],
    ]);
  });

  it("keeps the Scratchpad file, caret and transform commands separate from History", async () => {
    await readScratchpad();
    await editScratchpad("");
    const left = "📝" + "x".repeat(999);
    const right = "y".repeat(199) + "🎧";
    await takeScratchpadInput(left + "word" + right, left.length, left.length + 4);
    await transformScratchpad("formal", "word");
    expect(invokeMock.mock.calls).toEqual([
      ["read_scratchpad"],
      ["edit_scratchpad", { text: "" }],
      ["take_scratchpad_input", { before: "x".repeat(999), selected: "word", after: "y".repeat(199) }],
      ["transform_scratchpad", { id: "formal", text: "word" }],
    ]);
  });

  it("drops a Settings test when navigation wins before or during dispatch", async () => {
    const edit = { baseline: null, draft: { id: "", name: "Test", kind: "program" as const,
      enabled: true, description: "", spoken_names: [], hotkey: "", shaping: "raw",
      params: { program: "example", args: [], timeout_s: 2 } } };
    const early = new AbortController();
    invokeMock.mockResolvedValueOnce("early-id");
    const first = tryActionEdit(edit, "sample", early.signal);
    early.abort();
    expect(await first).toMatchObject({ ok: false, canceled: true });
    expect(invokeMock.mock.calls).toEqual([
      ["reserve_action_trial", { name: "Test" }],
      ["cancel_action_trial", { trialId: "early-id" }],
    ]);

    const active = new AbortController();
    invokeMock.mockResolvedValueOnce("active-id").mockImplementationOnce(async () => {
      active.abort();
      return { ok: true, message: "Finished", output: "Late answer" };
    });
    const result = await tryActionEdit(edit, "sample", active.signal);
    expect(result).toEqual({ ok: false, canceled: true, message: "Action canceled." });
    expect(invokeMock.mock.calls.slice(-2)).toEqual([
      ["try_action_edit", { edit, sampleText: "sample", trialId: "active-id" }],
      ["cancel_action_trial", { trialId: "active-id" }],
    ]);

    const finished = new AbortController();
    invokeMock.mockResolvedValueOnce("next-id").mockResolvedValueOnce({ ok: true, message: "Finished" });
    await tryActionEdit(edit, "sample", finished.signal);
    finished.abort();
    expect(invokeMock).toHaveBeenLastCalledWith("try_action_edit", { edit, sampleText: "sample", trialId: "next-id" });
  });

  it("requests meeting images by opaque id and keeps save paths with the native chooser", async () => {
    const meetingId = "m_a1";
    const id = "b".repeat(32);
    await requestMeetingSnap(meetingId);
    expect(invokeMock).toHaveBeenLastCalledWith("request_meeting_snap", { meetingId });
    invokeMock.mockResolvedValueOnce([{ id, seconds: 72 }]);
    expect(await listMeetingScreenshots(meetingId)).toEqual([{ id, seconds: 72 }]);
    expect(invokeMock).toHaveBeenLastCalledWith("list_meeting_screenshots", { meetingId });
    invokeMock.mockResolvedValueOnce(new Uint8Array([137, 80, 78, 71]).buffer);
    const image = await readMeetingScreenshot(meetingId, id);
    expect(invokeMock).toHaveBeenLastCalledWith("read_meeting_screenshot", { meetingId, id });
    expect(image.type).toBe("image/png");
    expect(image.size).toBe(4);
    invokeMock.mockResolvedValueOnce(false);
    expect(await saveMeetingScreenshotAs(meetingId, id)).toBe(false);
    expect(invokeMock).toHaveBeenLastCalledWith("save_meeting_screenshot_as", { meetingId, id });
  });

  it("confirms the local address and keeps the MCP token out of setup arguments", async () => {
    const url = "http://127.0.0.1:8888/mcp";
    const action = { kind: "enable_and_copy", confirmedUrl: url, includeConnection: true } as const;
    await getMeetingAgentAccess();
    expect(invokeMock).toHaveBeenLastCalledWith("get_meeting_agent_access");
    await configureMeetingAgent(action);
    expect(invokeMock).toHaveBeenLastCalledWith("configure_meeting_agent", { action });
    await previewMcpSetup("claude");
    expect(invokeMock).toHaveBeenLastCalledWith("preview_mcp_setup", { kind: "claude" });
    await copyMcpSetup("claude", url);
    expect(invokeMock).toHaveBeenLastCalledWith("copy_mcp_setup", { kind: "claude", expectedUrl: url });
  });

  it("shows the desktop before waiting for a visible frame", async () => {
    const frames: FrameRequestCallback[] = [];
    const page = { hidden: true };
    vi.stubGlobal("document", page);
    vi.stubGlobal("requestAnimationFrame", (fn: FrameRequestCallback) => frames.push(fn));
    try {
      const initial = { settings: DEFAULT_SETTINGS, pendingUpdateError: "Update rolled back" };
      invokeMock.mockResolvedValueOnce(initial);
      expect(await getDesktopState()).toBe(initial);
      const ready = notifyMainInterfaceReady(true);
      expect(invokeMock.mock.calls).toEqual([
        ["get_desktop_state"],
        ["main_interface_ready", { phase: "mounted" }],
      ]);
      frames.shift()!(0);
      page.hidden = false;
      frames.shift()!(16);
      expect(invokeMock).toHaveBeenCalledTimes(2);
      frames.shift()!(32);
      await ready;
      expect(invokeMock).toHaveBeenLastCalledWith("main_interface_ready", { phase: "painted" });
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("reveals the initialization error without reporting a successful first frame", async () => {
    await notifyMainInterfaceReady(false);
    expect(invokeMock.mock.calls).toEqual([["main_interface_ready", { phase: "failed" }]]);
  });

  it("acknowledges only the recording that reached the canvas", async () => {
    const snapshot = { state: "Recording", recordingGeneration: 9,
      startup: {elapsedMs: 1723, level: 0.1, history: [0.4, 0.6], preview: {stable:"", tail:"first"}} };
    invokeMock.mockResolvedValueOnce(snapshot);
    expect(await getOverlayState()).toEqual(snapshot);
    expect(invokeMock).toHaveBeenLastCalledWith("get_overlay_state");
    await overlayPainted(9);
    expect(invokeMock).toHaveBeenLastCalledWith("overlay_painted", {generation:9});
  });

  it("checks only the setup microphone, reports quiet or detected audio and releases it after 15 seconds", async () => {
    vi.useFakeTimers();
    try {
      for (const heard of [false, true]) {
        invokeMock.mockClear();
        invokeMock.mockResolvedValueOnce({ active: true, deviceName: "Desk" });
        const verdict = vi.fn(), finished = vi.fn(), failed = vi.fn(), level = vi.fn();
        const release = checkMicrophone("desk", level, verdict, finished, failed);
        await vi.advanceTimersByTimeAsync(0);
        const send = listenMock.mock.calls.at(-1)![1];
        send({payload:{source:"loopback",level:1,rms:0.4}});
        send({payload:{source:"mic_test",level:1,rms:0.003}});
        expect(level).toHaveBeenCalledExactlyOnceWith(0);
        await vi.advanceTimersByTimeAsync(3999);
        expect(verdict).toHaveBeenLastCalledWith("listening");
        await vi.advanceTimersByTimeAsync(1);
        expect(verdict).toHaveBeenLastCalledWith("quiet");
        if (heard) send({payload:{source:"mic_test",level:0.01,rms:0.02}});
        await vi.advanceTimersByTimeAsync(11000);
        expect(verdict).toHaveBeenLastCalledWith(heard ? "heard" : "silent");
        expect(finished).toHaveBeenCalledOnce();
        await release();
        expect(invokeMock.mock.calls.map(c => c[0])).toEqual(["start_mic_test", "stop_mic_test"]);
        expect(failed).not.toHaveBeenCalled();
      }
    } finally { vi.useRealTimers(); }
  });

  it("releases a late microphone preview before opening the next page's meter", async () => {
    const started = vi.fn(), level = vi.fn(), failed = vi.fn(), off = vi.fn();
    let finish!: (value: unknown) => void;
    listenMock.mockResolvedValue(off);
    invokeMock.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
      .mockResolvedValueOnce({ stopped:true }).mockResolvedValueOnce({active:true,deviceName:"Headset"});
    const first = monitorMicrophone({deviceId:"desk",started,level,failed});
    await vi.waitFor(() => expect(invokeMock).toHaveBeenCalledWith("start_mic_test",{deviceId:"desk"}));
    first();
    const second = monitorMicrophone({deviceId:"headset",started,level,failed});
    finish({active:true,deviceName:"Desk"});
    await vi.waitFor(() => expect(started).toHaveBeenCalledWith("Headset"));
    expect(started).toHaveBeenCalledOnce();
    expect(invokeMock.mock.calls.map(call => call[0])).toEqual(["start_mic_test","stop_mic_test","start_mic_test"]);
    const send = listenMock.mock.calls[1][1];
    for (const source of ["mic","loopback","mic_test"]) send({payload:{source,level:0.8,rms:0.03}});
    expect(level).toHaveBeenCalledOnce();
    expect(level).toHaveBeenCalledWith(0.8,0.03);
    second();
    await vi.waitFor(() => expect(off).toHaveBeenCalledTimes(2));
    expect(invokeMock).toHaveBeenLastCalledWith("stop_mic_test");
    expect(failed).not.toHaveBeenCalled();
  });

  it("limits screenshot commands to the display receiving them", async () => {
    Object.assign(window, { __TAURI_INTERNALS__: { metadata: { currentWindow: { label: "snap-12-1" } } } });
    for (const event of ["snap:keep", "snap:clear"] as const) {
      const off = await subscribeEvent(event, () => {});
      expect(listenMock).toHaveBeenLastCalledWith(event, expect.any(Function), { target: "snap-12-1" });
      off();
    }
  });

  it("listens before reading and waits for confirmation before taking another invite", async () => {
    const off = vi.fn();
    const deliver = vi.fn();
    let wake!: () => void;
    let finish!: (value: null) => void;
    listenMock.mockImplementation(async (name: string, handler: (event: { payload: null }) => void) => {
      expect(name).toBe("remote:invite");
      wake = () => handler({ payload: null });
      return off;
    });
    invokeMock.mockImplementationOnce(() => new Promise<null>((resolve) => { finish = resolve; }))
      .mockResolvedValueOnce("first").mockResolvedValueOnce("second");
    const cancel = waitForInvite(deliver);
    await vi.waitFor(() => expect(invokeMock).toHaveBeenCalledWith("take_startup_invite"));
    expect(listenMock.mock.invocationCallOrder[0]).toBeLessThan(invokeMock.mock.invocationCallOrder[0]);
    wake();
    finish(null);
    await vi.waitFor(() => expect(deliver).toHaveBeenCalledWith("first"));
    expect(off).toHaveBeenCalledOnce();
    wake();
    expect(invokeMock).toHaveBeenCalledTimes(2);
    cancel();
    const next = waitForInvite(deliver);
    await vi.waitFor(() => expect(deliver).toHaveBeenLastCalledWith("second"));
    next();
    expect(deliver).toHaveBeenCalledTimes(2);
  });

  it("invokes all Phase 1–6 core, settings, window, history, personalize, meeting, walkthrough, upload & backup commands", async () => {
    expect(isTauriRuntime()).toBe(true);

    await getAppInfo();
    expect(invokeMock).toHaveBeenLastCalledWith("get_app_info");

    await getDictationState();
    expect(invokeMock).toHaveBeenLastCalledWith("get_dictation_state");

    await startDictation();
    expect(invokeMock).toHaveBeenLastCalledWith("start_dictation");

    await startProfileDictation("email");
    expect(invokeMock).toHaveBeenLastCalledWith("start_profile_dictation", { profileId: "email" });
    await getRecordingProfile();
    expect(invokeMock).toHaveBeenLastCalledWith("recording_profile");
    await restyleDictation("entry-1", "standard-cleanup");
    expect(invokeMock).toHaveBeenLastCalledWith("restyle_dictation", {
      entryId: "entry-1", profileId: "standard-cleanup",
    });
    const draft = { id: "", name: "", instructions: "As a haiku.", hotkey: "", use_learned_rules: false };
    await tryCleanupProfile("um hello", draft);
    expect(invokeMock).toHaveBeenLastCalledWith("try_cleanup_profile", { words: "um hello", profile: draft });

    await stopDictation();
    expect(invokeMock).toHaveBeenLastCalledWith("stop_dictation");

    await cancelDictation();
    expect(invokeMock).toHaveBeenLastCalledWith("cancel_dictation");

    await copyLastRawDictation();
    expect(invokeMock).toHaveBeenLastCalledWith("copy_last_raw_dictation");

    await showWindow("snap");
    expect(invokeMock).toHaveBeenLastCalledWith("show_window", { kind: "snap" });

    await hideWindow("walkthrough");
    expect(invokeMock).toHaveBeenLastCalledWith("hide_window", { kind: "walkthrough" });

    invokeMock.mockResolvedValueOnce({ ...DEFAULT_SETTINGS });
    await getSettings();
    expect(invokeMock).toHaveBeenLastCalledWith("get_settings");

    const desktop = { desktop: true, mode: "dark", colors: { background: "#1a1b26", foreground: "#a9b1d6" } };
    invokeMock.mockResolvedValueOnce(desktop);
    expect(await getDesktopPalette("omarchy")).toEqual(desktop);
    expect(invokeMock).toHaveBeenLastCalledWith("get_desktop_palette", { preference: "omarchy" });

    invokeMock.mockResolvedValueOnce({ ...DEFAULT_SETTINGS, overlayLook: "ocean" });
    await updateSettings({ overlayLook: "ocean", overlayLabelParts: { dot: true, status: false, timer: true } });
    expect(invokeMock).toHaveBeenLastCalledWith("update_settings", {
      patch: {
        overlayLook: "ocean",
        overlayLabelParts: { dot: true, status: false, timer: true },
      },
    });

    invokeMock.mockResolvedValueOnce({ ...DEFAULT_SETTINGS });
    await resetSettings();
    expect(invokeMock).toHaveBeenLastCalledWith("reset_settings");

    await queryHistory({ search: "rust", limit: 20 });
    expect(invokeMock).toHaveBeenLastCalledWith("query_history", {
      query: { search: "rust", limit: 20 },
    });

    await getHistoryEntry("hist-1");
    expect(invokeMock).toHaveBeenLastCalledWith("get_history_entry", { id: "hist-1" });

    await updateHistoryEntry("hist-1", { starred: true });
    expect(invokeMock).toHaveBeenLastCalledWith("update_history_entry", {
      id: "hist-1",
      patch: { starred: true },
    });

    await retitleHistoryEntry("hist-1", "Renamed");
    expect(invokeMock).toHaveBeenLastCalledWith("retitle_history_entry", {
      id: "hist-1",
      title: "Renamed",
    });

    await annotateHistoryEntry("hist-1", { summary: "Sum", notes: "Note", tags: ["t1"] });
    expect(invokeMock).toHaveBeenLastCalledWith("annotate_history_entry", {
      id: "hist-1",
      summary: "Sum",
      notes: "Note",
      tags: ["t1"],
    });

    for (const kind of ["transcription", "meeting", "walkthrough"] as const) {
      await recordAnnotation(kind, "item-1");
      expect(invokeMock).toHaveBeenLastCalledWith("record_annotation", {kind, id:"item-1", edit:null});
      await recordAnnotation(kind, "item-1", {action:"clear"});
      expect(invokeMock).toHaveBeenLastCalledWith("record_annotation", {kind, id:"item-1", edit:{action:"clear"}});
      await openRecordReference(kind, "item-1", "https://example.invalid/task");
      expect(invokeMock).toHaveBeenLastCalledWith("open_record_reference", {kind, id:"item-1", url:"https://example.invalid/task"});
    }
    await deleteHistoryEntry("hist-1");
    expect(invokeMock).toHaveBeenLastCalledWith("delete_history_entry", { id: "hist-1" });
    await deleteHistoryEntry("hist-2", true);
    expect(invokeMock).toHaveBeenLastCalledWith("delete_history_entry", { id: "hist-2", deleteAudio: true });
    await deleteHistoryEntry("take-1", true, true);
    expect(invokeMock).toHaveBeenLastCalledWith("delete_history_entry", { id: "take-1", deleteAudio: true, failedOnly: true });
    await clearLocalHistory(false);
    expect(invokeMock).toHaveBeenLastCalledWith("clear_local_history", { deleteAudio: false });
    await recordingRetryQueue();
    expect(invokeMock).toHaveBeenLastCalledWith("recording_retry_queue");
    await keepFailedRecording("take-1");
    expect(invokeMock).toHaveBeenLastCalledWith("keep_failed_recording", { id: "take-1" });
    const destination = { backend: "parakeet", model: "parakeet-v3", host: null, speechDestination: null, cleanupProvider: null, cleanupModel: null };
    await retranscribeRecording("take-1", "scope", destination);
    expect(invokeMock).toHaveBeenLastCalledWith("retranscribe_recording", { id: "take-1", scope: "scope", destination });
    await retryRecording("take-1", destination, true);
    expect(invokeMock).toHaveBeenLastCalledWith("retry_recording", { id: "take-1", destination, queued: true });
    await openRecordingsFolder("take-1");
    expect(invokeMock).toHaveBeenLastCalledWith("open_recordings_folder", { id: "take-1" });

    invokeMock.mockResolvedValueOnce("# exported");
    await exportHistory("md", [
      {
        id: "hist-1",
        title: "T",
        text: "Body",
        rawText: "body",
        createdAt: new Date().toISOString(),
        durationMs: 1000,
        wordCount: 1,
        source: "dictation",
        modelId: "parakeet-tdt-0.6b-v2",
        tags: [],
        starred: false,
        cleanedUp: true,
      },
    ]);
    expect(invokeMock).toHaveBeenLastCalledWith("export_history", {
      format: "md",
      entryIds: ["hist-1"],
    });

    await saveScratchpadToHistory("hello world", "My Note");
    expect(invokeMock).toHaveBeenLastCalledWith("save_scratchpad_entry", {
      title: "My Note",
      text: "hello world",
    });

    await getStatsSummary();
    expect(invokeMock).toHaveBeenLastCalledWith("get_stats_summary");
    await getHostTelemetry(true);
    expect(invokeMock).toHaveBeenLastCalledWith("get_host_telemetry", { includeStorage: true });

    await recordingMeetingId();
    expect(invokeMock).toHaveBeenLastCalledWith("recording_meeting_id");
    await getModeRecordings();
    expect(invokeMock).toHaveBeenLastCalledWith("get_mode_recordings");
    await skipMeetingFinalization("mtg-1");
    expect(invokeMock).toHaveBeenLastCalledWith("skip_meeting_finalization", { id: "mtg-1" });
    await listMeetings();
    expect(invokeMock).toHaveBeenLastCalledWith("list_meetings");

    await listMeetings({ localOnly: true, limit: 500 });
    expect(invokeMock).toHaveBeenLastCalledWith("list_meetings", { localOnly: true, limit: 500 });
    await openMeetingFolder("mtg-1");
    expect(invokeMock).toHaveBeenLastCalledWith("open_meeting_folder", { id: "mtg-1" });
    await getMeetingDetail("mtg-1");
    expect(invokeMock).toHaveBeenLastCalledWith("get_meeting_detail", { id: "mtg-1" });
    const noteEdit = { action: "save" as const, summary: "Budget", notes: "Ask Pat", tags: ["review"] };
    await annotateMeeting("mtg-1", noteEdit);
    expect(invokeMock).toHaveBeenLastCalledWith("annotate_meeting", { id: "mtg-1", edit: noteEdit });
    await annotateMeeting("mtg-1", { action: "clear" });
    expect(invokeMock).toHaveBeenLastCalledWith("annotate_meeting", { id: "mtg-1", edit: { action: "clear" } });

    await stopMeeting("mtg-1");
    expect(invokeMock).toHaveBeenLastCalledWith("stop_meeting", { id: "mtg-1" });

    await listWalkthroughs();
    expect(invokeMock).toHaveBeenLastCalledWith("list_walkthroughs");
    await listWalkthroughs("guide step");
    expect(invokeMock).toHaveBeenLastCalledWith("list_walkthroughs", {query:"guide step"});
    await walkthroughAnnotation("wt-1");
    expect(invokeMock).toHaveBeenLastCalledWith("walkthrough_annotation", {id:"wt-1", edit:null});
    await walkthroughAnnotation("wt-1", noteEdit);
    expect(invokeMock).toHaveBeenLastCalledWith("walkthrough_annotation", {id:"wt-1", edit:noteEdit});
    await openWalkthroughReference("wt-1","https://example.invalid/1");
    expect(invokeMock).toHaveBeenLastCalledWith("open_walkthrough_reference", {id:"wt-1", url:"https://example.invalid/1"});

    await getWalkthroughDetail("wt-1");
    expect(invokeMock).toHaveBeenLastCalledWith("get_walkthrough_detail", { id: "wt-1" });

    await getWalkthroughPreview("wt-1", "s1");
    expect(invokeMock).toHaveBeenLastCalledWith("get_walkthrough_preview", { id: "wt-1", shotId: "s1", thumbnail: false });
    await getWalkthroughPreview("wt-1", "s1", true);
    expect(invokeMock).toHaveBeenLastCalledWith("get_walkthrough_preview", { id: "wt-1", shotId: "s1", thumbnail: true });
    await getWalkthroughWriteupScreenshots("wt-1", 2);
    expect(invokeMock).toHaveBeenLastCalledWith("get_walkthrough_writeup_screenshots", { id: "wt-1", version: 2 });
    await getWalkthroughScreenshot("wt-1", 2, "shot-4");
    expect(invokeMock).toHaveBeenLastCalledWith("get_walkthrough_screenshot", { id: "wt-1", version: 2, shotId: "shot-4" });
    await copyWalkthroughScreenshot("wt-1", 2, "shot-4");
    expect(invokeMock).toHaveBeenLastCalledWith("copy_walkthrough_screenshot", { id: "wt-1", version: 2, shotId: "shot-4" });

    await startWalkthrough("Demo");
    expect(invokeMock).toHaveBeenLastCalledWith("start_walkthrough", { title: "Demo", autoMode: false });
    await startWalkthrough("Auto", true, "Bug Report");
    expect(invokeMock).toHaveBeenLastCalledWith("start_walkthrough", { title: "Auto", autoMode: true, writeupStyle: "Bug Report" });

    await stopWalkthrough("wt-1");
    expect(invokeMock).toHaveBeenLastCalledWith("stop_walkthrough", { id: "wt-1" });

    await walkthroughRetention();
    expect(invokeMock).toHaveBeenLastCalledWith("walkthrough_retention");
    const expected = { root: "captures", days: 0 };
    await setWalkthroughRetention(expected, 7);
    expect(invokeMock).toHaveBeenLastCalledWith("set_walkthrough_retention", { expected, days: 7 });
    const edit = { action: "save", name: "Changes", instructions: "Group by screen.", preserve_prompt: true } as const;
    await editWalkthroughPrompt(edit);
    expect(invokeMock).toHaveBeenLastCalledWith("edit_walkthrough_prompt", { edit });
    await walkthroughSendOptions();
    expect(invokeMock).toHaveBeenLastCalledWith("walkthrough_send_options");
    await walkthroughSendThreads();
    expect(invokeMock).toHaveBeenLastCalledWith("walkthrough_send_threads");
    for (const destination of [
      { target: "t3", folder: "C:\\Projects\\Demo", threadId: "t1", threadTitle: "Settings" },
      { target: "t3", folder: "C:\\Projects\\Demo" },
      { target: "codex", folder: "C:\\Projects\\Example", remember: true },
    ] as const) {
      await sendWalkthroughToAgent("wt-1", 3, destination);
      expect(invokeMock).toHaveBeenLastCalledWith("send_walkthrough_to_agent", { id: "wt-1", version: 3, destination });
    }
    await walkthroughStyles();
    expect(invokeMock).toHaveBeenLastCalledWith("walkthrough_styles");
    for (const [format, wire] of [["docx", "word"], ["markdown", "agent"], ["agent_task", "agent_task"], ["both", "both"], ["pdf", "pdf"]] as const) {
      await copyWalkthrough("wt-1", format, 2);
      expect(invokeMock).toHaveBeenLastCalledWith("copy_walkthrough", { id: "wt-1", format: wire, version: 2 });
    }
    await exportWalkthrough("wt-1", "markdown", undefined, 1);
    expect(invokeMock).toHaveBeenLastCalledWith("export_walkthrough", { id: "wt-1", format: "markdown", outputPath: null, version: 1 });
    await getWalkthroughReady();
    expect(invokeMock).toHaveBeenLastCalledWith("get_walkthrough_ready");
    await resizeWalkthroughReady(195);
    expect(invokeMock).toHaveBeenLastCalledWith("resize_walkthrough_ready", { height: 195 });
    await copyWalkthroughReference("wt-1", 2);
    expect(invokeMock).toHaveBeenLastCalledWith("copy_walkthrough_reference", { id: "wt-1", version: 2 });
    await dragWalkthroughDocument("wt-1", 2, "open_markdown");
    expect(invokeMock).toHaveBeenLastCalledWith("drag_walkthrough_document", { id: "wt-1", version: 2, action: "open_markdown" });
    await dismissWalkthroughReady("wt-1", 2, true);
    expect(invokeMock).toHaveBeenLastCalledWith("dismiss_walkthrough_ready", { id: "wt-1", version: 2, review: true });
    for (const action of ["open_pdf", "open_word", "open_markdown", "reveal"] as const) {
      await openWalkthroughDocument("wt-1", 3, action);
      expect(invokeMock).toHaveBeenLastCalledWith("open_walkthrough_document", { id: "wt-1", version: 3, action });
    }

    await updateWalkthrough("wt-1", { title: "Updated" });
    expect(invokeMock).toHaveBeenLastCalledWith("update_walkthrough", {
      id: "wt-1",
      patch: { title: "Updated" },
    });

    await listDictionary();
    expect(invokeMock).toHaveBeenLastCalledWith("list_dictionary");

    await upsertDictionaryEntry({ phrase: "ow", replacement: "RustyWhisper", caseSensitive: false });
    expect(invokeMock).toHaveBeenLastCalledWith("upsert_dictionary_entry", {
      entry: { phrase: "ow", replacement: "RustyWhisper", caseSensitive: false },
    });

    await setDictionaryStarred("d-1", true);
    expect(invokeMock).toHaveBeenLastCalledWith("set_dictionary_starred", { id: "d-1", starred: true });
    await deleteDictionaryEntry("d-1");
    expect(invokeMock).toHaveBeenLastCalledWith("delete_dictionary_entry", { id: "d-1" });

    await listSnippets();
    expect(invokeMock).toHaveBeenLastCalledWith("list_snippets");

    await upsertSnippetEntry({ trigger: "sig", expansion: "Thanks {{clipboard}}", category: "General", enabled: true, formatted: true, allowClipboard: true });
    expect(invokeMock).toHaveBeenLastCalledWith("upsert_snippet_entry", {
      entry: { trigger: "sig", expansion: "Thanks {{clipboard}}", category: "General", enabled: true, formatted: true, allowClipboard: true },
    });

    await deleteSnippetEntry("s-1");
    expect(invokeMock).toHaveBeenLastCalledWith("delete_snippet_entry", { id: "s-1" });

    await listAppStyles();
    expect(invokeMock).toHaveBeenLastCalledWith("list_app_styles");

    await upsertAppStyle({
      appName: "Slack",
      category: "chat",
      tone: "casual",
      customInstruction: "",
      enabled: true,
    });
    expect(invokeMock).toHaveBeenLastCalledWith("upsert_app_style", {
      rule: {
        appName: "Slack",
        category: "chat",
        tone: "casual",
        customInstruction: "",
        enabled: true,
      },
    });

    await deleteAppStyle("as-1");
    expect(invokeMock).toHaveBeenLastCalledWith("delete_app_style", { id: "as-1" });

    await listCleanupRules();
    expect(invokeMock).toHaveBeenLastCalledWith("list_cleanup_rules");
    const progress = vi.fn();
    await dictateCleanupRule("take", progress);
    expect(invokeMock).toHaveBeenLastCalledWith("dictate_cleanup_rule", {
      requestId: "take", onProgress: expect.objectContaining({onmessage: progress}),
    });
    await stopCleanupRule("take", true);
    expect(invokeMock).toHaveBeenLastCalledWith("stop_cleanup_rule", {requestId: "take", discard: true});
    await polishCleanupRule("my words", "ollama", "local");
    expect(invokeMock).toHaveBeenLastCalledWith("polish_cleanup_rule", {instruction: "my words", provider:"ollama", model:"local"});

    await upsertCleanupRule({ name: "No fillers", instruction: "Remove um", source: "user", enabled: true });
    expect(invokeMock).toHaveBeenLastCalledWith("upsert_cleanup_rule", {
      rule: { name: "No fillers", instruction: "Remove um", source: "user", enabled: true },
    });

    await deleteCleanupRule("cr-1");
    expect(invokeMock).toHaveBeenLastCalledWith("delete_cleanup_rule", { id: "cr-1" });

    await listAudioDevices();
    expect(invokeMock).toHaveBeenLastCalledWith("list_audio_devices");

    const model = { key: "", label: "Private", path: "my.gguf", backend: "parakeet" as const };
    await pickSpeechModelFile();
    expect(invokeMock).toHaveBeenLastCalledWith("pick_speech_model_file");
    await inspectCustomSpeechModel(model.path);
    expect(invokeMock).toHaveBeenLastCalledWith("inspect_custom_speech_model", { path: model.path });
    await listCustomSpeechModels();
    expect(invokeMock).toHaveBeenLastCalledWith("list_custom_speech_models");
    await discoverSpeechModels(null, true);
    expect(invokeMock).toHaveBeenLastCalledWith("discover_speech_models", { folder: null, unseenOnly: true });
    await listHubSpeechModels("test/models", "asr", true);
    expect(invokeMock).toHaveBeenLastCalledWith("list_hub_speech_models", { repository: "test/models", subfolder: "asr", consent: true });
    const file = { repository: "test/models", revision: "c".repeat(40), filename: "asr/file.gguf", sha256: "a".repeat(64), sizeBytes: 42 };
    await downloadHubSpeechModel(file, true);
    expect(invokeMock).toHaveBeenLastCalledWith("download_hub_speech_model", { file, consent: true });
    await cancelHubSpeechDownload();
    expect(invokeMock).toHaveBeenLastCalledWith("cancel_hub_speech_download");
    await dismissSpeechModels(["my.gguf"]);
    expect(invokeMock).toHaveBeenLastCalledWith("dismiss_speech_models", { paths: ["my.gguf"] });
    await registerCustomSpeechModel(model);
    expect(invokeMock).toHaveBeenLastCalledWith("register_custom_speech_model", { model });
    await forgetCustomSpeechModel("custom-test");
    expect(invokeMock).toHaveBeenLastCalledWith("forget_custom_speech_model", { key: "custom-test" });
    await listSpeechModels();
    expect(invokeMock).toHaveBeenLastCalledWith("list_speech_models");
    await speechEndpointChoices();
    expect(invokeMock).toHaveBeenLastCalledWith("speech_endpoint_choices");
    await listSpeechServerModels("localai");
    expect(invokeMock).toHaveBeenLastCalledWith("list_speech_server_models", { id: "localai" });

    await getRuntimeStatus();
    expect(invokeMock).toHaveBeenLastCalledWith("get_runtime_status");

    await listUploadJobs();
    expect(invokeMock).toHaveBeenLastCalledWith("list_upload_jobs");

    await enqueueUploadFiles([{ fileName: "a.wav", fileSizeBytes: 123, filePath: "/a.wav" }], "parakeet");
    expect(invokeMock).toHaveBeenLastCalledWith("enqueue_upload_files", {
      files: [{ fileName: "a.wav", fileSizeBytes: 123, filePath: "/a.wav" }],
      modelId: "parakeet",
    });

    await probeUploadFile("/tmp/a.wav");
    expect(invokeMock).toHaveBeenLastCalledWith("probe_upload_file", { filePath: "/tmp/a.wav" });

    const files = ["b.wav", "a.wav"].map((fileName) => ({ fileName, fileSizeBytes: 42 }));
    const options = {
      relation: "custom" as const,
      customInstructions: "Use interview format.",
      customCombine: true,
      profileId: "email",
      decodeOnHost: true,
    };
    await enqueueUploadFiles(files, "parakeet", options);
    expect(invokeMock).toHaveBeenLastCalledWith("enqueue_upload_files", { files, modelId: "parakeet", options });

    await removeUploadJob("up-1");
    expect(invokeMock).toHaveBeenLastCalledWith("remove_upload_job", { id: "up-1" });

    await stageRestore("/tmp/a.owbackup");
    expect(invokeMock).toHaveBeenLastCalledWith("stage_restore", { path: "/tmp/a.owbackup" });

    await stageBackupRestore("/tmp/a.owbackup");
    expect(invokeMock).toHaveBeenLastCalledWith("stage_backup_restore", { path: "/tmp/a.owbackup" });

    await importOpenWhisperData("/tmp/old");
    expect(invokeMock).toHaveBeenLastCalledWith("import_openwhisper_data", { sourcePath: "/tmp/old" });
    await inspectOpenWhisperImport("/tmp/source");
    expect(invokeMock).toHaveBeenLastCalledWith("inspect_openwhisper_import", { sourcePath: "/tmp/source" });
    await importOpenWhisperData("/tmp/source", { meetings: "/tmp/my meetings" });
    expect(invokeMock).toHaveBeenLastCalledWith("import_openwhisper_data", {
      sourcePath: "/tmp/source", folders: { meetings: "/tmp/my meetings" },
    });

    await checkForUpdates();
    expect(invokeMock).toHaveBeenLastCalledWith("check_for_updates");
    await appUpdateProgress();
    expect(invokeMock).toHaveBeenLastCalledWith("app_update_progress");
    await updateReleasePage(false);
    expect(invokeMock).toHaveBeenLastCalledWith("update_release_page", { open: false });
    await cancelAppUpdate("attempt-id");
    expect(invokeMock).toHaveBeenLastCalledWith("cancel_app_update", { transactionId: "attempt-id" });

    await getRemoteStatus();
    expect(invokeMock).toHaveBeenLastCalledWith("get_remote_status");

    await testMeetingConnection();
    expect(invokeMock).toHaveBeenLastCalledWith("test_meeting_connection");

    await scanRemoteHosts(true);
    expect(invokeMock).toHaveBeenLastCalledWith("scan_remote_hosts", { sweep: true });

    await getDiagnosticsSummary();
    expect(invokeMock).toHaveBeenLastCalledWith("get_diagnostics");
  });

  it("invokes all Phase 7 keyring, component, audio playback, consent, and server commands", async () => {
    await listApiKeyStatus();
    expect(invokeMock).toHaveBeenLastCalledWith("list_api_key_status");

    await setApiKey("openai", "sk-test");
    expect(invokeMock).toHaveBeenLastCalledWith("set_api_key", {
      provider: "openai",
      apiKey: "sk-test",
    });

    await deleteApiKey("openai");
    expect(invokeMock).toHaveBeenLastCalledWith("delete_api_key", { provider: "openai" });

    await verifyApiKey("openai", "https://api.openai.com/v1");
    expect(invokeMock).toHaveBeenLastCalledWith("verify_api_key", {
      provider: "openai",
      baseUrl: "https://api.openai.com/v1",
    });

    await listComponents();
    expect(invokeMock).toHaveBeenLastCalledWith("list_components");

    await downloadComponent("parakeet-tdt-0.6b-v2", true);
    expect(invokeMock).toHaveBeenLastCalledWith("download_component", {
      componentId: "parakeet-tdt-0.6b-v2",
      hfConsentAccepted: true,
    });

    await removeComponent("parakeet-tdt-0.6b-v2");
    expect(invokeMock).toHaveBeenLastCalledWith("remove_component", {
      componentId: "parakeet-tdt-0.6b-v2",
    });

    await adoptExistingModels("/models");
    expect(invokeMock).toHaveBeenLastCalledWith("adopt_existing_models", { sourceDir: "/models" });

    await dismissGpuCrashOffer(true);
    expect(invokeMock).toHaveBeenLastCalledWith("dismiss_gpu_crash_offer", { switchToCpu: true });

    await audioPlaybackPlay("rec/a.wav", 1500);
    expect(invokeMock).toHaveBeenLastCalledWith("audio_playback_play", {
      path: "rec/a.wav",
      startMs: 1500,
    });

    await audioPlaybackPause();
    expect(invokeMock).toHaveBeenLastCalledWith("audio_playback_pause");

    await audioPlaybackSeek(3200);
    expect(invokeMock).toHaveBeenLastCalledWith("audio_playback_seek", { positionMs: 3200 });

    await audioPlaybackStop();
    expect(invokeMock).toHaveBeenLastCalledWith("audio_playback_stop");

    await audioPlaybackState();
    expect(invokeMock).toHaveBeenLastCalledWith("audio_playback_state");

    await respondConsent("req-1", true);
    expect(invokeMock).toHaveBeenLastCalledWith("respond_consent", {
      requestId: "req-1",
      approved: true,
    });

    await getServerStatuses();
    expect(invokeMock).toHaveBeenLastCalledWith("get_server_statuses");

    await setServerEnabled("mcp_server", true);
    expect(invokeMock).toHaveBeenLastCalledWith("set_server_enabled", {
      server: "mcp_server",
      enabled: true,
    });

    await openMeetingDashboard("mtg-1");
    expect(invokeMock).toHaveBeenLastCalledWith("open_meeting_dashboard", {
      meetingId: "mtg-1",
      launchBrowser: true,
    });
    await openMeetingDashboard("mtg-1", false);
    expect(invokeMock).toHaveBeenLastCalledWith("open_meeting_dashboard", {
      meetingId: "mtg-1",
      launchBrowser: false,
    });
  });

  it("invokes all Phase 8 commands with exact Tauri v2 command and parameter names", async () => {
    await getAppBreakdownStats();
    expect(invokeMock).toHaveBeenLastCalledWith("get_app_breakdown_stats");

    await getWalkthroughWriting();
    expect(invokeMock).toHaveBeenLastCalledWith("get_walkthrough_writing");
    await cancelWalkthroughWriteup("wt-1", "retry-2");
    expect(invokeMock).toHaveBeenLastCalledWith("cancel_walkthrough_writeup", { id: "wt-1", operation: "retry-2" });
    await generateWalkthroughWriteup("wt-1", "Concise Runbook", "Bullet points", "retry-2");
    expect(invokeMock).toHaveBeenLastCalledWith("generate_walkthrough_writeup", {
      id: "wt-1",
      style: "Concise Runbook",
      customPrompt: "Bullet points",
      operation: "retry-2",
    });

    await requestRemotePair("100.64.0.18:47821", "Devbox", "123456", true);
    expect(invokeMock).toHaveBeenLastCalledWith("request_remote_pair", {
      address: "100.64.0.18:47821",
      hostName: "Devbox",
      pairCode: "123456",
      viaTailscale: true,
    });

    await confirmRemotePair("req-1", true);
    expect(invokeMock).toHaveBeenLastCalledWith("confirm_remote_pair", {
      requestId: "req-1",
      approve: true,
    });

    await forgetRemoteHost();
    expect(invokeMock).toHaveBeenLastCalledWith("forget_remote_host");

    for (const retry of [true, false]) {
      await resolvePairingSave("approval-id", retry);
      expect(invokeMock).toHaveBeenLastCalledWith("resolve_pairing_save", { id: "approval-id", retry });
    }

    await setRemoteHostMode(true);
    expect(invokeMock).toHaveBeenLastCalledWith("set_remote_host_mode", { enabled: true });

    await grantRemoteSession("history", 15, "peer-1");
    expect(invokeMock).toHaveBeenLastCalledWith("grant_remote_session", {
      kind: "history",
      peerId: "peer-1",
      durationMinutes: 15,
    });

    await revokeRemoteSession("mcp");
    expect(invokeMock).toHaveBeenLastCalledWith("revoke_remote_session", { kind: "mcp" });

    await checkRecordShortcut();
    expect(invokeMock).toHaveBeenLastCalledWith("check_record_shortcut");
    await cancelRecordCheck();
    expect(invokeMock).toHaveBeenLastCalledWith("cancel_record_check");
    await actionLibrary();
    expect(invokeMock).toHaveBeenLastCalledWith("action_library");
    const edit = { baseline: null, draft: { id: "", name: "Notes", kind: "program" as const,
      enabled: true, description: "", spoken_names: ["file notes"], hotkey: "Ctrl+F8", shaping: "raw",
      params: { program: "C:/Tools/notes.exe", args: ["--title", "Two words"], timeout_s: 42 } } };
    await saveActionEdit(edit);
    expect(invokeMock).toHaveBeenLastCalledWith("save_action_edit", { edit });
    await tryActionEdit(edit, "test");
    expect(invokeMock).toHaveBeenLastCalledWith("try_action_edit", { edit, sampleText: "test" });
    await setActionEnabled("a", false);
    expect(invokeMock).toHaveBeenLastCalledWith("set_action_enabled", { id: "a", enabled: false });
    await pickActionProgram();
    expect(invokeMock).toHaveBeenLastCalledWith("pick_action_program");

    await listAutomationActions();
    expect(invokeMock).toHaveBeenLastCalledWith("list_automation_actions");

    const actItem = {
      name: "Copy",
      kind: "copy" as const,
      target: "clipboard",
      voiceTrigger: "copy",
      requireConfirmation: false,
      enabled: true,
    };
    await upsertAutomationAction(actItem);
    expect(invokeMock).toHaveBeenLastCalledWith("upsert_automation_action", { item: actItem });

    await deleteAutomationAction("act-1");
    expect(invokeMock).toHaveBeenLastCalledWith("delete_automation_action", { id: "act-1" });

    await getHooks();
    expect(invokeMock).toHaveBeenLastCalledWith("get_hooks");
    await hookNeedsHttps("http://example.org/");
    expect(invokeMock).toHaveBeenLastCalledWith("hook_needs_https", { url: "http://example.org/" });

    const hook = {
      kind: "webhook" as const,
      item: { id: "", name: "Hook", url: "http://127.0.0.1:9000", events: [], enabled: true },
    };
    await saveHook(hook);
    expect(invokeMock).toHaveBeenLastCalledWith("save_hook", { item: hook });

    await deleteHook("webhook", "wh-1");
    expect(invokeMock).toHaveBeenLastCalledWith("delete_hook", { kind: "webhook", id: "wh-1" });

    await webhookSecret("wh-1", true);
    expect(invokeMock).toHaveBeenLastCalledWith("webhook_secret", { id: "wh-1", makeNew: true });

    await startMicTest("mic-1");
    expect(invokeMock).toHaveBeenLastCalledWith("start_mic_test", { deviceId: "mic-1" });

    await stopMicTest();
    expect(invokeMock).toHaveBeenLastCalledWith("stop_mic_test");

    await detectHotkeyConflicts("Ctrl+mouse4", "recordToggleHotkey");
    expect(invokeMock).toHaveBeenLastCalledWith("detect_hotkey_conflicts", {
      hotkey: "Ctrl+mouse4",
      bindingId: "recordToggleHotkey",
    });

    await pickUploadFiles();
    expect(invokeMock).toHaveBeenLastCalledWith("pick_upload_files");

    await testAutomationAction("act-1", "hello");
    expect(invokeMock).toHaveBeenLastCalledWith("test_automation_action", {
      id: "act-1",
      sampleText: "hello",
    });

    await testHook("program", "p-1");
    expect(invokeMock).toHaveBeenLastCalledWith("test_hook", { kind: "program", id: "p-1" });

    await generateRemotePairCode();
    expect(invokeMock).toHaveBeenLastCalledWith("generate_remote_pair_code");

    await respondRemotePairApproval("req-9", true);
    expect(invokeMock).toHaveBeenLastCalledWith("respond_remote_pair_approval", {
      requestId: "req-9",
      approve: true,
    });

    await revokeRemoteClient("client-1");
    expect(invokeMock).toHaveBeenLastCalledWith("revoke_remote_client", {
      clientId: "client-1",
    });

    await listPeerHistory(20);
    expect(invokeMock).toHaveBeenLastCalledWith("list_peer_history", { limit: 20 });

    await transferRemoteRecords(["h1", "h2"], "dictation", true, "peer");
    expect(invokeMock).toHaveBeenLastCalledWith("transfer_remote_records", {
      recordIds: ["h1", "h2"],
      kind: "dictation",
      includeAudio: true,
      scope: "peer",
    });

    await bringBackRemoteDictations("peer");
    expect(invokeMock).toHaveBeenLastCalledWith("bring_back_remote_dictations", { scope: "peer" });
    await checkoutPairedMeeting("peer", "session", false, true);
    expect(invokeMock).toHaveBeenLastCalledWith("checkout_paired_meeting", {
      scope: "peer", id: "session", includeAudio: false, includeScreenshots: true,
    });

    await captureWalkthroughShot("wt-1", { x: 0, y: 0, width: 800, height: 600 });
    expect(invokeMock).toHaveBeenLastCalledWith("capture_walkthrough_shot", {
      id: "wt-1",
      region: { x: 0, y: 0, width: 800, height: 600 },
    });

    await saveWalkthroughShotMarkup("wt-1", "shot-1", "data:image/png;base64,AA", "1 arrow");
    expect(invokeMock).toHaveBeenLastCalledWith("save_walkthrough_shot_markup", {
      id: "wt-1",
      shotId: "shot-1",
      imageDataUrl: "data:image/png;base64,AA",
      annotationSummary: "1 arrow",
    });

    await pauseWalkthrough("wt-1", true);
    expect(invokeMock).toHaveBeenLastCalledWith("pause_walkthrough", { id: "wt-1", paused: true });

    await cancelWalkthrough("wt-1");
    expect(invokeMock).toHaveBeenLastCalledWith("cancel_walkthrough", { id: "wt-1" });

    await deleteWalkthrough("wt-1");
    expect(invokeMock).toHaveBeenLastCalledWith("delete_walkthrough", { id: "wt-1" });

    await exportWalkthrough("wt-1", "pdf", "/tmp/out.pdf");
    expect(invokeMock).toHaveBeenLastCalledWith("export_walkthrough", {
      id: "wt-1",
      format: "pdf",
      outputPath: "/tmp/out.pdf",
    });

    await startMeeting("Standup", true, true);
    expect(invokeMock).toHaveBeenLastCalledWith("start_meeting", {
      title: "Standup",
      withInsights: true,
      captureSystemAudio: true,
    });
    await startMeeting("Notes", false, true, true);
    expect(invokeMock).toHaveBeenLastCalledWith("start_meeting", {
      title: "Notes", withInsights: false, captureSystemAudio: true, externalNotes: true,
    });
    await startMeeting("Demo Planning Sync", false, false, false, false, true);
    expect(invokeMock).toHaveBeenLastCalledWith("start_meeting", {
      title: "Demo Planning Sync", withInsights: false, captureSystemAudio: false, externalNotes: false, demo: true,
    });

    await pauseMeeting("mtg-1");
    expect(invokeMock).toHaveBeenLastCalledWith("pause_meeting", { id: "mtg-1" });

    await resumeMeeting("mtg-1");
    expect(invokeMock).toHaveBeenLastCalledWith("resume_meeting", { id: "mtg-1" });

    await setMeetingInsightsEnabled("mtg-1", true);
    expect(invokeMock).toHaveBeenLastCalledWith("set_meeting_insights_enabled", {
      id: "mtg-1",
      enabled: true,
    });

    await updateMeeting("mtg-1", { title: "New Title" });
    expect(invokeMock).toHaveBeenLastCalledWith("update_meeting", {
      id: "mtg-1",
      patch: { title: "New Title" },
    });
    await updateMeeting("mtg-1", { addLiveNote: "Keep this" });
    expect(invokeMock).toHaveBeenLastCalledWith("update_meeting", {
      id: "mtg-1", patch: { addLiveNote: "Keep this" },
    });
    const readerEdit = { revision: "saved", speakers: [{ name: "Morgan" }],
      lines: [{ id: "a", text: "First", speaker: "Morgan" }, { id: "b", useChannel: true }] };
    await updateMeeting("mtg-1", { readerEdit });
    expect(invokeMock).toHaveBeenLastCalledWith("update_meeting", { id: "mtg-1", patch: { readerEdit } });

    await deleteMeeting("mtg-1");
    expect(invokeMock).toHaveBeenLastCalledWith("delete_meeting", { id: "mtg-1", recordings: false });
    await deleteMeeting("mtg-2", true);
    expect(invokeMock).toHaveBeenLastCalledWith("delete_meeting", { id: "mtg-2", recordings: true });

    await exportMeeting("mtg-1", "zip", "/tmp/mtg.zip");
    expect(invokeMock).toHaveBeenLastCalledWith("export_meeting", {
      id: "mtg-1",
      format: "zip",
      outputPath: "/tmp/mtg.zip",
    });
    await saveReaderDocument("Weekly", "md", "# Notes");
    expect(invokeMock).toHaveBeenLastCalledWith("save_reader_document", {
      title: "Weekly", format: "md", content: "# Notes",
    });

    await generateMeetingReport("mtg-1", "Action items");
    expect(invokeMock).toHaveBeenLastCalledWith("generate_meeting_report", {
      id: "mtg-1",
      prompt: "Action items",
    });

    await rerunMeetingStep("mtg-1", "openai_speakers");
    expect(invokeMock).toHaveBeenLastCalledWith("rerun_meeting_step", {
      id: "mtg-1",
      step: "openai_speakers",
    });

    await askMeetingQuestion("mtg-1", "Who owns the release?");
    expect(invokeMock).toHaveBeenLastCalledWith("ask_meeting_question", {
      id: "mtg-1",
      question: "Who owns the release?",
    });

    await listRecoverableMeetings();
    expect(invokeMock).toHaveBeenLastCalledWith("list_recoverable_meetings");

    await resolveRecoverableMeeting("rec-1", "recover");
    expect(invokeMock).toHaveBeenLastCalledWith("resolve_recoverable_meeting", {
      id: "rec-1",
      action: "recover",
    });

    await listInstalledAgents();
    expect(invokeMock).toHaveBeenLastCalledWith("list_installed_agents");
    await listCleanupProviders();
    expect(invokeMock).toHaveBeenLastCalledWith("list_cleanup_providers");
    await listCleanupModels("openrouter", "newest");
    expect(invokeMock).toHaveBeenLastCalledWith("list_cleanup_models", { provider: "openrouter", sort: "newest" });

    await applyCleanupRunner("installed-agent", "claude-sonnet-4-5", "claude-code", true);
    expect(invokeMock).toHaveBeenLastCalledWith("apply_cleanup_runner", {
      provider: "installed-agent",
      model: "claude-sonnet-4-5",
      agentId: "claude-code",
      consentApproved: true,
    });

    await downloadAndApplyUpdate("https://example.com/app.zip", "abc123", "0.2.0");
    expect(invokeMock).toHaveBeenLastCalledWith("download_and_apply_update", {
      downloadUrl: "https://example.com/app.zip",
      expectedSha256: "abc123",
      targetVersion: "0.2.0",
    });

    await getBackupStatus();
    expect(invokeMock).toHaveBeenLastCalledWith("get_backup_status");
    await setBackupSchedule("weekly", 8, "/tmp/archives");
    expect(invokeMock).toHaveBeenLastCalledWith("set_backup_schedule", {
      frequency: "weekly", retentionCount: 8, destination: "/tmp/archives",
    });
    invokeMock.mockResolvedValueOnce(null);
    await expect(saveBackupArchive(false)).resolves.toBeNull();
    expect(invokeMock).toHaveBeenLastCalledWith("save_backup_archive", { includeRecordings: false });
    await createBackupArchive(true, "/tmp/b.owbackup");
    expect(invokeMock).toHaveBeenLastCalledWith("create_backup", {
      destination: "/tmp/b.owbackup",
      includeAudio: true,
      includeRecordings: true,
    });

    await inspectBackupArchive("/tmp/b.owbackup");
    expect(invokeMock).toHaveBeenLastCalledWith("inspect_backup", { path: "/tmp/b.owbackup" });
  });

  it("sends settings, profile and transform edits under the names the backend registers", async () => {
    const profile = {
      id: "p1",
      name: "Ticket",
      instructions: "Title, then steps.",
      hotkey: "",
      use_learned_rules: true,
      targets: ["Linear"],
    };
    const transform = { id: "t1", name: "Shorter", instruction: "Shorten it.", hotkey: "" };

    await patchCoreSettings({ typesafe_enabled: true });
    expect(invokeMock).toHaveBeenCalledWith("patch_core_settings", {
      patch: { typesafe_enabled: true },
    });
    await saveCleanupProfile(profile);
    expect(invokeMock).toHaveBeenCalledWith("save_cleanup_profile", { profile });
    await saveCleanupProfile(profile, false);
    expect(invokeMock).toHaveBeenCalledWith("save_cleanup_profile", { profile, useForStart: false });
    await saveCleanupProfile(profile, undefined, "");
    expect(invokeMock).toHaveBeenCalledWith("save_cleanup_profile", { profile, expectedHotkey: "" });
    await setBindingHotkey("action", "a", "ctrl+alt+d");
    expect(invokeMock).toHaveBeenLastCalledWith("set_binding_hotkey", {
      kind: "action", id: "a", hotkey: "ctrl+alt+d",
    });
    await selectCleanupProfile("p1");
    expect(invokeMock).toHaveBeenCalledWith("select_cleanup_profile", { id: "p1" });
    await deleteCleanupProfile("p1");
    expect(invokeMock).toHaveBeenCalledWith("delete_cleanup_profile", { id: "p1" });
    await saveTransform(transform);
    expect(invokeMock).toHaveBeenCalledWith("save_transform", { transform });
    await deleteTransform("t1");
    expect(invokeMock).toHaveBeenCalledWith("delete_transform", { id: "t1" });
  });

  it("routes subscribeEvent through Tauri listen() for all backend events and cleans up unlisten", async () => {
    const handlers = new Map<string, (ev: { payload: unknown }) => void>();
    const unlistenSpy = vi.fn();
    listenMock.mockImplementation(async (eventName: string, cb: (ev: { payload: unknown }) => void) => {
      handlers.set(eventName, cb);
      return unlistenSpy;
    });

    const received: unknown[] = [];
    const u1 = await subscribeEvent("openwhisper://navigate", (p) => received.push(["nav", p]));
    const u2 = await subscribeEvent("openwhisper://tray-action", (p) => received.push(["tray", p]));
    const u3 = await subscribeEvent("openwhisper://hotkey-action", (p) => received.push(["hotkey", p]));
    const u4 = await subscribeEvent("openwhisper://settings-updated", (p) => received.push(["settings", p]));
    const u5 = await subscribeEvent("remote:pair_approval_request", (p) => received.push(["pair", p]));

    expect(listenMock).toHaveBeenCalledWith("openwhisper://navigate", expect.any(Function));
    expect(listenMock).toHaveBeenCalledWith("openwhisper://tray-action", expect.any(Function));
    expect(listenMock).toHaveBeenCalledWith("openwhisper://hotkey-action", expect.any(Function));
    expect(listenMock).toHaveBeenCalledWith("openwhisper://settings-updated", expect.any(Function));
    expect(listenMock).toHaveBeenCalledWith("remote:pair_approval_request", expect.any(Function));

    handlers.get("openwhisper://navigate")?.({ payload: { destination: "settings", section: "audio" } });
    handlers.get("openwhisper://tray-action")?.({ payload: { action: "take_screenshot" } });
    handlers.get("openwhisper://hotkey-action")?.({ payload: { action: "walkthrough_capture" } });
    handlers.get("openwhisper://settings-updated")?.({ payload: DEFAULT_SETTINGS });
    handlers.get("remote:pair_approval_request")?.({
      payload: {
        requestId: "r-1",
        clientName: "Laptop",
        clientAddress: "192.168.1.9",
        sasCode: "123456",
        expiresAt: new Date().toISOString(),
      },
    });

    expect(received).toHaveLength(5);
    expect(received[0]).toEqual(["nav", { destination: "settings", section: "audio" }]);
    expect(received[1]).toEqual(["tray", { action: "take_screenshot" }]);
    expect(received[2]).toEqual(["hotkey", { action: "walkthrough_capture" }]);

    u1();
    u2();
    u3();
    u4();
    u5();
    expect(unlistenSpy).toHaveBeenCalledTimes(5);
  });

  it("falls back to browser EventTarget bus when outside Tauri runtime and validates MCP config defaults", async () => {
    Object.defineProperty(globalThis, "window", {
      value: undefined,
      configurable: true,
      writable: true,
    });
    expect(isTauriRuntime()).toBe(false);
    expect(DEFAULT_SETTINGS.mcpPort).toBe(8767);

    const parsedMcp = JSON.parse(buildMcpClientConfigJson(8767, "tok-secret"));
    expect(parsedMcp.mcpServers.openwhisper.url).toBe("http://127.0.0.1:8767/mcp");
    expect(parsedMcp.mcpServers.openwhisper.headers.Authorization).toBe("Bearer tok-secret");
    expect(parsedMcp.mcpServers["openwhisper-stdio"].command).toBe("openwhisper-cli");
    expect(parsedMcp.mcpServers["openwhisper-stdio"].args).toEqual(["--mcp"]);

    let navDest = "";
    const unsub = await subscribeEvent("openwhisper://navigate", (ev) => {
      navDest = ev.destination;
    });
    emitMockEvent("openwhisper://navigate", { destination: "history" });
    expect(navDest).toBe("history");
    unsub();
  });

  it("never silently swallows Tauri invoke errors into fake mock data", async () => {
    invokeMock.mockRejectedValue(new Error("backend IPC failed"));

    await expect(checkForUpdates()).rejects.toThrow("backend IPC failed");
    await expect(getRemoteStatus()).rejects.toThrow("backend IPC failed");
    await expect(getDiagnosticsSummary()).rejects.toThrow("backend IPC failed");
    await expect(createBackupArchive(false)).rejects.toThrow("backend IPC failed");
    await expect(saveBackupArchive(true)).rejects.toThrow("backend IPC failed");
    await expect(inspectBackupArchive("/bad.owbackup")).rejects.toThrow("backend IPC failed");
    await expect(stageRestore("/bad.owbackup")).rejects.toThrow("backend IPC failed");
    await expect(exportWalkthrough("wt-1", "pdf")).rejects.toThrow("backend IPC failed");
    await expect(openWalkthroughDocument("wt-1", 2, "open_pdf")).rejects.toThrow("backend IPC failed");
    await expect(copyWalkthroughScreenshot("wt-1", 1, "s1")).rejects.toThrow("backend IPC failed");
    await expect(getAppBreakdownStats()).rejects.toThrow("backend IPC failed");
    await expect(listAutomationActions()).rejects.toThrow("backend IPC failed");
    await expect(getHooks()).rejects.toThrow("backend IPC failed");
  });
});
