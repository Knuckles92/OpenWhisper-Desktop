import { describe, expect, it } from "vitest";
import {
  DEFAULT_SETTINGS,
  adoptExistingModels,
  annotateHistoryEntry,
  applyCleanupRunner,
  askMeetingQuestion,
  audioPlaybackPause,
  audioPlaybackPlay,
  audioPlaybackSeek,
  audioPlaybackState,
  audioPlaybackStop,
  bringBackRemoteDictations,
  cancelDictation,
  cancelWalkthrough,
  captureWalkthroughShot,
  checkForUpdates,
  confirmRemotePair,
  copyLastRawDictation,
  createBackupArchive,
  deleteApiKey,
  deleteAppStyle,
  deleteAutomationAction,
  deleteCleanupRule,
  deleteDictionaryEntry,
  setDictionaryStarred,
  deleteHistoryEntry,
  deleteMeeting,
  deleteSnippetEntry,
  deleteWalkthrough,
  deleteHook,
  detectHotkeyConflicts,
  dismissGpuCrashOffer,
  downloadAndApplyUpdate,
  downloadComponent,
  emitMockEvent,
  enqueueUploadFiles,
  exportMeeting,
  exportWalkthrough,
  forgetRemoteHost,
  generateMeetingReport,
  generateRemotePairCode,
  generateWalkthroughWriteup,
  getAppBreakdownStats,
  getAppInfo,
  getDiagnosticsSummary,
  getDictationState,
  getHistoryEntry,
  getMeetingDetail,
  getRemoteStatus,
  getRuntimeStatus,
  getServerStatuses,
  getSettings,
  getStatsSummary,
  getWalkthroughDetail,
  grantRemoteSession,
  hideWindow,
  inspectBackupArchive,
  isTauriRuntime,
  listApiKeyStatus,
  listAppStyles,
  listAudioDevices,
  listAutomationActions,
  listCleanupRules,
  listComponents,
  listDictionary,
  listInstalledAgents,
  listMeetings,
  listPeerHistory,
  listRecoverableMeetings,
  listSnippets,
  listSpeechModels,
  listUploadJobs,
  listWalkthroughs,
  openMeetingDashboard,
  onDashboardAccessChanged,
  pauseMeeting,
  pauseWalkthrough,
  pickUploadFiles,
  queryHistory,
  removeComponent,
  removeUploadJob,
  requestRemotePair,
  rerunMeetingStep,
  resetSettings,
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
  serializeHistoryEntries,
  setApiKey,
  setMeetingInsightsEnabled,
  setRemoteHostMode,
  setServerEnabled,
  showWindow,
  stageBackupRestore,
  startDictation,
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
  upsertAppStyle,
  upsertAutomationAction,
  upsertCleanupRule,
  upsertDictionaryEntry,
  upsertSnippetEntry,
  saveHook,
  verifyApiKey,
  type AudioLevelEvent,
  type AudioPlaybackEvent,
  type ConsentRequestEvent,
  type DownloadProgressEvent,
  type GpuCrashOfferEvent,
  type MeetingRecoverableEvent,
  type MeetingUpdatedEvent,
  type NavigateEvent,
  type RecordingOverlayLook,
  type RemotePairApprovalRequestEvent,
  type RemoteStatusInfo,
  type TrayActionEvent,
  type UploadProgressEvent,
} from "../lib/ipc";
import { OVERLAY_LOOKS, normalizeOverlayLook } from "../overlays";
import { normalizeRemoteApprovalEvent } from "../components/RemotePairModal";

describe("ipc.ts browser/mock round-trips", () => {
  it("restores the previous cleanup preset when removing a custom prompt", async () => {
    const original = await getSettings();
    try {
      await updateSettings({ cleanupLevel: "high" });
      const custom = await updateSettings({ cleanupCustomPrompt: "  Keep names.  " });
      expect(custom.cleanupLevel).toBe("custom");
      expect(custom.cleanupCustomPrompt).toBe("Keep names.");
      expect(custom.cleanupPreset).toBe("high");
      expect((await updateSettings({ cleanupCustomPrompt: "" })).cleanupLevel).toBe("high");
      await updateSettings({ cleanupCustomPrompt: "Keep names." });
      expect((await updateSettings({ cleanupLevel: "light" })).cleanupCustomPrompt).toBe("");
    } finally {
      await updateSettings({ cleanupLevel: original.cleanupPreset, cleanupCustomPrompt: original.cleanupCustomPrompt });
    }
  });

  it("detects non-Tauri test runtime and returns app info", async () => {
    expect(isTauriRuntime()).toBe(false);
    const info = await getAppInfo();
    expect(info.name).toBe("RustyWhisper");
    expect(info.version).toBeTruthy();
  });

  it("round-trips settings update, meeting LLM fields, and reset", async () => {
    const initial = await getSettings();
    expect(initial.selectedBackend).toBeDefined();
    expect(initial.meetingLlmProvider).toBeTruthy();
    expect(initial.meetingLlmModel).toBeTruthy();

    const updated = await updateSettings({
      autoPaste: false,
      cleanupLevel: "high",
      previewFontSizePt: 22,
      meetingLlmProvider: "openai",
      meetingLlmModel: "gpt-4o-mini",
    });
    expect(updated.autoPaste).toBe(false);
    expect(updated.cleanupLevel).toBe("high");
    expect(updated.previewFontSizePt).toBe(22);
    expect(updated.meetingLlmProvider).toBe("openai");
    expect(updated.meetingLlmModel).toBe("gpt-4o-mini");

    const fresh = await resetSettings();
    expect(fresh.autoPaste).toBe(DEFAULT_SETTINGS.autoPaste);
    expect(fresh.cleanupLevel).toBe(DEFAULT_SETTINGS.cleanupLevel);
    expect(fresh.meetingLlmProvider).toBe(DEFAULT_SETTINGS.meetingLlmProvider);
  });

  it("runs dictation lifecycle and dispatches typed live events", async () => {
    const states: string[] = [];
    const historyActions: string[] = [];
    const unState = await subscribeEvent("dictation:state", (ev) => states.push(ev.state));
    const unHist = await subscribeEvent("history:changed", (ev) =>
      historyActions.push(ev.action)
    );

    expect(await getDictationState()).toBe("idle");
    expect(await startDictation()).toBe("recording");
    expect(await cancelDictation()).toBe("idle");

    await startDictation();
    const stopped = await stopDictation();
    expect(stopped.state).toBe("idle");
    expect(stopped.entry).toBeDefined();

    expect(states).toEqual(["recording", "idle", "recording", "idle"]);
    expect(historyActions).toContain("created");

    unState();
    unHist();
  });

  it("supports custom subscribeEvent / emitMockEvent and clean unlisten", async () => {
    const received: number[] = [];
    const unlisten = await subscribeEvent("audio:level", ({ level }) => {
      received.push(level);
    });
    emitMockEvent("audio:level", { level: 0.42, source: "mic" });
    emitMockEvent("audio:level", { level: 0.77, source: "mic" });
    unlisten();
    emitMockEvent("audio:level", { level: 0.99, source: "mic" });

    expect(received).toEqual([0.42, 0.77]);
  });

  it("supports history CRUD, annotations, scratchpad save, and all 6 export formats", async () => {
    const saved = await saveScratchpadToHistory(
      "Drafting RustyWhisper unit tests for CSV, SRT, and VTT export.",
      "Scratchpad Test Note"
    );
    const updated = await updateHistoryEntry(saved.id, {
      title: "Updated Scratchpad Note",
      tags: ["test", "export"],
      starred: true,
      annotations: "Verified annotation round-trip",
    });
    expect(updated?.title).toBe("Updated Scratchpad Note");
    expect(updated?.annotations).toBe("Verified annotation round-trip");
    expect(updated?.starred).toBe(true);

    const found = await queryHistory({ search: "Updated Scratchpad", starredOnly: true });
    expect(found.some((e) => e.id === saved.id)).toBe(true);

    const entry = found.find((e) => e.id === saved.id)!;
    const txt = serializeHistoryEntries([entry], "txt");
    expect(txt.content).toContain("CSV, SRT, and VTT");
    const md = serializeHistoryEntries([entry], "md");
    expect(md.content).toContain("# Updated Scratchpad Note");
    expect(md.content).toContain("Verified annotation round-trip");
    const json = serializeHistoryEntries([entry], "json");
    expect(JSON.parse(json.content).id).toBe(saved.id);
    const csv = serializeHistoryEntries([entry], "csv");
    expect(csv.content.split("\n")[0]).toContain("annotations");
    expect(csv.content).toContain('"Drafting RustyWhisper unit tests for CSV, SRT, and VTT export."');
    const srt = serializeHistoryEntries([entry], "srt");
    expect(srt.content).toContain("00:00:00,000 -->");
    const vtt = serializeHistoryEntries([entry], "vtt");
    expect(vtt.content.startsWith("WEBVTT")).toBe(true);
    expect(vtt.content).toContain("00:00:00.000 -->");

    expect(await deleteHistoryEntry(saved.id)).toBe(true);
    expect(await deleteHistoryEntry(saved.id)).toBe(false);
  });

  it("round-trips stats, zero-fake-baseline app breakdown, mic test, hotkey conflicts, and uploads", async () => {
    const [stats, breakdown, devices, models, runtime] = await Promise.all([
      getStatsSummary(),
      getAppBreakdownStats(),
      listAudioDevices(),
      listSpeechModels(),
      getRuntimeStatus(),
    ]);
    expect(stats.totalWords).toBeGreaterThan(0);
    expect(stats.averageWpm).toBeGreaterThan(0);
    expect(breakdown.length).toBeGreaterThan(0);
    // Ensure fake hardcoded baseline (6840 VS Code words) is gone
    const vsCodeRow = breakdown.find((b) => b.appName === "VS Code");
    expect(vsCodeRow?.words ?? 0).toBeLessThan(1000);
    expect(devices.length).toBeGreaterThan(0);
    expect(models.length).toBeGreaterThan(0);
    expect(runtime.ready).toBe(true);

    const micStart = await startMicTest(devices[0].id);
    expect(micStart.active).toBe(true);
    expect(micStart.deviceName).toBe(devices[0].name);
    expect((await stopMicTest()).stopped).toBe(true);

    const reservedCheck = await detectHotkeyConflicts("Ctrl+C", "recordToggleHotkey");
    expect(reservedCheck.valid).toBe(false);
    expect(reservedCheck.conflicts.some((c) => c.severity === "error")).toBe(true);

    const mouseCheck = await detectHotkeyConflicts("mouse4", "recordToggleHotkey");
    expect(mouseCheck.valid).toBe(true);
    expect(mouseCheck.conflicts.some((c) => c.severity === "warning")).toBe(true);

    const picked = await pickUploadFiles();
    expect(Array.isArray(picked)).toBe(true);

    const uploadEvents: UploadProgressEvent[] = [];
    const unUpload = await subscribeEvent("upload:progress", (ev) => uploadEvents.push(ev));
    emitMockEvent("upload:progress", {
      jobId: "upl-test",
      status: "completed",
      progress: 100,
      transcript: "Real transcript",
    });
    expect(uploadEvents).toHaveLength(1);
    expect(uploadEvents[0].transcript).toBe("Real transcript");
    unUpload();
  });

  it("gates the sample transcript behind Developer mode and skips audio on End", async () => {
    const { developerMode } = await getSettings();
    const load = () => startMeeting("", false, false, false, false, true);
    try {
      await updateSettings({ developerMode: false });
      await expect(load()).rejects.toThrow("Developer mode");
      await updateSettings({ developerMode: true });
      const demo = await load();
      expect(demo).toMatchObject({
        title: "Demo Planning Sync", speakerCount: 3, durationSec: 376, hasAudio: false,
      });
      expect(demo.segments).toHaveLength(25);
      const saved = await stopMeeting(demo.id);
      expect(saved?.finalization?.steps[0].status).toBe("skipped");
      expect(saved?.summaryMarkdown).toContain("FastAPI");
    } finally {
      await updateSettings({ developerMode });
    }
  });

  it("round-trips meetings lifecycle, export, reports, reruns, Q&A, recovery, walkthroughs, and uploads", async () => {
    const mtg = await startMeeting("Vitest Sync", true, false);
    expect(mtg.status).toBe("live");
    expect(mtg.hasInsights).toBe(true);

    const paused = await pauseMeeting(mtg.id);
    expect(paused?.status).toBe("paused");
    const resumed = await resumeMeeting(mtg.id);
    expect(resumed?.status).toBe("live");

    const insightsOff = await setMeetingInsightsEnabled(mtg.id, false);
    expect(insightsOff.enabled).toBe(false);
    const insightsOn = await setMeetingInsightsEnabled(mtg.id, true);
    expect(insightsOn.enabled).toBe(true);

    const renamed = await updateMeeting(mtg.id, {
      title: "Vitest Sync (Renamed)",
      renameSpeaker: { from: "You", to: "Host" },
    });
    expect(renamed?.title).toBe("Vitest Sync (Renamed)");
    expect(renamed?.segments[0]?.speaker).toBe("Host");

    await updateMeeting(mtg.id, { meetingBrief: "Review goals" });
    for (const note of ["First", "Second", "Third"]) {
      await updateMeeting(mtg.id, { addLiveNote: note });
    }
    const stoppedMtg = await stopMeeting(mtg.id);
    expect(stoppedMtg?.status).toBe("completed");
    const captured = stoppedMtg?.capturedNotesMarkdown;
    expect(captured).toMatch(/Review goals.*First.*Second.*Third/s);
    await expect(updateMeeting(mtg.id, { addLiveNote: "Late" })).rejects.toThrow();
    for (const notes of ["My notes", "Revised"]) {
      const updated = await updateMeeting(mtg.id, { notes });
      expect(updated?.summaryMarkdown).toBe(stoppedMtg?.summaryMarkdown);
      expect(updated?.notesMarkdown).toBe(notes);
      expect(updated?.capturedNotesMarkdown).toBe(captured);
    }
    expect((await getMeetingDetail(mtg.id))?.id).toBe(mtg.id);
    expect((await listMeetings()).some((m) => m.id === mtg.id)).toBe(true);

    const mdExport = await exportMeeting(mtg.id, "md");
    expect(mdExport.meetingId).toBe(mtg.id);
    expect(mdExport.content).toContain("Vitest Sync (Renamed)");
    expect(mdExport.content).toContain("Revised");
    expect(mdExport.content).toContain("Second");
    const zipExport = await exportMeeting(mtg.id, "zip");
    expect(zipExport.content).toBeNull();
    expect(zipExport.outputPath).toContain(".zip");

    const report = await generateMeetingReport(mtg.id, "Summarize key decisions");
    expect(report.markdown).toContain("Summarize key decisions");

    const speakerPass = await rerunMeetingStep(mtg.id, "openai_speakers");
    expect(speakerPass.ok).toBe(true);

    const answer = await askMeetingQuestion(mtg.id, "What was discussed?");
    expect(answer.answer).toBeTruthy();

    expect(await deleteMeeting(mtg.id)).toBe(true);

    const recoverableEvents: MeetingRecoverableEvent[] = [];
    const unRec = await subscribeEvent("meeting:recoverable", (ev) => recoverableEvents.push(ev));
    emitMockEvent("meeting:recoverable", {
      count: 1,
      meetings: [
        {
          id: "rec-1",
          title: "Interrupted Sync",
          startedAt: new Date().toISOString(),
          spoolPath: "/tmp/rec-1.wav",
          audioBytes: 128_000,
        },
      ],
    });
    expect(recoverableEvents).toHaveLength(1);
    expect(Array.isArray(await listRecoverableMeetings())).toBe(true);
    const disc = await resolveRecoverableMeeting("rec-missing", "discard");
    expect(disc.ok).toBe(true);
    unRec();

    // Walkthroughs: capture, markup, pause, writeup, export outcome, delete
    const wt = await startWalkthrough("Test Guide");
    expect(wt.status).toBe("capturing");
    const withShot = await captureWalkthroughShot(wt.id);
    expect(withShot.shots.length).toBeGreaterThanOrEqual(2);
    const shotId = withShot.shots[withShot.shots.length - 1].id;
    const markedUp = await saveWalkthroughShotMarkup(
      wt.id,
      shotId,
      "data:image/png;base64,AAAA",
      "1 arrow"
    );
    expect(markedUp.shots.find((s) => s.id === shotId)?.annotationSummary).toBe("1 arrow");
    const wtPaused = await pauseWalkthrough(wt.id, true);
    expect(wtPaused?.status).toBe("paused");
    const doneWt = await stopWalkthrough(wt.id);
    expect(doneWt?.status).toBe("ready");
    const versioned = await generateWalkthroughWriteup(
      wt.id,
      "Concise Runbook",
      "Keep steps crisp"
    );
    expect(versioned?.writeupVersions?.length).toBeGreaterThanOrEqual(2);
    expect(versioned?.writeupMarkdown).toContain("Keep steps crisp");

    const mdWtExport = await exportWalkthrough(wt.id, "markdown");
    expect(mdWtExport.format).toBe("md");
    expect(mdWtExport.content).toBeTruthy();
    const pdfWtExport = await exportWalkthrough(wt.id, "pdf");
    expect(pdfWtExport.format).toBe("pdf");
    expect(pdfWtExport.content).toBeNull();
    expect(pdfWtExport.outputPath).toContain(".pdf");
    expect(pdfWtExport.bytesWritten).toBeGreaterThan(0);

    expect((await getWalkthroughDetail(wt.id))?.id).toBe(wt.id);
    expect((await listWalkthroughs()).some((w) => w.id === wt.id)).toBe(true);
    expect(await deleteWalkthrough(wt.id)).toBe(true);

    const wtCancel = await startWalkthrough("Temp Guide");
    expect(await cancelWalkthrough(wtCancel.id)).toBe(true);

    // Personalize CRUD + staged installed-agent consent
    const agents = await listInstalledAgents();
    expect(agents.length).toBeGreaterThan(0);
    const availableAgent = agents.find((a) => a.available)!;
    const needsConsent = await applyCleanupRunner(
      "installed-agent",
      availableAgent.models[0],
      availableAgent.id,
      false
    );
    expect(needsConsent.applied).toBe(false);
    expect(needsConsent.requiresConsent).toBe(true);
    expect(needsConsent.destinationLabel).toContain(availableAgent.name);

    const approvedAgent = await applyCleanupRunner(
      "installed-agent",
      availableAgent.models[0],
      availableAgent.id,
      true
    );
    expect(approvedAgent.applied).toBe(true);
    expect(approvedAgent.requiresConsent).toBe(false);
    expect(approvedAgent.settings.cleanupInstalledAgentId).toBe(availableAgent.id);
    expect(approvedAgent.settings.cleanupModelMemory[availableAgent.id]).toBe(availableAgent.models[0]);
    const builtin = await applyCleanupRunner("openrouter", "custom-model", null, false);
    expect(builtin.settings.cleanupEndpointProvider).toBe("openrouter");
    expect(builtin.settings.cleanupInstalledAgentId).toBeNull();
    expect(builtin.settings.cleanupModelMemory[availableAgent.id]).toBe(availableAgent.models[0]);
    expect(builtin.settings.cleanupModelMemory.openrouter).toBe("custom-model");
    await resetSettings();

    const dict = await upsertDictionaryEntry({
      phrase: "vitest",
      replacement: "Vitest",
      caseSensitive: false,
    });
    expect((await listDictionary()).some((d) => d.id === dict.id)).toBe(true);
    await setDictionaryStarred(dict.id, true);
    expect((await listDictionary()).find((d) => d.id === dict.id)?.starred).toBe(true);
    expect(await deleteDictionaryEntry(dict.id)).toBe(true);

    const snip = await upsertSnippetEntry({
      trigger: "sig",
      expansion: "**Best regards**",
      formatted: true,
      category: "Email",
      enabled: true,
    });
    expect((await listSnippets()).find((s) => s.id === snip.id)?.formatted).toBe(true);
    expect(await deleteSnippetEntry(snip.id)).toBe(true);

    const style = await upsertAppStyle({
      appName: "TestApp",
      category: "docs",
      tone: "concise",
      customInstruction: "Keep brief",
      enabled: true,
    });
    expect((await listAppStyles()).some((s) => s.id === style.id)).toBe(true);
    expect(await deleteAppStyle(style.id)).toBe(true);

    const rule = await upsertCleanupRule({
      name: "Test Rule",
      instruction: "Format bullets",
      source: "user",
      enabled: true,
    });
    expect((await listCleanupRules()).some((r) => r.id === rule.id)).toBe(true);
    expect(await deleteCleanupRule(rule.id)).toBe(true);

    const createdJobs = await enqueueUploadFiles(
      [{ fileName: "clip.wav", fileSizeBytes: 512_000, filePath: "/tmp/clip.wav" }],
      "parakeet-tdt-0.6b-v2"
    );
    expect(createdJobs).toHaveLength(1);
    expect((await listUploadJobs()).some((j) => j.id === createdJobs[0].id)).toBe(true);
    expect(await removeUploadJob(createdJobs[0].id)).toBe(true);
  });

  it("round-trips Automation Actions/Webhooks CRUD + tests, Remote Engine pairing/host/grants/transfers, Backups, Diagnostics, and Updates", async () => {
    // Actions & Webhooks CRUD + test
    const act = await upsertAutomationAction({
      name: "Notify Slack",
      kind: "webhook",
      target: "http://127.0.0.1:9999/hook",
      voiceTrigger: "notify slack",
      requireConfirmation: true,
      enabled: true,
    });
    expect((await listAutomationActions()).some((a) => a.id === act.id)).toBe(true);
    const actTest = await testAutomationAction(act.id, "hello world");
    expect(actTest.ok).toBe(true);
    expect(actTest.canceled).toBe(false);
    expect(await deleteAutomationAction(act.id)).toBe(true);

    const saved = await saveHook({
      kind: "webhook",
      item: { id: "", name: "Test", url: "http://127.0.0.1:9999", events: [], enabled: true },
    });
    const wh = saved.webhooks.find((h) => h.name === "Test")!;
    expect((await testHook("webhook", wh.id)).recent[wh.id][0].ok).toBe(true);
    expect((await deleteHook("webhook", wh.id)).webhooks.some((h) => h.id === wh.id)).toBe(false);

    // Remote Engine
    const statusEvents: RemoteStatusInfo[] = [];
    const approvalEvents: RemotePairApprovalRequestEvent[] = [];
    const unRemStatus = await subscribeEvent("remote:status_changed", (st) =>
      statusEvents.push(st)
    );
    const unRemApproval = await subscribeEvent("remote:pair_approval_request", (req) =>
      approvalEvents.push(req)
    );

    const hosts = await scanRemoteHosts(false);
    expect(hosts.length).toBeGreaterThan(0);

    const challenge = await requestRemotePair("192.168.1.42:47821", "Studio-GPU", undefined, false);
    expect(challenge.requestId).toBeTruthy();
    expect(challenge.status).toBe("awaiting_sas");
    expect(challenge.sasCode).toMatch(/^\d{3} \d{3}$/);

    // Cancel-on-close semantics
    const canceled = await confirmRemotePair(challenge.requestId, false);
    expect(canceled.connected).toBe(false);

    // Approve SAS
    const challenge2 = await requestRemotePair("192.168.1.42:47821", "Studio-GPU", undefined, false);
    const paired = await confirmRemotePair(challenge2.requestId, true);
    expect(paired.connected).toBe(true);
    expect(paired.pairedHostName).toBe("Studio-GPU");

    // 15-min read-only grants + peer history + manual transfer & bring-back
    const grantedHist = await grantRemoteSession("history", 15);
    expect(grantedHist.historyGrant.active).toBe(true);
    expect(grantedHist.historyGrant.readOnly).toBe(true);
    const peerItems = await listPeerHistory(10);
    expect(peerItems.length).toBeGreaterThan(0);
    const revokedHist = await revokeRemoteSession("history");
    expect(revokedHist.historyGrant.active).toBe(false);

    const grantedMcp = await grantRemoteSession("mcp", 15);
    expect(grantedMcp.mcpGrant.active).toBe(true);
    expect(grantedMcp.mcpGrant.port).toBe(8768);
    await revokeRemoteSession("mcp");

    const txRes = await transferRemoteRecords(["hist-101"], "dictation", false, "demo");
    expect(txRes.transferred).toBe(1);
    expect(txRes.busy).toBe(false);

    const backRes = await bringBackRemoteDictations("demo");
    expect(backRes.returned).toBeGreaterThanOrEqual(0);

    // Host mode + 6-digit code + approval + client revoke
    const hostOn = await setRemoteHostMode(true);
    expect(hostOn.hostModeEnabled).toBe(true);
    const pairCode = await generateRemotePairCode();
    expect(pairCode.code).toMatch(/^\d{3} \d{3}$/);
    emitMockEvent("remote:pair_approval_request", {
      requestId: "req-host-1",
      clientName: "Phone",
      clientAddress: "192.168.1.99",
      sasCode: "111 222",
      expiresAt: new Date(Date.now() + 60_000).toISOString(),
    });
    expect(approvalEvents).toHaveLength(1);
    await respondRemotePairApproval("req-host-1", false);
    if (hostOn.connectedClients[0]) {
      const afterRevoke = await revokeRemoteClient(hostOn.connectedClients[0].id);
      expect(afterRevoke.connectedClients).toHaveLength(0);
    }
    const hostOff = await setRemoteHostMode(false);
    expect(hostOff.hostModeEnabled).toBe(false);

    const forgotten = await forgetRemoteHost();
    expect(forgotten.pairedHostName).toBeNull();
    expect((await getRemoteStatus()).connected).toBe(false);
    expect(statusEvents.length).toBeGreaterThan(0);
    unRemStatus();
    unRemApproval();

    // Backups & aligned Diagnostics & Updates
    const backup = await createBackupArchive(false);
    expect(backup.format).toBe("owbackup");
    expect(backup.filePath).toContain(backup.fileName);
    expect(backup.checksumValid).toBe(true);

    const legacy = await inspectBackupArchive("/tmp/old-profile.fvbackup");
    expect(legacy.format).toBe("fvbackup");
    expect(legacy.filePath).toBe("/tmp/old-profile.fvbackup");
    expect(legacy.fileName).toBe("old-profile.fvbackup");
    const staged = await stageBackupRestore(legacy.filePath);
    expect(staged.staged).toBe(true);

    const diag = await getDiagnosticsSummary();
    expect(diag.databaseOpen).toBe(true);
    expect(diag.schemaVersion).toBeGreaterThan(0);
    expect(diag.credentialBackend).toBeTruthy();
    expect(Array.isArray(diag.installedComponents)).toBe(true);
    expect(Array.isArray(diag.bootstrapWarnings)).toBe(true);

    const updates = await checkForUpdates();
    expect(updates.currentVersion).toBeTruthy();
    expect(typeof updates.sourceConfigured).toBe("boolean");
    expect(Array.isArray(updates.stagedComponents)).toBe(true);

    const applyRes = await downloadAndApplyUpdate(
      "https://releases.openwhisper.local/OpenWhisper-0.2.0.zip",
      "deadbeef",
      "0.2.0"
    );
    expect(applyRes.started).toBe(true);
    expect(applyRes.transactionId).toBeTruthy();
  });

  it("round-trips OS Credential Manager API key status, set, verify, and delete without leaking into AppSettings", async () => {
    const initial = await listApiKeyStatus();
    const providers = initial.map((k) => k.provider);
    expect(providers).toEqual(
      expect.arrayContaining(["openai", "openrouter", "anthropic", "google", "groq", "typesafe"])
    );

    const beforeVerify = await verifyApiKey("openai");
    expect(beforeVerify.valid).toBe(false);

    const secret = "sk-test-openwhisper-1234567890";
    const saved = await setApiKey("openai", secret);
    expect(saved.ok).toBe(true);

    // Ensure secret never appears in AppSettings
    const settingsJson = JSON.stringify(await getSettings());
    expect(settingsJson).not.toContain(secret);

    const afterSave = await listApiKeyStatus();
    const openaiStatus = afterSave.find((k) => k.provider === "openai");
    expect(openaiStatus?.configured).toBe(true);
    expect(openaiStatus?.source).toBe("keyring");

    const verified = await verifyApiKey("openai", "https://api.openai.com/v1");
    expect(verified.valid).toBe(true);
    expect(verified.modelsCount).toBeGreaterThan(0);

    const removed = await deleteApiKey("openai");
    expect(removed.ok).toBe(true);

    const afterDelete = await listApiKeyStatus();
    expect(afterDelete.find((k) => k.provider === "openai")?.configured).toBe(false);
  });

  it("round-trips component listing, HF consent gate, download:progress events, removal, model adoption, and GPU crash offer", async () => {
    const progressEvents: DownloadProgressEvent[] = [];
    const crashOffers: GpuCrashOfferEvent[] = [];
    const unProg = await subscribeEvent("download:progress", (ev) => progressEvents.push(ev));
    const unCrash = await subscribeEvent("gpu:crash_offer", (ev) => crashOffers.push(ev));

    const comps = await listComponents();
    expect(comps.length).toBeGreaterThan(0);
    const available = comps.find((c) => c.status === "available");
    expect(available).toBeDefined();

    // Respects HF consent gate when policy is 'ask'
    await updateSettings({ hfAccessPolicy: "ask" });
    const blocked = await downloadComponent(available!.id, false);
    expect(blocked.started).toBe(false);
    expect(blocked.status).toBe("consent_required");

    // Proceeds when consent is accepted and emits download:progress
    const started = await downloadComponent(available!.id, true);
    expect(started.started).toBe(true);
    expect(progressEvents.some((p) => p.id === available!.id && p.percent === 100)).toBe(true);

    const removed = await removeComponent(available!.id);
    expect(removed.removed).toBe(true);

    const adopted = await adoptExistingModels("C:\\OpenWhisper\\models");
    expect(adopted.adoptedRuntimes).toBeGreaterThanOrEqual(1);
    expect(adopted.adoptedModels).toBeGreaterThanOrEqual(1);
    expect(adopted.warnings.length).toBeGreaterThan(0);

    // GPU crash recovery offer event & dismissal
    emitMockEvent("gpu:crash_offer", {
      crashModule: "nemo_speech_cuda.dll",
      crashTime: "2026-12-14T09:55:00Z",
      message: "Previous CUDA session exited unexpectedly.",
    });
    expect(crashOffers).toHaveLength(1);
    expect(crashOffers[0].crashModule).toBe("nemo_speech_cuda.dll");

    const switched = await dismissGpuCrashOffer(true);
    expect(switched.switched).toBe(true);
    expect(switched.runtime).toBe("cpu");
    expect((await getSettings()).computeDevice).toBe("cpu");

    const kept = await dismissGpuCrashOffer(false);
    expect(kept.switched).toBe(false);

    await resetSettings();
    unProg();
    unCrash();
  });

  it("round-trips native audio playback controls and emits audio:playback events", async () => {
    const playbackEvents: AudioPlaybackEvent[] = [];
    const unlisten = await subscribeEvent("audio:playback", (ev) => playbackEvents.push(ev));

    const playRes = await audioPlaybackPlay("recordings/hist-101.wav", 1500);
    expect(playRes.playing).toBe(true);
    expect(playRes.path).toBe("recordings/hist-101.wav");
    expect(playRes.positionMs).toBe(1500);
    expect(playRes.durationMs).toBeGreaterThan(0);

    const seekRes = await audioPlaybackSeek(4200);
    expect(seekRes.positionMs).toBe(4200);

    const pauseRes = await audioPlaybackPause();
    expect(pauseRes.playing).toBe(false);
    expect(pauseRes.positionMs).toBe(4200);

    const stateRes = await audioPlaybackState();
    expect(stateRes.playing).toBe(false);
    expect(stateRes.path).toBe("recordings/hist-101.wav");
    expect(stateRes.positionMs).toBe(4200);

    const stopRes = await audioPlaybackStop();
    expect(stopRes.stopped).toBe(true);

    const afterStop = await audioPlaybackState();
    expect(afterStop.playing).toBe(false);
    expect(afterStop.path).toBeNull();
    expect(afterStop.positionMs).toBe(0);

    expect(playbackEvents.length).toBeGreaterThanOrEqual(4);
    unlisten();
  });

  it("handles ephemeral consent:request events and respondConsent decisions", async () => {
    const received: ConsentRequestEvent[] = [];
    const unlisten = await subscribeEvent("consent:request", (req) => received.push(req));

    emitMockEvent("consent:request", {
      requestId: "req-901",
      kind: "meeting_insights",
      title: "Send Meeting Transcript to OpenAI?",
      destination: "api.openai.com (gpt-4o-mini)",
      detail: "One-time approval for this meeting session only.",
      allowLabel: "Approve Once",
      denyLabel: "Keep Local",
    });

    expect(received).toHaveLength(1);
    expect(received[0].requestId).toBe("req-901");

    const approved = await respondConsent("req-901", true);
    expect(approved.ok).toBe(true);

    const denied = await respondConsent("req-902", false);
    expect(denied.ok).toBe(true);

    unlisten();
  });

  it("round-trips background server statuses, toggling, and Meeting Dashboard host/guest links", async () => {
    const initial = await getServerStatuses();
    expect(initial.historyApi.url).toContain("8766");
    expect(initial.mcpServer.url).toContain("8767");
    expect(initial.remoteHost.url).toContain("47821");

    const histOn = await setServerEnabled("history_api", true);
    expect(histOn.running).toBe(true);
    expect((await getServerStatuses()).historyApi.running).toBe(true);

    const mcpOn = await setServerEnabled("mcp_server", true);
    expect(mcpOn.running).toBe(true);
    expect((await getServerStatuses()).mcpServer.running).toBe(true);

    const remoteOn = await setServerEnabled("remote_host", true);
    expect(remoteOn.running).toBe(true);
    expect((await getServerStatuses()).remoteHost.running).toBe(true);

    const access: boolean[] = [];
    const unsubscribe = onDashboardAccessChanged((running) => access.push(running));
    const links = await openMeetingDashboard("mtg-201");
    expect(links.hostUrl).toContain("127.0.0.1");
    expect(links.hostUrl).toContain("mtg-201");
    expect(links.guestUrl).toContain("mtg-201");
    expect((await getServerStatuses()).meetingDashboard.running).toBe(true);

    await setServerEnabled("history_api", false);
    await setServerEnabled("mcp_server", false);
    await setServerEnabled("remote_host", false);
    await setServerEnabled("meeting_dashboard", false);
    unsubscribe();
    expect(access).toEqual([true, false]);
    expect((await getServerStatuses()).historyApi.running).toBe(false);
    expect((await getServerStatuses()).mcpServer.running).toBe(false);
    expect((await getServerStatuses()).remoteHost.running).toBe(false);
    expect((await getServerStatuses()).meetingDashboard.running).toBe(false);
  });

  it("round-trips secondary window, copyLastRawDictation, and direct history entry helpers", async () => {
    expect(await showWindow("scratchpad")).toBe(true);
    expect(await hideWindow("snap")).toBe(true);

    const history = await queryHistory({ limit: 5 });
    expect(history.length).toBeGreaterThan(0);
    const target = history[0];

    const fetched = await getHistoryEntry(target.id);
    expect(fetched?.id).toBe(target.id);
    expect(await getHistoryEntry("nonexistent-id")).toBeNull();

    const retitled = await retitleHistoryEntry(target.id, "Updated Contract Title");
    expect(retitled?.title).toBe("Updated Contract Title");

    const annotated = await annotateHistoryEntry(target.id, {
      summary: "Quick summary",
      notes: "Important follow-up",
      tags: ["verified", "contract"],
    });
    expect(annotated).not.toBeNull();
    expect(annotated?.notes).toBe("Important follow-up");
    expect(annotated?.tags).toEqual(["verified", "contract"]);

    const raw = await copyLastRawDictation();
    expect(typeof raw === "string" || raw === null).toBe(true);
  });

  it("enforces aligned defaults, all 11 overlay look persistence + alias normalization, and event contracts", async () => {
    expect(DEFAULT_SETTINGS.mcpPort).toBe(8767);
    expect(DEFAULT_SETTINGS.overlayLook).toBe("bars");
    expect(DEFAULT_SETTINGS.previewLayout).toBe("floating_card");
    expect(normalizeOverlayLook("sparkly")).toBe("bars");
    expect(OVERLAY_LOOKS).toHaveLength(11);

    // Every canonical look + coordinator alias + legacy alias resolves deterministically
    for (const look of OVERLAY_LOOKS) {
      expect(normalizeOverlayLook(look.id)).toBe(look.id);
      const updated = await updateSettings({ overlayLook: look.id as RecordingOverlayLook });
      expect(updated.overlayLook).toBe(look.id);
    }
    expect(normalizeOverlayLook("waveform_line")).toBe("mirror_wave");
    expect(normalizeOverlayLook("circle")).toBe("pulse");
    expect(normalizeOverlayLook("dot_matrix")).toBe("dots");
    expect(normalizeOverlayLook("ocean_wave")).toBe("mirror_wave");
    expect(normalizeOverlayLook("tidal")).toBe("aurora");
    expect(normalizeOverlayLook("kelp")).toBe("fizz");
    expect(normalizeOverlayLook("jellyfish")).toBe("deep_sea_glow");
    expect(normalizeOverlayLook("waveform")).toBe("ribbon");
    expect(normalizeOverlayLook("pill")).toBe("pulse");
    expect(normalizeOverlayLook("minimal")).toBe("dots");

    const hiddenRes = await updateSettings({ overlayLook: "hidden", overlayShowLabels: false });
    expect(hiddenRes.overlayLook).toBe("hidden");
    expect(hiddenRes.overlayShowLabels).toBe(false);
    await resetSettings();

    // Remote pair approval normalization supports both legacy and coordinated shapes
    const fromCoordinated = normalizeRemoteApprovalEvent({
      requestId: "req-coord-1",
      deviceName: "Workstation-GPU",
      host: "100.64.0.12",
      sasCode: "654 321",
    });
    expect(fromCoordinated.clientName).toBe("Workstation-GPU");
    expect(fromCoordinated.clientAddress).toBe("100.64.0.12");
    expect(fromCoordinated.sasCode).toBe("654 321");
    expect(fromCoordinated.expiresAt).toBeTruthy();

    const fromLegacy = normalizeRemoteApprovalEvent({
      requestId: "req-leg-1",
      clientName: "Laptop",
      clientAddress: "192.168.1.25",
      sasCode: "123 456",
      expiresAt: "2026-12-18T12:00:00Z",
    });
    expect(fromLegacy.clientName).toBe("Laptop");
    expect(fromLegacy.clientAddress).toBe("192.168.1.25");
    expect(fromLegacy.expiresAt).toBe("2026-12-18T12:00:00Z");

    // Typed app/tray/audio/meeting event bus delivery
    const navEvents: NavigateEvent[] = [];
    const trayEvents: TrayActionEvent[] = [];
    const settingsEvents: Array<Record<string, unknown>> = [];
    const audioEvents: AudioLevelEvent[] = [];
    const meetingEvents: MeetingUpdatedEvent[] = [];

    const u1 = await subscribeEvent("openwhisper://navigate", (e) => navEvents.push(e));
    const u2 = await subscribeEvent("openwhisper://tray-action", (e) => trayEvents.push(e));
    const u3 = await subscribeEvent("openwhisper://settings-updated", (e) => settingsEvents.push(e));
    const u4 = await subscribeEvent("audio:level", (e) => audioEvents.push(e));
    const u5 = await subscribeEvent("meeting:updated", (e) => meetingEvents.push(e));

    emitMockEvent("openwhisper://navigate", { destination: "settings", category: "engine" });
    emitMockEvent("openwhisper://tray-action", { action: "take_screenshot" });
    emitMockEvent("openwhisper://settings-updated", { overlayLook: "aurora" });
    emitMockEvent("audio:level", { level: 0.72, db: -9.5, source: "mic_test" });
    emitMockEvent("meeting:updated", {
      meetingId: "mtg-1",
      status: "completed",
      hasInsights: true,
      deleted: false,
    });

    expect(navEvents).toEqual([{ destination: "settings", category: "engine" }]);
    expect(trayEvents).toEqual([{ action: "take_screenshot" }]);
    expect(settingsEvents).toEqual([{ overlayLook: "aurora" }]);
    expect(audioEvents).toEqual([{ level: 0.72, db: -9.5, source: "mic_test" }]);
    expect(meetingEvents).toEqual([
      { meetingId: "mtg-1", status: "completed", hasInsights: true, deleted: false },
    ]);

    u1();
    u2();
    u3();
    u4();
    u5();
  });
});
