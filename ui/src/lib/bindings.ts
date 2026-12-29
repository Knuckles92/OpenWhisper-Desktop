// Generated from the Rust commands by `npm run bindings`. Do not edit.

export interface Commands {
  main_interface_ready: { args: { phase: Phase; }; result: void };
  get_desktop_state: { args: { }; result: DesktopState_Serialize };
  get_app_info: { args: { }; result: AppInfo };
  get_settings: { args: { }; result: UiAppSettings_Serialize };
  get_overlay_state: { args: { }; result: Value | null };
  overlay_painted: { args: { generation: number; }; result: void };
  resize_overlay: { args: { height: number; }; result: void };
  update_settings: { args: { patch: UiAppSettingsPatch_Deserialize; }; result: UiAppSettings_Serialize };
  get_core_settings: { args: { }; result: { [key in string]: Value } };
  patch_core_settings: { args: { patch: { [key in string]: Value }; }; result: { [key in string]: Value } };
  list_cleanup_profiles: { args: { }; result: CleanupProfileLibrary_Serialize };
  save_cleanup_profile: { args: { profile: CleanupProfile_Deserialize; useForStart?: boolean | null; expectedHotkey?: string | null; }; result: CleanupProfileLibrary_Serialize };
  delete_cleanup_profile: { args: { id: string; }; result: CleanupProfileLibrary_Serialize };
  select_cleanup_profile: { args: { id: string; }; result: CleanupProfileLibrary_Serialize };
  list_transforms: { args: { }; result: TextTransform_Serialize[] };
  save_transform: { args: { transform: TextTransform_Deserialize; }; result: TextTransform_Serialize[] };
  delete_transform: { args: { id: string; }; result: TextTransform_Serialize[] };
  reset_settings: { args: { }; result: UiAppSettings_Serialize };
  read_logs: { args: { filter: LogFilter_Deserialize; }; result: LogPage_Serialize };
  get_call_card: { args: { }; result: CallCard_Serialize | null };
  answer_call_card: { args: { action: string; }; result: void };
  list_call_apps: { args: { }; result: CallAppRule[] };
  set_call_app_rule: { args: { key: string; policy: string; }; result: CallAppRule[] };
  get_save_folders: { args: { }; result: SaveFoldersState };
  set_save_folder: { args: { kind: string; path: string; moveExisting: boolean; }; result: SaveFoldersState };
  pick_folder: { args: { }; result: string | null };
  get_host_storage: { args: { }; result: HostStorage[] };
  get_host_folders: { args: { }; result: HostFolderState_Serialize };
  recover_host_records: { args: { ownerId: string; deviceId: string; }; result: HostFolderState_Serialize };
  set_host_folder: { args: { change: HostFolderChange_Deserialize; }; result: HostFolderState_Serialize };
  get_plugins: { args: { }; result: PluginsState };
  add_plugin: { args: { source: string; }; result: PluginsState };
  add_plugin_from_github: { args: { url: string; }; result: PluginsState };
  change_plugin: { args: { id: string; digest: string; change: PluginChange; }; result: PluginsState };
  disable_plugins: { args: { }; result: PluginsState };
  get_remote_jobs: { args: { }; result: RemoteJobsInfo_Serialize };
  remote_engine_request: { args: { request: ControlRequest_Deserialize; }; result: EngineControls_Serialize | null };
  remote_model_request: { args: { request: ModelRequest_Deserialize; }; result: ModelCatalog_Serialize | null };
  get_host_stats: { args: { }; result: HostStatsInfo_Serialize };
  get_usage: { args: { }; result: UsageSummary_Serialize };
  reset_usage: { args: { }; result: UsageSummary_Serialize };
  reset_host_stats: { args: { }; result: HostStatsInfo_Serialize };
  get_paired_host_stats: { args: { }; result: HostStatsSummary_Serialize };
  open_remote_invite: { args: { }; result: RemoteInviteInfo };
  get_remote_invite: { args: { }; result: RemoteInviteInfo | null };
  close_remote_invite: { args: { }; result: void };
  read_remote_invite: { args: { text: string; }; result: RemoteInvitePreview_Serialize };
  accept_remote_invite: { args: { text: string; replace: boolean; }; result: RemoteStatusSummary_Serialize };
  take_startup_invite: { args: { }; result: string | null };
  move_remote_job: { args: { job: HostJob; toHost: boolean; fingerprint: string; }; result: RemoteJobsInfo_Serialize };
  move_remote_routes: { args: { change: RouteChange_Deserialize; }; result: RemoteJobsInfo_Serialize };
  cancel_remote_pair_code: { args: { }; result: RemoteStatusSummary_Serialize };
  rename_remote_computer: { args: { clientId?: string | null; name: string; }; result: RemoteStatusSummary_Serialize };
  delete_host_storage: { args: { deviceId: string; }; result: HostStorage[] };
  begin_log_review: { args: { filter: LogFilter_Deserialize; includeCrash: boolean; }; result: Preview };
  update_log_review: { args: { id: number; options: ReviewOptions; }; result: Preview };
  finish_log_review: { args: { id: number; action: ReviewAction; }; result: string | null };
  reveal_log_export: { args: { }; result: void };
  open_meeting_folder: { args: { id: string; }; result: void };
  play_meeting_audio: { args: { id: string; }; result: boolean };
  open_logs_folder: { args: { }; result: void };
  get_dictation_state: { args: { }; result: DictationState };
  start_dictation: { args: { }; result: DictationState };
  recording_profile: { args: { }; result: UiRecordingProfile | null };
  start_profile_dictation: { args: { profileId: string; }; result: DictationState };
  restyle_dictation: { args: { entryId: string; profileId: string; }; result: string };
  try_cleanup_profile: { args: { words: string; profile: CleanupProfile_Deserialize; }; result: string };
  stop_dictation: { args: { }; result: StopDictationResponse_Serialize };
  cancel_dictation: { args: { }; result: DictationState };
  copy_last_raw_dictation: { args: { }; result: string | null };
  list_audio_devices: { args: { }; result: UiAudioDevice[] };
  list_speech_models: { args: { }; result: UiSpeechModelInfo_Serialize[] };
  get_runtime_status: { args: { }; result: UiRuntimeStatus_Serialize };
  reload_runtime: { args: { }; result: UiRuntimeStatus_Serialize };
  retry_recording: { args: { id: string; }; result: UiHistoryEntry_Serialize };
  query_history: { args: { query?: UiHistoryQuery_Deserialize | null; }; result: UiHistoryEntry_Serialize[] };
  search_history: { args: { query?: UiHistoryQuery_Deserialize | null; }; result: UiHistoryEntry_Serialize[] };
  get_history_entry: { args: { id: string; }; result: UiHistoryEntry_Serialize | null };
  update_history_entry: { args: { id: string; patch: UiHistoryEntryPatch_Deserialize; }; result: UiHistoryEntry_Serialize | null };
  retitle_history_entry: { args: { id: string; title: string; }; result: UiHistoryEntry_Serialize | null };
  annotate_history_entry: { args: { id: string; summary?: string | null; notes?: string | null; tags?: string[] | null; }; result: RecordAnnotation_Serialize | null };
  delete_history_entry: { args: { id: string; }; result: boolean };
  export_history: { args: { format: string; ids?: string[] | null; entryIds?: string[] | null; }; result: string };
  save_scratchpad_entry: { args: { title: string; text: string; }; result: UiHistoryEntry_Serialize };
  get_stats_summary: { args: { }; result: UiStatsSummary };
  list_dictionary: { args: { }; result: UiDictionaryEntry_Serialize[] };
  upsert_dictionary_entry: { args: { entry: UiDictionaryEntryInput_Deserialize; }; result: UiDictionaryEntry_Serialize };
  upsert_dictionary: { args: { entry: UiDictionaryEntryInput_Deserialize; }; result: UiDictionaryEntry_Serialize };
  set_dictionary_starred: { args: { id: string; starred: boolean; }; result: UiDictionaryEntry_Serialize };
  delete_dictionary_entry: { args: { id: string; }; result: boolean };
  delete_dictionary: { args: { id: string; }; result: boolean };
  list_snippets: { args: { }; result: UiSnippetEntry[] };
  upsert_snippet_entry: { args: { entry: UiSnippetEntryInput_Deserialize; }; result: UiSnippetEntry };
  upsert_snippet: { args: { entry: UiSnippetEntryInput_Deserialize; }; result: UiSnippetEntry };
  delete_snippet_entry: { args: { id: string; }; result: boolean };
  delete_snippet: { args: { id: string; }; result: boolean };
  list_app_styles: { args: { }; result: UiAppStyleRule[] };
  upsert_app_style: { args: { rule: UiAppStyleRuleInput_Deserialize; }; result: UiAppStyleRule };
  delete_app_style: { args: { id: string; }; result: boolean };
  list_cleanup_rules: { args: { }; result: UiCleanupRule[] };
  upsert_cleanup_rule: { args: { rule: UiCleanupRuleInput_Deserialize; }; result: UiCleanupRule };
  delete_cleanup_rule: { args: { id: string; }; result: boolean };
  recording_meeting_id: { args: { }; result: string | null };
  list_meetings: { args: { localOnly?: boolean | null; limit?: number | null; }; result: UiMeetingSummary_Serialize[] };
  get_meeting_detail: { args: { id: string; }; result: UiMeetingDetail_Serialize | null };
  annotate_meeting: { args: { id: string; edit: MeetingAnnotationEdit; }; result: RecordAnnotation_Serialize | null };
  get_meeting: { args: { id: string; }; result: UiMeetingDetail_Serialize | null };
  open_meeting_setup: { args: { }; result: string };
  inspect_meeting_setup: { args: { id: string; }; result: SetupModels_Serialize };
  check_meeting_audio: { args: { id: string; system: boolean; }; result: CheckResult };
  close_meeting_setup: { args: { id: string; complete: boolean; }; result: void };
  start_meeting: { args: { title: string; withInsights: boolean; captureSystemAudio?: boolean | null; externalNotes?: boolean | null; captureOnly?: boolean | null; }; result: UiMeetingDetail_Serialize };
  stop_meeting: { args: { id: string; }; result: UiMeetingDetail_Serialize | null };
  end_meeting: { args: { id: string; }; result: UiMeetingDetail_Serialize | null };
  list_walkthroughs: { args: { }; result: UiWalkthroughSummary_Serialize[] };
  get_walkthrough_detail: { args: { id: string; }; result: UiWalkthroughDetail_Serialize | null };
  get_walkthrough_preview: { args: { id: string; shotId?: string | null; thumbnail?: boolean | null; }; result: UiWalkthroughShot_Serialize | null };
  get_walkthrough_writeup_screenshots: { args: { id: string; version: number; }; result: WriteupScreenshot_Serialize[] };
  get_walkthrough_screenshot: { args: { id: string; version: number; shotId: string; }; result: string };
  copy_walkthrough_screenshot: { args: { id: string; version: number; shotId: string; }; result: void };
  start_walkthrough: { args: { title: string; autoMode?: boolean | null; writeupStyle?: string | null; }; result: UiWalkthroughDetail_Serialize };
  walkthrough_draft: { args: { id: string; action: WalkthroughDraftAction; autoMode?: boolean | null; writeupStyle?: string | null; }; result: UiWalkthroughDetail_Serialize | null };
  stop_walkthrough: { args: { id: string; }; result: UiWalkthroughDetail_Serialize | null };
  finish_walkthrough: { args: { id: string; }; result: UiWalkthroughDetail_Serialize | null };
  update_walkthrough: { args: { id: string; patch: Value; }; result: UiWalkthroughDetail_Serialize | null };
  export_walkthrough: { args: { id: string; format: string; outputPath?: string | null; version?: number | null; }; result: WalkthroughExportOutcome_Serialize };
  get_walkthrough_ready: { args: { }; result: WalkthroughReady_Serialize | null };
  resize_walkthrough_ready: { args: { height?: number | null; }; result: void };
  dismiss_walkthrough_ready: { args: { id: string; version: number; review: boolean; }; result: void };
  copy_walkthrough_reference: { args: { id: string; version: number; }; result: void };
  drag_walkthrough_document: { args: { id: string; version: number; action: WalkthroughDocumentAction; }; result: void };
  walkthrough_send_options: { args: { }; result: SendOptions };
  walkthrough_send_threads: { args: { }; result: Thread[] };
  send_walkthrough_to_agent: { args: { id: string; version: number; destination: Destination_Deserialize; }; result: string };
  open_walkthrough_document: { args: { id: string; version: number; action: WalkthroughDocumentAction; }; result: void };
  copy_walkthrough: { args: { id: string; format: WalkthroughCopyFormat; version?: number | null; }; result: void };
  list_upload_jobs: { args: { }; result: UiUploadJob_Serialize[] };
  list_uploads: { args: { }; result: UiUploadJob_Serialize[] };
  enqueue_upload_files: { args: { files: UiUploadFileInput_Deserialize[]; modelId: string; options?: UploadOptions_Deserialize | null; }; result: UiUploadJob_Serialize[] };
  enqueue_upload: { args: { files: UiUploadFileInput_Deserialize[]; modelId: string; }; result: UiUploadJob_Serialize[] };
  remove_upload_job: { args: { id: string; }; result: boolean };
  create_backup: { args: { destination?: string | null; includeRecordings?: boolean | null; includeAudio?: boolean | null; }; result: BackupArchiveInfo };
  get_backup_status: { args: { }; result: UiBackupStatus_Serialize };
  set_backup_schedule: { args: { frequency: BackupFrequency; retentionCount: number; destination: string; }; result: UiBackupStatus_Serialize };
  save_backup_archive: { args: { includeRecordings: boolean; }; result: BackupArchiveInfo | null };
  inspect_backup: { args: { path: string; }; result: BackupArchiveInfo };
  stage_restore: { args: { path: string; }; result: RestoreStageOutcome_Serialize };
  stage_backup_restore: { args: { path: string; }; result: StageBackupRestoreResponse };
  inspect_openwhisper_import: { args: { sourcePath: string; }; result: ImportPreview_Serialize };
  import_openwhisper_data: { args: { sourcePath: string; folders?: ImportFolders_Deserialize | null; }; result: ImportOpenWhisperDataResponse };
  check_for_updates: { args: { }; result: UpdateCheckOutcome_Serialize };
  get_remote_status: { args: { }; result: RemoteStatusSummary_Serialize };
  get_remote_tailnet_status: { args: { }; result: RemoteTailnetStatus_Serialize };
  open_tailscale_download: { args: { }; result: void };
  scan_remote_hosts: { args: { sweep?: boolean | null; }; result: NearbyHost[] };
  get_diagnostics: { args: { }; result: DiagnosticsSummary_Serialize };
  show_window: { args: { kind: string; }; result: boolean };
  hide_window: { args: { kind: string; }; result: boolean };
  window_minimize: { args: { }; result: void };
  window_toggle_maximize: { args: { }; result: boolean };
  window_is_maximized: { args: { }; result: boolean };
  window_close: { args: { force?: boolean | null; }; result: void };
  window_hide_to_tray: { args: { }; result: void };
  window_start_dragging: { args: { }; result: void };
  window_set_layout_mode: { args: { mode: string; sidebarOpen?: boolean | null; fontScale?: number | null; }; result: void };
  list_api_key_status: { args: { }; result: ApiKeyStatus[] };
  set_api_key: { args: { provider: string; apiKey: string; }; result: ApiKeyMutationResult };
  delete_api_key: { args: { provider: string; }; result: ApiKeyMutationResult };
  verify_api_key: { args: { provider: string; baseUrl?: string | null; }; result: ApiKeyVerifyResult_Serialize };
  list_components: { args: { }; result: UiComponentInfo[] };
  get_speaker_setup: { args: { }; result: SpeakerSetup_Serialize };
  install_speaker_model: { args: { hfConsentAccepted: boolean; }; result: SpeakerSetup_Serialize };
  download_component: { args: { componentId: string; hfConsentAccepted: boolean; }; result: DownloadComponentResult };
  remove_component: { args: { componentId: string; }; result: RemoveComponentResult };
  adopt_existing_models: { args: { sourceDir?: string | null; }; result: AdoptModelsResult };
  dismiss_gpu_crash_offer: { args: { switchToCpu: boolean; }; result: DismissGpuCrashOfferResult };
  audio_playback_play: { args: { path: string; startMs?: number | null; }; result: AudioPlaybackPlayResult };
  audio_playback_pause: { args: { }; result: AudioPlaybackPauseResult };
  audio_playback_seek: { args: { positionMs: number; }; result: AudioPlaybackSeekResult };
  audio_playback_stop: { args: { }; result: AudioPlaybackStopResult };
  audio_playback_state: { args: { }; result: AudioPlaybackState_Serialize };
  respond_consent: { args: { requestId: string; approved: boolean; }; result: RespondConsentResult };
  get_server_statuses: { args: { }; result: ServerStatuses_Serialize };
  preview_mcp_setup: { args: { kind: McpSetupKind; }; result: string };
  copy_mcp_setup: { args: { kind: McpSetupKind; expectedUrl: string; }; result: void };
  get_meeting_agent_access: { args: { }; result: MeetingAgentAccess };
  configure_meeting_agent: { args: { action: MeetingAgentAction; }; result: MeetingAgentAccess };
  set_server_enabled: { args: { server: string; enabled: boolean; }; result: SetServerEnabledResult_Serialize };
  open_meeting_dashboard: { args: { meetingId: string; launchBrowser?: boolean | null; }; result: MeetingDashboardLinks };
  get_app_breakdown_stats: { args: { }; result: UiAppUsageBreakdown[] };
  start_mic_test: { args: { deviceId?: string | null; }; result: MicTestStartResult };
  stop_mic_test: { args: { }; result: MicTestStopResult };
  set_hotkey_capture: { args: { capturing: boolean; }; result: void };
  check_record_shortcut: { args: { }; result: RecordingShortcut | null };
  cancel_record_check: { args: { }; result: void };
  detect_hotkey_conflicts: { args: { hotkey: string; bindingId?: string | null; }; result: HotkeyConflictResult_Serialize };
  set_binding_hotkey: { args: { kind: ConflictKind; id: string; hotkey: string; }; result: void };
  pick_upload_files: { args: { }; result: UiUploadFileInput_Serialize[] };
  probe_upload_file: { args: { filePath: string; }; result: MediaInfo };
  action_library: { args: { }; result: ActionLibrary_Serialize };
  voice_routing_status: { args: { }; result: RoutingStatus_Serialize };
  pick_action_program: { args: { }; result: string | null };
  set_action_enabled: { args: { id: string; enabled: boolean; }; result: void };
  save_action_edit: { args: { edit: ActionEdit_Deserialize; }; result: Action_Serialize };
  try_action_edit: { args: { edit: ActionEdit_Deserialize; sampleText: string; trialId?: string | null; }; result: TestAutomationActionResult_Serialize };
  reserve_action_trial: { args: { name: string; }; result: string };
  cancel_action_trial: { args: { trialId: string; }; result: void };
  action_signing_secret: { args: { id: string; rotate: boolean; }; result: string };
  list_automation_actions: { args: { }; result: DesktopAction_Serialize[] };
  upsert_automation_action: { args: { item: AutomationActionInput_Deserialize; }; result: DesktopAction_Serialize };
  delete_automation_action: { args: { id: string; }; result: boolean };
  test_automation_action: { args: { id: string; sampleText: string; }; result: TestAutomationActionResult_Serialize };
  get_hooks: { args: { }; result: HooksState_Serialize };
  save_hook: { args: { item: HookItem_Deserialize; }; result: HooksState_Serialize };
  delete_hook: { args: { kind: HookKind; id: string; }; result: HooksState_Serialize };
  test_hook: { args: { kind: HookKind; id: string; }; result: HooksState_Serialize };
  webhook_secret: { args: { id: string; makeNew: boolean; }; result: string };
  request_remote_pair: { args: { address: string; hostName?: string | null; pairCode?: string | null; viaTailscale?: boolean | null; }; result: RemotePairChallenge };
  confirm_remote_pair: { args: { requestId: string; approve: boolean; }; result: RemoteStatusSummary_Serialize };
  forget_remote_host: { args: { }; result: RemoteStatusSummary_Serialize };
  resolve_pairing_save: { args: { id: string; retry: boolean; }; result: RemoteStatusSummary_Serialize };
  set_remote_host_mode: { args: { enabled: boolean; }; result: RemoteStatusSummary_Serialize };
  generate_remote_pair_code: { args: { }; result: RemotePairCodeResult };
  respond_remote_pair_approval: { args: { requestId: string; approve: boolean; }; result: RemoteStatusSummary_Serialize };
  revoke_remote_client: { args: { clientId: string; }; result: RemoteStatusSummary_Serialize };
  grant_remote_session: { args: { kind: string; peerId?: string | null; durationMinutes?: number | null; }; result: RemoteStatusSummary_Serialize };
  revoke_remote_session: { args: { kind: string; }; result: RemoteStatusSummary_Serialize };
  list_peer_history: { args: { limit?: number | null; }; result: UiHistoryEntry_Serialize[] };
  list_paired_records: { args: { kind: HostedKind; query: string; limit: number; }; result: PairedRecordList_Serialize | null };
  get_paired_meeting: { args: { scope: string; id: string; }; result: PairedMeeting_Serialize };
  play_paired_record: { args: { scope: string; kind: HostedKind; id: string; }; result: boolean };
  delete_paired_record: { args: { scope: string; kind: HostedKind; id: string; }; result: boolean };
  transfer_remote_records: { args: { recordIds: string[]; kind: string; includeAudio: boolean; }; result: TransferRemoteRecordsResult };
  bring_back_remote_dictations: { args: { }; result: BringBackRemoteDictationsResult };
  request_meeting_snap: { args: { meetingId: string; }; result: void };
  list_meeting_screenshots: { args: { meetingId: string; }; result: MeetingScreenshot[] };
  read_meeting_screenshot: { args: { meetingId: string; id: string; }; result: unknown };
  save_meeting_screenshot_as: { args: { meetingId: string; id: string; }; result: boolean };
  request_walkthrough_snap: { args: { id: string; mode?: WalkthroughSnapMode | null; }; result: void };
  get_live_drawing: { args: { }; result: Snapshot_Serialize };
  walkthrough_flight_target: { args: { shotId: string; target: Rect; viewport: Rect; }; result: void };
  live_redaction_backdrop: { args: { }; result: string };
  live_drawing_action: { args: { action: WalkthroughAction; }; result: void };
  get_snap_frame: { args: { }; result: SnapFrame_Serialize };
  snap_ready: { args: { }; result: void };
  choose_snap_screen: { args: { }; result: void };
  close_snap: { args: { image?: string | null; selection?: Rect | null; }; result: void };
  cancel_snap_countdown: { args: { id: string; }; result: void };
  capture_walkthrough_shot: { args: { id: string; region?: CaptureRegionInput | null; }; result: UiWalkthroughDetail_Serialize };
  edit_walkthrough_board: { args: { id: string; edit: LiveBoardEdit; }; result: UiWalkthroughDetail_Serialize };
  save_walkthrough_shot_markup: { args: { id: string; shotId: string; imageDataUrl: string; annotationSummary: string; }; result: UiWalkthroughDetail_Serialize };
  pause_walkthrough: { args: { id: string; paused: boolean; }; result: UiWalkthroughDetail_Serialize | null };
  hold_walkthrough_note: { args: { id: string; held: boolean; }; result: void };
  cancel_walkthrough: { args: { id: string; }; result: boolean };
  delete_walkthrough: { args: { id: string; }; result: boolean };
  walkthrough_retention: { args: { }; result: RetentionPolicy };
  set_walkthrough_retention: { args: { expected: RetentionPolicy; days: number; }; result: PruneReport };
  edit_walkthrough_prompt: { args: { edit: PromptEdit_Deserialize; }; result: PromptState };
  walkthrough_styles: { args: { }; result: WriteUpStyle[] };
  get_walkthrough_writing: { args: { }; result: WalkthroughWriting | null };
  cancel_walkthrough_writeup: { args: { id: string; operation: string; }; result: boolean };
  generate_walkthrough_writeup: { args: { id: string; style: string; customPrompt?: string | null; operation?: string | null; }; result: UiWalkthroughDetail_Serialize | null };
  pause_meeting: { args: { id: string; }; result: UiMeetingDetail_Serialize | null };
  resume_meeting: { args: { id: string; }; result: UiMeetingDetail_Serialize | null };
  set_meeting_insights_enabled: { args: { id: string; enabled: boolean; }; result: SetMeetingInsightsResult };
  update_meeting: { args: { id: string; patch: MeetingUpdatePatch_Deserialize; }; result: UiMeetingDetail_Serialize | null };
  delete_meeting: { args: { id: string; }; result: boolean };
  export_past_meetings: { args: { ids: string[]; format: string; }; result: string };
  export_meeting: { args: { id: string; format: string; outputPath?: string | null; }; result: MeetingExportOutcome_Serialize };
  save_reader_document: { args: { title: string; format: ReaderFormat; content: string; }; result: string | null };
  generate_meeting_report: { args: { id: string; prompt: string; }; result: MeetingCustomReport };
  rerun_meeting_step: { args: { id: string; step: string; }; result: RerunMeetingStepResult_Serialize };
  ask_meeting_question: { args: { id: string; question: string; }; result: MeetingQuestionAnswer };
  list_recoverable_meetings: { args: { }; result: RecoverableMeeting[] };
  resolve_recoverable_meeting: { args: { id: string; action: string; }; result: ResolveRecoverableMeetingResult_Serialize };
  list_installed_agents: { args: { }; result: InstalledAgentInfo_Serialize[] };
  meeting_agent_levels: { args: { agentId: string; model: string; }; result: ReasoningEffort[] };
  apply_cleanup_runner: { args: { provider: string; model: string; agentId?: string | null; consentApproved: boolean; }; result: ApplyCleanupRunnerResult_Serialize };
  download_and_apply_update: { args: { downloadUrl: string; expectedSha256: string; targetVersion: string; }; result: DownloadAndApplyUpdateResult_Serialize };
}

/**  A saved OpenWhisper Action. */
export type Action = Action_Serialize | Action_Deserialize;

/**  Only fields changed by the editor replace their saved values. The list switch owns enabled. */
export type ActionEdit = ActionEdit_Serialize | ActionEdit_Deserialize;

/**  Only fields changed by the editor replace their saved values. The list switch owns enabled. */
export type ActionEdit_Deserialize = {
	baseline?: Action_Deserialize | null,
	draft: Action_Deserialize,
};

/**  Only fields changed by the editor replace their saved values. The list switch owns enabled. */
export type ActionEdit_Serialize = {
	baseline: Action_Serialize | null,
	draft: Action_Serialize,
};

/**
 *  Action kinds supported by OpenWhisper.
 * 
 *  Serializes to OpenWhisper's canonical wire strings (`clipboard`, `webhook`, `open_link`,
 *  `program`, `agent`, `channel`, `scripts`) while accepting descriptive Rust aliases on input.
 */
export type ActionKind = ActionKind_Serialize | ActionKind_Deserialize;

/**
 *  Action kinds supported by OpenWhisper.
 * 
 *  Serializes to OpenWhisper's canonical wire strings (`clipboard`, `webhook`, `open_link`,
 *  `program`, `agent`, `channel`, `scripts`) while accepting descriptive Rust aliases on input.
 */
export type ActionKind_Deserialize = "clipboard" | "copy_only" | "webhook" | "open_link" | "open_url" | "program" | "run_program" | "agent" | "installed_agent" | "channel" | "claude_channel" | "scripts";

/**
 *  Action kinds supported by OpenWhisper.
 * 
 *  Serializes to OpenWhisper's canonical wire strings (`clipboard`, `webhook`, `open_link`,
 *  `program`, `agent`, `channel`, `scripts`) while accepting descriptive Rust aliases on input.
 */
export type ActionKind_Serialize = "clipboard" | "webhook" | "open_link" | "program" | "agent" | "channel" | "scripts";

/**  Private to the local settings editor. Public API clients only get Action::public_view(). */
export type ActionLibrary = ActionLibrary_Serialize | ActionLibrary_Deserialize;

/**  Private to the local settings editor. Public API clients only get Action::public_view(). */
export type ActionLibrary_Deserialize = {
	actions: Action_Deserialize[],
	presets: ActionPreset_Deserialize[],
};

/**  Private to the local settings editor. Public API clients only get Action::public_view(). */
export type ActionLibrary_Serialize = {
	actions: Action_Serialize[],
	presets: ActionPreset_Serialize[],
};

/**  Built-in action gallery preset. */
export type ActionPreset = ActionPreset_Serialize | ActionPreset_Deserialize;

/**  Built-in action gallery preset. */
export type ActionPreset_Deserialize = {
	id: string,
	name: string,
	kind: ActionKind_Deserialize,
	params: { [key in string]: Value },
	description: string,
	icon: string,
	shaping: string,
	note: string,
};

/**  Built-in action gallery preset. */
export type ActionPreset_Serialize = {
	id: string,
	name: string,
	kind: ActionKind_Serialize,
	params: { [key in string]: Value },
	description: string,
	icon: string,
	shaping: string,
	note: string,
};

/**  A saved OpenWhisper Action. */
export type Action_Deserialize = {
	id: string,
	name: string,
	kind: ActionKind_Deserialize,
	params?: { [key in string]: Value },
	hotkey?: string,
	shaping?: string,
	spoken_names?: string[],
	description?: string,
	enabled?: boolean,
};

/**  A saved OpenWhisper Action. */
export type Action_Serialize = {
	id: string,
	name: string,
	kind: ActionKind_Serialize,
	params: { [key in string]: Value },
	hotkey: string,
	shaping: string,
	spoken_names: string[],
	description: string,
	enabled: boolean,
};

/**  Mirrors `AdoptModelsResult` in `ui/src/lib/ipc.ts`. */
export type AdoptModelsResult = {
	adoptedRuntimes: number,
	adoptedModels: number,
	warnings: string[],
};

export type Animation = {
	shotId: string,
	image: string,
	source: Rect,
	target: Rect,
	elapsedMs: number,
	durationMs: number,
};

/**  Mirrors `ApiKeyMutationResult` in `ui/src/lib/ipc.ts`. */
export type ApiKeyMutationResult = {
	ok: boolean,
};

/**  Mirrors `ApiKeyStatus` in `ui/src/lib/ipc.ts`. */
export type ApiKeyStatus = {
	provider: string,
	configured: boolean,
	source: string,
};

/**  Mirrors `ApiKeyVerifyResult` in `ui/src/lib/ipc.ts`. */
export type ApiKeyVerifyResult = ApiKeyVerifyResult_Serialize | ApiKeyVerifyResult_Deserialize;

/**  Mirrors `ApiKeyVerifyResult` in `ui/src/lib/ipc.ts`. */
export type ApiKeyVerifyResult_Deserialize = {
	valid: boolean,
	message: string,
	modelsCount?: number | null,
};

/**  Mirrors `ApiKeyVerifyResult` in `ui/src/lib/ipc.ts`. */
export type ApiKeyVerifyResult_Serialize = {
	valid: boolean,
	message: string,
	modelsCount?: number,
};

/**  Static metadata describing the running OpenWhisper build. */
export type AppInfo = {
	name: string,
	version: string,
	platform: string,
};

/**  Mirrors `ApplyCleanupRunnerResult` in `ui/src/lib/ipc.ts`. */
export type ApplyCleanupRunnerResult = ApplyCleanupRunnerResult_Serialize | ApplyCleanupRunnerResult_Deserialize;

/**  Mirrors `ApplyCleanupRunnerResult` in `ui/src/lib/ipc.ts`. */
export type ApplyCleanupRunnerResult_Deserialize = {
	applied: boolean,
	requiresConsent: boolean,
	destinationLabel: string,
	settings: UiAppSettings_Deserialize,
};

/**  Mirrors `ApplyCleanupRunnerResult` in `ui/src/lib/ipc.ts`. */
export type ApplyCleanupRunnerResult_Serialize = {
	applied: boolean,
	requiresConsent: boolean,
	destinationLabel: string,
	settings: UiAppSettings_Serialize,
};

/**  Mirrors `AudioPlaybackPauseResult` in `ui/src/lib/ipc.ts`. */
export type AudioPlaybackPauseResult = {
	playing: boolean,
	positionMs: number,
};

/**  Mirrors `AudioPlaybackPlayResult` in `ui/src/lib/ipc.ts`. */
export type AudioPlaybackPlayResult = {
	playing: boolean,
	durationMs: number,
	positionMs: number,
	path: string,
};

/**  Mirrors `AudioPlaybackSeekResult` in `ui/src/lib/ipc.ts`. */
export type AudioPlaybackSeekResult = {
	positionMs: number,
};

/**  Mirrors `AudioPlaybackState` in `ui/src/lib/ipc.ts`. */
export type AudioPlaybackState = AudioPlaybackState_Serialize | AudioPlaybackState_Deserialize;

/**  Mirrors `AudioPlaybackState` in `ui/src/lib/ipc.ts`. */
export type AudioPlaybackState_Deserialize = {
	playing: boolean,
	path?: string | null,
	positionMs: number,
	durationMs: number,
};

/**  Mirrors `AudioPlaybackState` in `ui/src/lib/ipc.ts`. */
export type AudioPlaybackState_Serialize = {
	playing: boolean,
	path: string | null,
	positionMs: number,
	durationMs: number,
};

/**  Mirrors `AudioPlaybackStopResult` in `ui/src/lib/ipc.ts`. */
export type AudioPlaybackStopResult = {
	stopped: boolean,
};

/**  Mirrors `AutomationActionInput` in `ui/src/lib/ipc.ts`. */
export type AutomationActionInput = AutomationActionInput_Serialize | AutomationActionInput_Deserialize;

/**  Mirrors `AutomationActionInput` in `ui/src/lib/ipc.ts`. */
export type AutomationActionInput_Deserialize = {
	id?: string | null,
	name: string,
	kind: string,
	target: string,
	voiceTrigger?: string,
	hotkey?: string | null,
	requireConfirmation?: boolean,
	enabled?: boolean,
};

/**  Mirrors `AutomationActionInput` in `ui/src/lib/ipc.ts`. */
export type AutomationActionInput_Serialize = {
	id: string | null,
	name: string,
	kind: string,
	target: string,
	voiceTrigger: string,
	hotkey: string | null,
	requireConfirmation: boolean,
	enabled: boolean,
};

/**  UI-facing backup archive summary DTO matching `ui/src/lib/ipc.ts::BackupArchiveInfo`. */
export type BackupArchiveInfo = {
	filePath: string,
	fileName: string,
	/**  Short archive format tag: `"owbackup"` or `"fvbackup"`. */
	format: string,
	schemaVersion: number,
	createdAt: string,
	sizeBytes: number,
	entryCount: number,
	meetingCount: number,
	dictionaryCount: number,
	checksumValid: boolean,
	sanitizerNotes: string[],
};

/**  Scheduled automatic backup cadence. */
export type BackupFrequency = "off" | "daily" | "weekly";

/**
 *  Structured result returned by [`inspect_backup`], [`validate_backup`], and [`BackupArchive::create`].
 * 
 *  Serializes with camelCase keys for direct Tauri/UI consumption while accepting both camelCase
 *  and legacy snake_case keys during deserialization.
 */
export type BackupInspection = BackupInspection_Serialize | BackupInspection_Deserialize;

/**
 *  Structured result returned by [`inspect_backup`], [`validate_backup`], and [`BackupArchive::create`].
 * 
 *  Serializes with camelCase keys for direct Tauri/UI consumption while accepting both camelCase
 *  and legacy snake_case keys during deserialization.
 */
export type BackupInspection_Deserialize = {
	path: string,
	kind: BackupKind,
	format: string,
	warnings?: string[],
	members?: MemberChecksum[],
} & ({
	fileName?: string,
} & {
	file_name?: string,
}) & ((({
	formatVersion: number,
} & {
	format_version: number,
}) extends infer T extends object ? { [K in keyof T]: { [P in keyof T as P extends K ? P : never]: T[P] } & { [P in keyof T as P extends K ? never : P]?: never } }[keyof T] & object : never)) & ((({
	createdAt: string,
} & {
	created_at: string,
}) extends infer T extends object ? { [K in keyof T]: { [P in keyof T as P extends K ? P : never]: T[P] } & { [P in keyof T as P extends K ? never : P]?: never } }[keyof T] & object : never)) & ((({
	appVersion: string,
} & {
	app_version: string,
}) extends infer T extends object ? { [K in keyof T]: { [P in keyof T as P extends K ? P : never]: T[P] } & { [P in keyof T as P extends K ? never : P]?: never } }[keyof T] & object : never)) & ((({
	schemaVersion: number,
} & {
	schema_version: number,
}) extends infer T extends object ? { [K in keyof T]: { [P in keyof T as P extends K ? P : never]: T[P] } & { [P in keyof T as P extends K ? never : P]?: never } }[keyof T] & object : never)) & ((({
	includeRecordings: boolean,
} & {
	include_recordings: boolean,
}) extends infer T extends object ? { [K in keyof T]: { [P in keyof T as P extends K ? P : never]: T[P] } & { [P in keyof T as P extends K ? never : P]?: never } }[keyof T] & object : never)) & ((({
	entryCount: number,
} & {
	entry_count: number,
}) extends infer T extends object ? { [K in keyof T]: { [P in keyof T as P extends K ? P : never]: T[P] } & { [P in keyof T as P extends K ? never : P]?: never } }[keyof T] & object : never)) & ((({
	meetingCount: number,
} & {
	meeting_count: number,
}) extends infer T extends object ? { [K in keyof T]: { [P in keyof T as P extends K ? P : never]: T[P] } & { [P in keyof T as P extends K ? never : P]?: never } }[keyof T] & object : never)) & ({
	dictionaryCount?: number,
} & {
	dictionary_count?: number,
}) & ((({
	fileCount: number,
} & {
	file_count: number,
}) extends infer T extends object ? { [K in keyof T]: { [P in keyof T as P extends K ? P : never]: T[P] } & { [P in keyof T as P extends K ? never : P]?: never } }[keyof T] & object : never)) & ((({
	totalBytes: number,
} & {
	total_bytes: number,
}) extends infer T extends object ? { [K in keyof T]: { [P in keyof T as P extends K ? P : never]: T[P] } & { [P in keyof T as P extends K ? never : P]?: never } }[keyof T] & object : never)) & ((({
	archiveBytes: number,
} & {
	archive_bytes: number,
}) extends infer T extends object ? { [K in keyof T]: { [P in keyof T as P extends K ? P : never]: T[P] } & { [P in keyof T as P extends K ? never : P]?: never } }[keyof T] & object : never)) & ({
	sizeBytes?: number,
} & {
	size_bytes?: number,
}) & ({
	checksumValid?: boolean,
} & {
	checksum_valid?: boolean,
}) & ({
	sanitizerNotes?: string[],
} & {
	sanitizer_notes?: string[],
}) & ({
	legacyFormat?: boolean,
} & {
	legacy_format?: boolean,
});

/**
 *  Structured result returned by [`inspect_backup`], [`validate_backup`], and [`BackupArchive::create`].
 * 
 *  Serializes with camelCase keys for direct Tauri/UI consumption while accepting both camelCase
 *  and legacy snake_case keys during deserialization.
 */
export type BackupInspection_Serialize = {
	path: string,
	fileName: string,
	kind: BackupKind,
	format: string,
	formatVersion: number,
	createdAt: string,
	appVersion: string,
	schemaVersion: number,
	includeRecordings: boolean,
	entryCount: number,
	meetingCount: number,
	dictionaryCount: number,
	fileCount: number,
	totalBytes: number,
	archiveBytes: number,
	sizeBytes: number,
	checksumValid: boolean,
	sanitizerNotes: string[],
	warnings: string[],
	members: MemberChecksum[],
	legacyFormat: boolean,
};

/**  Recognized backup archive flavor. */
export type BackupKind = 
/**  Native OpenWhisper backup (`.owbackup`, format id `openwhisper-backup`). */
"open_whisper" | 
/**  Legacy FioriVoce backup (`.fvbackup`, format id `fiorivoce-backup`). */
"fiori_voce_legacy";

/**  Relationship between multiple uploaded audio files in a batch. */
export type BatchRelation = "separate" | "sequential" | "custom";

/**  Mirrors `BringBackRemoteDictationsResult` in `ui/src/lib/ipc.ts`. */
export type BringBackRemoteDictationsResult = {
	returned: number,
	message: string,
};

/**  A call app or site and its rule. Mirrors `CallAppRule` in `ui/src/lib/ipc.ts`. */
export type CallAppRule = {
	key: string,
	label: string,
	/**  `default`, `ask`, `always_record` or `dont_offer`. */
	policy: string,
};

/**  What the small call window shows. Mirrors `CallCard` in `ui/src/lib/ipc.ts`. */
export type CallCard = CallCard_Serialize | CallCard_Deserialize;

/**  What the small call window shows. Mirrors `CallCard` in `ui/src/lib/ipc.ts`. */
export type CallCard_Deserialize = { kind: "offer"; id: number; headline: string; 
/**  The meeting's own name, when its window shows one. */
meeting?: string | null; app: string; canAlwaysRecord: boolean; seconds: number } | 
/**  A meeting started by itself. */
{ kind: "started"; app: string } | 
/**  The call ended and the meeting stops in `seconds`. */
{ kind: "ending"; app: string; seconds: number } | 
/**  The meeting has been recording for a while. */
{ kind: "check_in"; minutes: number };

/**  What the small call window shows. Mirrors `CallCard` in `ui/src/lib/ipc.ts`. */
export type CallCard_Serialize = { kind: "offer"; id: number; headline: string; 
/**  The meeting's own name, when its window shows one. */
meeting: string | null; app: string; canAlwaysRecord: boolean; seconds: number } | 
/**  A meeting started by itself. */
{ kind: "started"; app: string } | 
/**  The call ended and the meeting stops in `seconds`. */
{ kind: "ending"; app: string; seconds: number } | 
/**  The meeting has been recording for a while. */
{ kind: "check_in"; minutes: number };

export type Canvas = Canvas_Serialize | Canvas_Deserialize;

export type Canvas_Deserialize = {
	width: number,
	height: number,
	scale: number | null,
	targets: Rect[],
	marks: WalkthroughMark[],
	region?: Rect | null,
	step: number,
};

export type Canvas_Serialize = {
	width: number,
	height: number,
	scale: number | null,
	targets: Rect[],
	marks: WalkthroughMark[],
	region: Rect | null,
	step: number,
};

/**  Mirrors `CaptureRegion` in `ui/src/lib/ipc.ts`. */
export type CaptureRegionInput = {
	x: number,
	y: number,
	width: number,
	height: number,
};

/**
 *  Public status for the live dashboard. Keep physical device identifiers,
 *  OS errors and instantaneous levels off the wire.
 */
export type CaptureStatus = {
	mic_active: boolean,
	loopback_active: boolean,
	mic_available: boolean,
	loopback_available: boolean,
	mic_receiving: boolean,
	loopback_receiving: boolean,
	mic_signal_windows: number,
	loopback_signal_windows: number,
	mic_source_generation: number,
	loopback_source_generation: number,
	dropped_frames: number,
	message: string,
	audio_incomplete: boolean,
	integrity_error: string,
};

export type Changes = Changes_Serialize | Changes_Deserialize;

export type Changes_Deserialize = {
	device?: string | null,
	language?: string | null,
	transcript_style?: string | null,
	compute_type?: string | null,
};

export type Changes_Serialize = {
	device?: string,
	language?: string,
	transcript_style?: string,
	compute_type?: string,
};

export type CheckResult = {
	microphone: Signal,
	microphoneName: string,
	systemAudio: Signal,
};

/**  A named on-demand dictation formatting profile. */
export type CleanupProfile = CleanupProfile_Serialize | CleanupProfile_Deserialize;

/**
 *  Cleanup profiles as Settings and Quick Record show them. Mirrors `CleanupProfileLibrary` in
 *  `ui/src/lib/ipc.ts`.
 */
export type CleanupProfileLibrary = CleanupProfileLibrary_Serialize | CleanupProfileLibrary_Deserialize;

/**
 *  Cleanup profiles as Settings and Quick Record show them. Mirrors `CleanupProfileLibrary` in
 *  `ui/src/lib/ipc.ts`.
 */
export type CleanupProfileLibrary_Deserialize = {
	profiles: CleanupProfile_Deserialize[],
	selectedId: string,
};

/**
 *  Cleanup profiles as Settings and Quick Record show them. Mirrors `CleanupProfileLibrary` in
 *  `ui/src/lib/ipc.ts`.
 */
export type CleanupProfileLibrary_Serialize = {
	profiles: CleanupProfile_Serialize[],
	selectedId: string,
};

/**  A named on-demand dictation formatting profile. */
export type CleanupProfile_Deserialize = {
	id: string,
	name: string,
	instructions: string,
	hotkey?: string,
	use_learned_rules?: boolean,
	/**  Apps and sites whose dictations use this profile by themselves. */
	targets?: string[],
	/**  Tile colour and icon names, kept for the Python app's profile tiles. */
	color?: string,
	icon?: string,
};

/**  A named on-demand dictation formatting profile. */
export type CleanupProfile_Serialize = {
	id: string,
	name: string,
	instructions: string,
	hotkey: string,
	use_learned_rules: boolean,
	/**  Apps and sites whose dictations use this profile by themselves. */
	targets?: string[],
	/**  Tile colour and icon names, kept for the Python app's profile tiles. */
	color?: string,
	icon?: string,
};

export type ClientUsage = {
	name: string,
	words: number,
	requests: number,
	failed_requests: number,
	audio_seconds: number | null,
	host_seconds: number | null,
	decode_audio_seconds: number | null,
	decode_host_seconds: number | null,
	decode_count: number,
};

export type ComputerFolder = ComputerFolder_Serialize | ComputerFolder_Deserialize;

export type ComputerFolder_Deserialize = {
	deviceId: string,
	name: string,
	paired: boolean,
	/**  A former computer's records can belong to exactly one current pairing. */
	assignedTo?: string | null,
	counts: { [key in string]: number },
	custom: boolean,
	folder: string,
	records: number,
	bytes: number,
};

export type ComputerFolder_Serialize = {
	deviceId: string,
	name: string,
	paired: boolean,
	/**  A former computer's records can belong to exactly one current pairing. */
	assignedTo: string | null,
	counts: { [key in string]: number },
	custom: boolean,
	folder: string,
	records: number,
	bytes: number,
};

/**  Category of a hotkey binding participating in conflict detection. */
export type ConflictKind = "standard" | "profile" | "transform" | "action";

export type ControlRequest = ControlRequest_Serialize | ControlRequest_Deserialize;

export type ControlRequest_Deserialize = { op: "inspect" } | { op: "select"; scope: string; family: string; model: string; target: HostModelInfo } | { op: "configure"; scope: string; family: string; model: string; settings: Changes_Deserialize };

export type ControlRequest_Serialize = { op: "inspect" } | { op: "select"; scope: string; family: string; model: string; target: HostModelInfo } | { op: "configure"; scope: string; family: string; model: string; settings: Changes_Serialize };

export type Dependency = Dependency_Serialize | Dependency_Deserialize;

export type Dependency_Deserialize = {
	device?: string,
	label?: string,
	installed?: boolean,
	ready?: boolean,
	installable?: boolean,
	update_required?: boolean,
	update_available?: boolean,
	reason?: string,
	download_bytes?: number,
};

export type Dependency_Serialize = {
	device: string,
	label: string,
	installed: boolean,
	ready: boolean,
	installable: boolean,
	update_required: boolean,
	update_available: boolean,
	reason: string,
	download_bytes: number,
};

/**  Mirrors `AutomationActionItem` in `ui/src/lib/ipc.ts`. */
export type DesktopAction = DesktopAction_Serialize | DesktopAction_Deserialize;

/**  Mirrors `AutomationActionItem` in `ui/src/lib/ipc.ts`. */
export type DesktopAction_Deserialize = {
	id: string,
	name: string,
	kind: string,
	target: string,
	voiceTrigger: string,
	hotkey?: string | null,
	requireConfirmation: boolean,
	enabled: boolean,
};

/**  Mirrors `AutomationActionItem` in `ui/src/lib/ipc.ts`. */
export type DesktopAction_Serialize = {
	id: string,
	name: string,
	kind: string,
	target: string,
	voiceTrigger: string,
	hotkey?: string,
	requireConfirmation: boolean,
	enabled: boolean,
};

/**
 *  The first frame needs only in-memory state. In particular, don't scan installed
 *  components or probe the credential store to retrieve the update warning.
 */
export type DesktopState = DesktopState_Serialize | DesktopState_Deserialize;

/**
 *  The first frame needs only in-memory state. In particular, don't scan installed
 *  components or probe the credential store to retrieve the update warning.
 */
export type DesktopState_Deserialize = {
	info: AppInfo,
	state: DictationState,
	settings: UiAppSettings_Deserialize,
	runtime: UiRuntimeStatus_Deserialize,
	pendingUpdateError?: string | null,
};

/**
 *  The first frame needs only in-memory state. In particular, don't scan installed
 *  components or probe the credential store to retrieve the update warning.
 */
export type DesktopState_Serialize = {
	info: AppInfo,
	state: DictationState,
	settings: UiAppSettings_Serialize,
	runtime: UiRuntimeStatus_Serialize,
	pendingUpdateError: string | null,
};

export type Destination = Destination_Serialize | Destination_Deserialize;

export type Destination_Deserialize = {
	target: string,
	folder: string,
	threadId?: string,
	threadTitle?: string,
	remember?: boolean,
};

export type Destination_Serialize = {
	target: string,
	folder: string,
	threadId: string,
	threadTitle: string,
	remember: boolean,
};

/**  Mirrors `DiagnosticsSummary` in `ui/src/lib/ipc.ts`. */
export type DiagnosticsSummary = DiagnosticsSummary_Serialize | DiagnosticsSummary_Deserialize;

/**  Mirrors `DiagnosticsSummary` in `ui/src/lib/ipc.ts`. */
export type DiagnosticsSummary_Deserialize = {
	version: string,
	platform: string,
	packaged: boolean,
	dataRoot: string,
	dbSizeMb: number | null,
	databaseOpen: boolean,
	schemaVersion: number,
	runtimeReady: boolean,
	stagedRestartsPending: number,
	credentialBackend: string,
	credentialAvailable: boolean,
	installedComponents: string[],
	pendingUpdateError?: string | null,
	bootstrapWarnings: string[],
};

/**  Mirrors `DiagnosticsSummary` in `ui/src/lib/ipc.ts`. */
export type DiagnosticsSummary_Serialize = {
	version: string,
	platform: string,
	packaged: boolean,
	dataRoot: string,
	dbSizeMb: number | null,
	databaseOpen: boolean,
	schemaVersion: number,
	runtimeReady: boolean,
	stagedRestartsPending: number,
	credentialBackend: string,
	credentialAvailable: boolean,
	installedComponents: string[],
	pendingUpdateError: string | null,
	bootstrapWarnings: string[],
};

/**  Top-level dictation lifecycle state machine. */
export type DictationState = "idle" | "recording" | "transcribing" | "cleaning_up" | "pasting";

/**  Mirrors `DismissGpuCrashOfferResult` in `ui/src/lib/ipc.ts`. */
export type DismissGpuCrashOfferResult = {
	switched: boolean,
	runtime: string,
};

/**  Mirrors `DownloadAndApplyUpdateResult` in `ui/src/lib/ipc.ts`. */
export type DownloadAndApplyUpdateResult = DownloadAndApplyUpdateResult_Serialize | DownloadAndApplyUpdateResult_Deserialize;

/**  Mirrors `DownloadAndApplyUpdateResult` in `ui/src/lib/ipc.ts`. */
export type DownloadAndApplyUpdateResult_Deserialize = {
	started: boolean,
	transactionId?: string | null,
	message: string,
};

/**  Mirrors `DownloadAndApplyUpdateResult` in `ui/src/lib/ipc.ts`. */
export type DownloadAndApplyUpdateResult_Serialize = {
	started: boolean,
	transactionId?: string,
	message: string,
};

/**  Mirrors `DownloadComponentResult` in `ui/src/lib/ipc.ts`. */
export type DownloadComponentResult = {
	started: boolean,
	status: string,
	message: string,
};

export type Engine = {
	family: string,
	model: string,
	label: string,
	device: string,
	compute_type: string,
	available: boolean,
	gpu: string,
	memory_mib: number,
};

export type EngineControls = EngineControls_Serialize | EngineControls_Deserialize;

export type EngineControls_Deserialize = {
	scope: string,
	host: string,
	engine: HostModelInfo,
	available: boolean,
	device: string,
	compute_type: string,
	models: HostModelInfo[],
	runtime: Runtime_Deserialize,
	can_configure: boolean,
	can_manage: boolean,
};

export type EngineControls_Serialize = {
	scope: string,
	host: string,
	engine: HostModelInfo,
	available: boolean,
	device: string,
	compute_type: string,
	models: HostModelInfo[],
	runtime: Runtime_Serialize,
	can_configure: boolean,
	can_manage: boolean,
};

/**  External reference link attached to a [`RecordAnnotation`]. */
export type ExternalRef = ExternalRef_Serialize | ExternalRef_Deserialize;

/**  External reference link attached to a [`RecordAnnotation`]. */
export type ExternalRef_Deserialize = {
	system: string,
	id: string,
	label?: string | null,
	url?: string | null,
};

/**  External reference link attached to a [`RecordAnnotation`]. */
export type ExternalRef_Serialize = {
	system: string,
	id: string,
	label?: string,
	url?: string,
};

export type FeatureStats = {
	/**  `meetings`, `files`, `walkthroughs` or `commands`. */
	key: string,
	count: number,
	seconds: number | null,
	words: number,
	shots: number,
	/**  `count` per bar of the period's chart, oldest first. */
	trend: number[],
};

/**  Kind of saved text filter. */
export type FilterKind = "http" | "program";

/**  Pipeline stage where a text filter executes. */
export type FilterStage = "before_cleanup" | "after_cleanup";

/**  Finalization status embedded inside `MeetingState`. */
export type FinalizationDocument = FinalizationDocument_Serialize | FinalizationDocument_Deserialize;

/**  Finalization status embedded inside `MeetingState`. */
export type FinalizationDocument_Deserialize = {
	/**  `"idle"`, `"running"`, `"complete"`, `"incomplete"`, `"failed"`. */
	status: string,
	headline: string,
	detail: string,
	steps?: FinalizationStepState[],
	updated_at?: string,
};

/**  Finalization status embedded inside `MeetingState`. */
export type FinalizationDocument_Serialize = {
	/**  `"idle"`, `"running"`, `"complete"`, `"incomplete"`, `"failed"`. */
	status: string,
	headline: string,
	detail: string,
	steps: FinalizationStepState[],
	updated_at: string,
};

/**  One step inside a meeting's post-meeting finalization checklist. */
export type FinalizationStepState = {
	key: string,
	label: string,
	detail: string,
	/**  `"pending"`, `"running"`, `"done"`, `"skipped"`, `"failed"`. */
	status: string,
};

/**  A hook to save. New ones have an empty `id`. */
export type HookItem = HookItem_Serialize | HookItem_Deserialize;

/**  A hook to save. New ones have an empty `id`. */
export type HookItem_Deserialize = { kind: "webhook"; item: WebhookConfig_Deserialize } | { kind: "program"; item: ProgramHookConfig_Deserialize } | { kind: "filter"; item: TextFilterConfig_Deserialize };

/**  A hook to save. New ones have an empty `id`. */
export type HookItem_Serialize = { kind: "webhook"; item: WebhookConfig_Serialize } | { kind: "program"; item: ProgramHookConfig_Serialize } | { kind: "filter"; item: TextFilterConfig_Serialize };

export type HookKind = "webhook" | "program" | "filter";

/**  One delivery or run, newest first in [`HooksState::recent`]. */
export type HookResult = {
	at: string,
	ok: boolean,
	message: string,
};

/**  Mirrors `HooksState` in `ui/src/lib/ipc.ts`. */
export type HooksState = HooksState_Serialize | HooksState_Deserialize;

/**  Mirrors `HooksState` in `ui/src/lib/ipc.ts`. */
export type HooksState_Deserialize = {
	webhooks: WebhookConfig_Deserialize[],
	programs: ProgramHookConfig_Deserialize[],
	filters: TextFilterConfig_Deserialize[],
	/**  `(type, what happened)`. */
	event_types: ([string, string])[],
	recent: { [key in string]: HookResult[] },
};

/**  Mirrors `HooksState` in `ui/src/lib/ipc.ts`. */
export type HooksState_Serialize = {
	webhooks: WebhookConfig_Serialize[],
	programs: ProgramHookConfig_Serialize[],
	filters: TextFilterConfig_Serialize[],
	/**  `(type, what happened)`. */
	event_types: ([string, string])[],
	recent: { [key in string]: HookResult[] },
};

export type HostFolderChange = HostFolderChange_Serialize | HostFolderChange_Deserialize;

export type HostFolderChange_Deserialize = {
	deviceId?: string | null,
	path: string,
	moveExisting: boolean,
};

export type HostFolderChange_Serialize = {
	deviceId: string | null,
	path: string,
	moveExisting: boolean,
};

/**
 *  The settings screen includes paired computers before their first upload and
 *  former computers with records. Device credentials never leave the host.
 */
export type HostFolderState = HostFolderState_Serialize | HostFolderState_Deserialize;

/**
 *  The settings screen includes paired computers before their first upload and
 *  former computers with records. Device credentials never leave the host.
 */
export type HostFolderState_Deserialize = {
	main: string,
	computers: ComputerFolder_Deserialize[],
	moved: number,
};

/**
 *  The settings screen includes paired computers before their first upload and
 *  former computers with records. Device credentials never leave the host.
 */
export type HostFolderState_Serialize = {
	main: string,
	computers: ComputerFolder_Serialize[],
	moved: number,
};

export type HostJob = "text_cleanup" | "fast_judgments" | "walkthrough_writeup" | "meeting_ai";

/**  Summary of an engine model advertised by the host in `ready`. */
export type HostModelInfo = {
	family: string,
	model: string,
	label: string,
};

export type HostPeriodStats = HostPeriodStats_Serialize | HostPeriodStats_Deserialize;

export type HostPeriodStats_Deserialize = {
	key: string,
	days?: number | null,
	words: number,
	previous_words?: number | null,
	requests: number,
	previous_requests?: number | null,
	failed_requests: number,
	transcriptions: number,
	ai_requests: number,
	audio_seconds: number | null,
	host_seconds: number | null,
	decode_audio_seconds: number | null,
	decode_host_seconds: number | null,
	decode_count: number,
	/**  `words` or `requests`: what `bars` and `grid` count. */
	bars_unit: string,
	bars: ([string, number])[],
	/**  By weekday (Monday first), then hour. */
	grid: number[][],
	top_clients: ClientUsage[],
	service_shares: ([string, number])[],
	engine_shares: ([string, number])[],
	language_shares: ([string, number])[],
	services: HostServiceStats[],
};

export type HostPeriodStats_Serialize = {
	key: string,
	days: number | null,
	words: number,
	previous_words: number | null,
	requests: number,
	previous_requests: number | null,
	failed_requests: number,
	transcriptions: number,
	ai_requests: number,
	audio_seconds: number | null,
	host_seconds: number | null,
	decode_audio_seconds: number | null,
	decode_host_seconds: number | null,
	decode_count: number,
	/**  `words` or `requests`: what `bars` and `grid` count. */
	bars_unit: string,
	bars: ([string, number])[],
	/**  By weekday (Monday first), then hour. */
	grid: number[][],
	top_clients: ClientUsage[],
	service_shares: ([string, number])[],
	engine_shares: ([string, number])[],
	language_shares: ([string, number])[],
	services: HostServiceStats[],
};

export type HostServiceStats = {
	key: string,
	count: number,
	words: number,
	audio_seconds: number | null,
	host_seconds: number | null,
	failed: number,
	/**  Requests per bar of the period's chart, oldest first. */
	trend: number[],
};

/**  Host statistics as the Stats window and Host mode show them. Mirrors `HostStats`. */
export type HostStatsInfo = HostStatsInfo_Serialize | HostStatsInfo_Deserialize;

/**  Host statistics as the Stats window and Host mode show them. Mirrors `HostStats`. */
export type HostStatsInfo_Deserialize = {
	summary: HostStatsSummary_Deserialize,
	/**  The latest work, newest first. */
	recent: HostWorkRow[],
};

/**  Host statistics as the Stats window and Host mode show them. Mirrors `HostStats`. */
export type HostStatsInfo_Serialize = {
	summary: HostStatsSummary_Serialize,
	/**  The latest work, newest first. */
	recent: HostWorkRow[],
};

export type HostStatsSummary = HostStatsSummary_Serialize | HostStatsSummary_Deserialize;

export type HostStatsSummary_Deserialize = {
	words_all_time: number,
	requests_all_time: number,
	audio_seconds_all_time: number | null,
	host_seconds_all_time: number | null,
	entries: number,
	client_count: number,
	day_streak: number,
	longest_streak: number,
	served_today: boolean,
	first_day?: string | null,
	activity_unit: string,
	activity: ([string, number])[],
	periods: HostPeriodStats_Deserialize[],
};

export type HostStatsSummary_Serialize = {
	words_all_time: number,
	requests_all_time: number,
	audio_seconds_all_time: number | null,
	host_seconds_all_time: number | null,
	entries: number,
	client_count: number,
	day_streak: number,
	longest_streak: number,
	served_today: boolean,
	first_day: string | null,
	activity_unit: string,
	activity: ([string, number])[],
	periods: HostPeriodStats_Serialize[],
};

/**  What one paired computer keeps here. Mirrors `HostStorage` in `ui/src/lib/ipc.ts`. */
export type HostStorage = {
	deviceId: string,
	name: string,
	records: number,
	bytes: number,
};

/**  One piece of work, for a list of the latest. */
export type HostWorkRow = {
	at: string,
	kind: string,
	client: string,
	audio_seconds: number | null,
	host_seconds: number | null,
	success: boolean,
};

export type HostedKind = "dictation" | "meeting";

/**  Mirrors `HotkeyConflictItem` in `ui/src/lib/ipc.ts`. */
export type HotkeyConflictItem = HotkeyConflictItem_Serialize | HotkeyConflictItem_Deserialize;

/**  Mirrors `HotkeyConflictItem` in `ui/src/lib/ipc.ts`. */
export type HotkeyConflictItem_Deserialize = {
	severity: string,
	message: string,
	conflictsWith?: string | null,
};

/**  Mirrors `HotkeyConflictItem` in `ui/src/lib/ipc.ts`. */
export type HotkeyConflictItem_Serialize = {
	severity: string,
	message: string,
	conflictsWith?: string,
};

/**  Mirrors `HotkeyConflictResult` in `ui/src/lib/ipc.ts`. */
export type HotkeyConflictResult = HotkeyConflictResult_Serialize | HotkeyConflictResult_Deserialize;

/**  Mirrors `HotkeyConflictResult` in `ui/src/lib/ipc.ts`. */
export type HotkeyConflictResult_Deserialize = {
	normalized: string,
	valid: boolean,
	conflicts: HotkeyConflictItem_Deserialize[],
};

/**  Mirrors `HotkeyConflictResult` in `ui/src/lib/ipc.ts`. */
export type HotkeyConflictResult_Serialize = {
	normalized: string,
	valid: boolean,
	conflicts: HotkeyConflictItem_Serialize[],
};

export type ImportFolders = ImportFolders_Serialize | ImportFolders_Deserialize;

export type ImportFolders_Deserialize = {
	recordings?: string | null,
	meetings?: string | null,
	captures?: string | null,
};

export type ImportFolders_Serialize = {
	recordings: string | null,
	meetings: string | null,
	captures: string | null,
};

/**  Mirrors `import_openwhisper_data` return shape in `ui/src/lib/ipc.ts`. */
export type ImportOpenWhisperDataResponse = {
	importedEntries: number,
	importedMeetings: number,
	importedDictionary: number,
	warnings: string[],
};

export type ImportPreview = ImportPreview_Serialize | ImportPreview_Deserialize;

export type ImportPreview_Deserialize = {
	historyEntries: number,
	suggestedFolders: ImportFolders_Deserialize,
};

export type ImportPreview_Serialize = {
	historyEntries: number,
	suggestedFolders: ImportFolders_Serialize,
};

/**  Mirrors `InstalledAgentInfo` in `ui/src/lib/ipc.ts`. */
export type InstalledAgentInfo = InstalledAgentInfo_Serialize | InstalledAgentInfo_Deserialize;

/**  Mirrors `InstalledAgentInfo` in `ui/src/lib/ipc.ts`. */
export type InstalledAgentInfo_Deserialize = {
	id: string,
	name: string,
	available: boolean,
	version?: string | null,
	models: string[],
};

/**  Mirrors `InstalledAgentInfo` in `ui/src/lib/ipc.ts`. */
export type InstalledAgentInfo_Serialize = {
	id: string,
	name: string,
	available: boolean,
	version?: string,
	models: string[],
};

/**  Mirrors `InstalledPlugin` in `ui/src/lib/ipc.ts`. */
export type InstalledPlugin = {
	/**  Its latest calls since the app started, newest first. */
	runs: PluginRun[],
} & Plugin;

export type Job = Job_Serialize | Job_Deserialize;

export type Job_Deserialize = {
	state?: string,
	family?: string,
	model?: string,
	label?: string,
	device?: string,
	done?: number,
	total?: number,
	error?: string,
};

export type Job_Serialize = {
	state: string,
	family: string,
	model: string,
	label: string,
	device: string,
	done: number,
	total: number,
	error: string,
};

export type Kind = "secret" | "user" | "file" | "computer" | "device" | "address" | "custom";

/**
 *  Live UI actions target stable shot IDs. Undo always targets the last
 *  capture still on the board, wherever it was moved.
 */
export type LiveBoardEdit = { action: "undo" } | { action: "remove"; shotId: string } | { action: "up"; shotId: string } | { action: "down"; shotId: string };

export type LogDay = {
	day: string,
	records: number,
	problems: number,
	warnings: number,
	errors: number,
	bytes: number,
	problemBytes: number,
};

export type LogFilter = LogFilter_Serialize | LogFilter_Deserialize;

export type LogFilter_Deserialize = {
	/**  Single day for previous clients, or "latest" on first open. */
	day?: string,
	days?: string[],
	/**  "warnings" includes errors. "warnings_only" excludes them. */
	level?: string,
	search?: string,
	crash?: boolean,
};

export type LogFilter_Serialize = {
	/**  Single day for previous clients, or "latest" on first open. */
	day: string,
	days: string[],
	/**  "warnings" includes errors. "warnings_only" excludes them. */
	level: string,
	search: string,
	crash: boolean,
};

export type LogPage = LogPage_Serialize | LogPage_Deserialize;

export type LogPage_Deserialize = {
	/**  Newest first. The viewer displays them chronologically and scrolls to the end. */
	records: LogRecord[],
	matched: number,
	bytes: number,
	days: LogDay[],
	truncated: boolean,
	crashBytes: number,
	crashCount: number,
	crashText?: string | null,
};

export type LogPage_Serialize = {
	/**  Newest first. The viewer displays them chronologically and scrolls to the end. */
	records: LogRecord[],
	matched: number,
	bytes: number,
	days: LogDay[],
	truncated: boolean,
	crashBytes: number,
	crashCount: number,
	crashText: string | null,
};

export type LogRecord = {
	day: string,
	time: string,
	level: string,
	area: string,
	message: string,
	raw: string,
};

/**  JavaScript indexes strings in UTF-16 code units. */
export type Mark = {
	start: number,
	end: number,
	kind: Kind,
};

/**
 *  The webview receives a masked preview. The clipboard copy is formatted
 *  from the active listener's credential at the time the user presses Copy.
 */
export type McpSetupKind = "prompt" | "claude" | "cursor" | "chatgpt" | "token";

export type MediaInfo = {
	durationSec: number | null,
	sampleRate: number,
	channels: number,
	fileSizeBytes: number,
};

/**
 *  A local listener and its grants are independent. A saved switch or a
 *  paired read-only session is insufficient for posting notes.
 */
export type MeetingAgentAccess = {
	running: boolean,
	url: string,
	writes: boolean,
	liveEvents: boolean,
};

export type MeetingAgentAction = { kind: "copy_prompt" } | { kind: "allow_writes" } | { kind: "disable_writes" } | { kind: "enable_and_copy"; confirmedUrl: string; includeConnection: boolean };

export type MeetingAnnotationEdit = { action: "save"; summary: string; notes: string; tags: string[] } | { action: "clear" };

/**  Mirrors `MeetingCustomReport` in `ui/src/lib/ipc.ts`. */
export type MeetingCustomReport = {
	reportId: string,
	status: string,
	title: string,
	markdown: string,
};

export type MeetingDashboardEndpointStatus = MeetingDashboardEndpointStatus_Serialize | MeetingDashboardEndpointStatus_Deserialize;

export type MeetingDashboardEndpointStatus_Deserialize = {
	running: boolean,
	hostUrl?: string | null,
	guestUrl?: string | null,
};

export type MeetingDashboardEndpointStatus_Serialize = {
	running: boolean,
	hostUrl?: string,
	guestUrl?: string,
};

export type MeetingDashboardLinks = {
	hostUrl: string,
	guestUrl: string,
};

/**  Mirrors `MeetingExportOutcome` in `ui/src/lib/ipc.ts`. */
export type MeetingExportOutcome = MeetingExportOutcome_Serialize | MeetingExportOutcome_Deserialize;

/**  Mirrors `MeetingExportOutcome` in `ui/src/lib/ipc.ts`. */
export type MeetingExportOutcome_Deserialize = {
	meetingId: string,
	format: string,
	outputPath: string,
	fileName: string,
	bytesWritten: number,
	content?: string | null,
};

/**  Mirrors `MeetingExportOutcome` in `ui/src/lib/ipc.ts`. */
export type MeetingExportOutcome_Serialize = {
	meetingId: string,
	format: string,
	outputPath: string,
	fileName: string,
	bytesWritten: number,
	content: string | null,
};

/**  A change to one line of a finished meeting's transcript. */
export type MeetingLineEdit = MeetingLineEdit_Serialize | MeetingLineEdit_Deserialize;

/**  A change to one line of a finished meeting's transcript. */
export type MeetingLineEdit_Deserialize = {
	id?: string,
	text?: string | null,
	/**  The name of whoever said it, new or already in the meeting. */
	speaker?: string | null,
};

/**  A change to one line of a finished meeting's transcript. */
export type MeetingLineEdit_Serialize = {
	id: string,
	text: string | null,
	/**  The name of whoever said it, new or already in the meeting. */
	speaker: string | null,
};

/**  Meeting Mode needs a one-time acknowledgement on preview and unsupported desktops. */
export type MeetingModeNotice = "linux_preview" | "unsupported";

/**  Mirrors `MeetingQuestionAnswer` in `ui/src/lib/ipc.ts`. */
export type MeetingQuestionAnswer = {
	answer: string,
	citations: string[],
};

export type MeetingScreenshot = {
	id: string,
	seconds: number,
};

export type MeetingServices = {
	notes: boolean,
	speakers: boolean,
};

/**  Mirrors `MeetingUpdatePatch.renameSpeaker` in `ui/src/lib/ipc.ts`. */
export type MeetingSpeakerRename = {
	from: string,
	to: string,
};

/**  Mirrors `MeetingUpdatePatch` in `ui/src/lib/ipc.ts`. */
export type MeetingUpdatePatch = MeetingUpdatePatch_Serialize | MeetingUpdatePatch_Deserialize;

/**  Mirrors `MeetingUpdatePatch` in `ui/src/lib/ipc.ts`. */
export type MeetingUpdatePatch_Deserialize = {
	readerEdit?: ReaderEdit_Deserialize | null,
	title?: string | null,
	addLiveNote?: string | null,
	meetingBrief?: string | null,
	notes?: string | null,
	renameSpeaker?: MeetingSpeakerRename | null,
	editLine?: MeetingLineEdit_Deserialize | null,
};

/**  Mirrors `MeetingUpdatePatch` in `ui/src/lib/ipc.ts`. */
export type MeetingUpdatePatch_Serialize = {
	readerEdit: ReaderEdit_Serialize | null,
	title: string | null,
	addLiveNote: string | null,
	meetingBrief: string | null,
	notes: string | null,
	renameSpeaker: MeetingSpeakerRename | null,
	editLine: MeetingLineEdit_Serialize | null,
};

/**  Per-member checksum record stored in `manifest.json` and returned in [`BackupInspection`]. */
export type MemberChecksum = {
	path: string,
	size: number,
	sha256: string,
};

/**  Mirrors `MicTestStartResult` in `ui/src/lib/ipc.ts`. */
export type MicTestStartResult = {
	active: boolean,
	deviceName: string,
};

/**  Mirrors `MicTestStopResult` in `ui/src/lib/ipc.ts`. */
export type MicTestStopResult = {
	stopped: boolean,
};

export type Model = Model_Serialize | Model_Deserialize;

/**
 *  Only display fields cross IPC. Component paths, URLs and pairing details
 *  must stay on the host, including when talking to an older Python service.
 */
export type ModelCatalog = ModelCatalog_Serialize | ModelCatalog_Deserialize;

/**
 *  Only display fields cross IPC. Component paths, URLs and pairing details
 *  must stay on the host, including when talking to an older Python service.
 */
export type ModelCatalog_Deserialize = {
	scope: string,
	host: string,
	models: Model_Deserialize[],
	engine_by_backend: { [key in string]: string },
	download: Job_Deserialize,
	installation: Job_Deserialize,
	engine: Engine,
	engine_loading: boolean,
	can_select: boolean,
	can_install_runtime: boolean,
};

/**
 *  Only display fields cross IPC. Component paths, URLs and pairing details
 *  must stay on the host, including when talking to an older Python service.
 */
export type ModelCatalog_Serialize = {
	scope: string,
	host: string,
	models: Model_Serialize[],
	engine_by_backend: { [key in string]: string },
	download: Job_Serialize,
	installation: Job_Serialize,
	engine: Engine,
	engine_loading: boolean,
	can_select: boolean,
	can_install_runtime: boolean,
};

export type ModelRequest = ModelRequest_Serialize | ModelRequest_Deserialize;

export type ModelRequest_Deserialize = { op: "model_catalog"; scope?: string | null } | { op: "download_model"; scope: string; family: string; model: string } | { op: "install_runtime"; scope: string; family: string; model: string; device: string } | { op: "select_model"; scope: string; family: string; model: string; device?: string | null };

export type ModelRequest_Serialize = { op: "model_catalog"; scope: string | null } | { op: "download_model"; scope: string; family: string; model: string } | { op: "install_runtime"; scope: string; family: string; model: string; device: string } | { op: "select_model"; scope: string; family: string; model: string; device: string | null };

export type Model_Deserialize = {
	family?: string,
	model?: string,
	label?: string,
	cached?: boolean,
	runtime_ready?: boolean,
	download_size?: string,
	selected_device?: string,
	dependencies?: Dependency_Deserialize[],
};

export type Model_Serialize = {
	family: string,
	model: string,
	label: string,
	cached: boolean,
	runtime_ready: boolean,
	download_size: string,
	selected_device: string,
	dependencies: Dependency_Serialize[],
};

/**  How many items moved. */
export type MoveReport = {
	recordings: number,
	meetings: number,
	captures: number,
};

/**  Mirrors RemoteDiscoveredHost in the desktop IPC. */
export type NearbyHost = {
	id: string,
	name: string,
	address: string,
	viaTailscale: boolean,
	engineLabel: string,
	compatible: boolean,
	latencyMs: number,
	approval: boolean,
	canPairWithoutCode: boolean,
};

export type PairedMeeting = PairedMeeting_Serialize | PairedMeeting_Deserialize;

export type PairedMeeting_Deserialize = {
	detail: UiMeetingDetail_Deserialize,
	hasAudio: boolean,
};

export type PairedMeeting_Serialize = {
	detail: UiMeetingDetail_Serialize,
	hasAudio: boolean,
};

export type PairedRecordList = PairedRecordList_Serialize | PairedRecordList_Deserialize;

export type PairedRecordList_Deserialize = {
	scope: string,
	host: string,
	dictations: UiHistoryEntry_Deserialize[],
	meetings: UiMeetingSummary_Deserialize[],
	recordings: string[],
};

export type PairedRecordList_Serialize = {
	scope: string,
	host: string,
	dictations: UiHistoryEntry_Serialize[],
	meetings: UiMeetingSummary_Serialize[],
	recordings: string[],
};

export type PeriodStats = PeriodStats_Serialize | PeriodStats_Deserialize;

export type PeriodStats_Deserialize = {
	key: string,
	days?: number | null,
	words: number,
	/**  Words in as many days just before, or `None` for all time. */
	previous_words?: number | null,
	dictations: number,
	average_wpm: number | null,
	/**  Minutes typing these words would have taken, less saying them. */
	minutes_saved: number | null,
	words_cleaned_up: number,
	top_apps: ([string, number])[],
	bars: ([string, number])[],
	/**  By weekday (Monday first), then hour. */
	grid: number[][],
	languages: ([string, number])[],
	features: FeatureStats[],
};

export type PeriodStats_Serialize = {
	key: string,
	days: number | null,
	words: number,
	/**  Words in as many days just before, or `None` for all time. */
	previous_words: number | null,
	dictations: number,
	average_wpm: number | null,
	/**  Minutes typing these words would have taken, less saying them. */
	minutes_saved: number | null,
	words_cleaned_up: number,
	top_apps: ([string, number])[],
	bars: ([string, number])[],
	/**  By weekday (Monday first), then hour. */
	grid: number[][],
	languages: ([string, number])[],
	features: FeatureStats[],
};

export type Phase = "mounted" | "painted" | "failed";

/**  An installed copy of a plugin. */
export type Plugin = {
	id: string,
	name: string,
	version: string,
	description: string,
	/**  Filter stages and event names that run it. */
	triggers: string[],
	options: { [key in string]: PluginOption },
	/**  Smallest and largest value of a number option. */
	ranges: { [key in string]: [number, number] },
	source: string,
	/**  Where it came from: a GitHub link, or "Local file". */
	origin: string,
	/**  SHA-256 of `source`, which the user's approval is tied to. */
	digest: string,
	enabled: boolean,
};

/**  What to do to an installed plugin. Mirrors `PluginChange`. */
export type PluginChange = { kind: "turn_on" } | { kind: "turn_off" } | { kind: "options"; options: { [key in string]: PluginOption } } | { kind: "remove" };

/**  A setting a plugin offers. */
export type PluginOption = boolean | number | string;

/**  One call of a plugin, for the list in its details. */
export type PluginRun = {
	at: string,
	trigger: string,
	elapsed_ms: number,
	result: string,
	ok: boolean,
};

/**  Mirrors `PluginsState` in `ui/src/lib/ipc.ts`. */
export type PluginsState = {
	plugins: InstalledPlugin[],
	/**  Paused for this launch by `OPENWHISPER_DISABLE_PLUGINS`. */
	paused: boolean,
};

/**  Floating-point 2D point in logical pixels. */
export type PointF = {
	x: number | null,
	y: number | null,
};

export type Preview = {
	id: number,
	counts: Partial<{ [key in Kind]: number }>,
	options: ReviewOptions,
	text: string,
	marks: Mark[],
	shown: number,
	total: number,
	bytes: number,
	truncated: boolean,
};

/**  A saved program hook (Settings > Hooks). */
export type ProgramHookConfig = ProgramHookConfig_Serialize | ProgramHookConfig_Deserialize;

/**  A saved program hook (Settings > Hooks). */
export type ProgramHookConfig_Deserialize = {
	id: string,
	name: string,
	program: string,
	args?: string[],
	events?: string[],
	enabled?: boolean,
	timeout_s?: number,
};

/**  A saved program hook (Settings > Hooks). */
export type ProgramHookConfig_Serialize = {
	id: string,
	name: string,
	program: string,
	args: string[],
	events: string[],
	enabled: boolean,
	timeout_s: number,
};

export type Project = {
	id: string,
	title: string,
	folder: string,
};

/**
 *  Apply a prompt choice and any accompanying library edit to the same
 *  settings snapshot. The user's words survive deletion of their preset.
 */
export type PromptEdit = PromptEdit_Serialize | PromptEdit_Deserialize;

/**
 *  Apply a prompt choice and any accompanying library edit to the same
 *  settings snapshot. The user's words survive deletion of their preset.
 */
export type PromptEdit_Deserialize = { action: "use"; instructions: string } | { action: "save"; name: string; instructions: string; preserve_prompt?: boolean } | { action: "delete"; id: string };

/**
 *  Apply a prompt choice and any accompanying library edit to the same
 *  settings snapshot. The user's words survive deletion of their preset.
 */
export type PromptEdit_Serialize = { action: "use"; instructions: string } | { action: "save"; name: string; instructions: string; preserve_prompt: boolean } | { action: "delete"; id: string };

export type PromptState = {
	styles: WriteUpStyle[],
	instructions: string,
};

export type PruneReport = {
	removed: string[],
	skipped: number,
};

export type ReaderEdit = ReaderEdit_Serialize | ReaderEdit_Deserialize;

export type ReaderEdit_Deserialize = {
	revision?: string,
	title?: string | null,
	notes?: string | null,
	speakers?: ReaderSpeaker_Deserialize[],
	lines?: ReaderLine_Deserialize[],
};

export type ReaderEdit_Serialize = {
	revision: string,
	title: string | null,
	notes: string | null,
	speakers: ReaderSpeaker_Serialize[],
	lines: ReaderLine_Serialize[],
};

/**  Formats supported by Save in the desktop reader. */
export type ReaderFormat = "md" | "txt" | "html" | "pdf";

export type ReaderLine = ReaderLine_Serialize | ReaderLine_Deserialize;

export type ReaderLine_Deserialize = {
	id?: string,
	text?: string | null,
	speaker?: string | null,
	useChannel?: boolean,
};

export type ReaderLine_Serialize = {
	id: string,
	text: string | null,
	speaker: string | null,
	useChannel: boolean,
};

/**
 *  Notes and saved reports for the desktop reader. The transcript already
 *  travels in the detail payload and the brief also belongs on its own page.
 */
export type ReaderReport = {
	brief: string,
	markdown: string,
};

export type ReaderSpeaker = ReaderSpeaker_Serialize | ReaderSpeaker_Deserialize;

export type ReaderSpeaker_Deserialize = {
	/**  Missing for a participant the user just added. */
	key?: string | null,
	name: string,
};

export type ReaderSpeaker_Serialize = {
	/**  Missing for a participant the user just added. */
	key?: string,
	name: string,
};

/**  Reasoning / thinking effort level for cleanup and meeting AI models. */
export type ReasoningEffort = "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra";

/**  Structured user or agent metadata attached to a transcription, meeting, or walkthrough. */
export type RecordAnnotation = RecordAnnotation_Serialize | RecordAnnotation_Deserialize;

/**  Structured user or agent metadata attached to a transcription, meeting, or walkthrough. */
export type RecordAnnotation_Deserialize = {
	recordKind: string,
	recordId: string,
	summary?: string | null,
	notes?: string | null,
	tags: string[],
	externalRefs: ExternalRef_Deserialize[],
	author?: string | null,
	updatedAt: string,
};

/**  Structured user or agent metadata attached to a transcription, meeting, or walkthrough. */
export type RecordAnnotation_Serialize = {
	recordKind: string,
	recordId: string,
	summary: string | null,
	notes: string | null,
	tags: string[],
	externalRefs: ExternalRef_Serialize[],
	author: string | null,
	updatedAt: string,
};

/**  The two actions the Hotkeys page can test without recording. */
export type RecordingShortcut = "record_toggle" | "cancel";

/**  Mirrors `RecoverableMeeting` in `ui/src/lib/ipc.ts`. */
export type RecoverableMeeting = {
	id: string,
	title: string,
	startedAt: string,
	spoolPath: string,
	audioBytes: number,
};

/**  Half-open integer rectangle `[x, x + width) × [y, y + height)`. */
export type Rect = {
	x: number,
	y: number,
	width: number,
	height: number,
};

export type RemoteActivity = {
	busy: boolean,
	waitingForRoom: boolean,
	replies: number,
};

/**  Mirrors `RemoteConnectedClient` in `ui/src/lib/ipc.ts`. */
export type RemoteConnectedClient = {
	id: string,
	name: string,
	address: string,
	connectedSince: string,
	online: boolean,
};

export type RemoteHostEndpointStatus = RemoteHostEndpointStatus_Serialize | RemoteHostEndpointStatus_Deserialize;

export type RemoteHostEndpointStatus_Deserialize = {
	running: boolean,
	url: string,
	fingerprint?: string | null,
};

export type RemoteHostEndpointStatus_Serialize = {
	running: boolean,
	url: string,
	fingerprint?: string,
};

/**  An open invite. Mirrors `RemoteInvite` in `ui/src/lib/ipc.ts`. */
export type RemoteInviteInfo = {
	/**  The web page that sets another computer up. */
	page: string,
	/**  The same as a link, for a computer that has OpenWhisper. */
	link: string,
	code: string,
	/**  `page` as an SVG picture. */
	qr: string,
	expiresAt: string,
};

/**  What an invite would do, for the user to agree to. Mirrors `RemoteInvitePreview`. */
export type RemoteInvitePreview = RemoteInvitePreview_Serialize | RemoteInvitePreview_Deserialize;

/**  What an invite would do, for the user to agree to. Mirrors `RemoteInvitePreview`. */
export type RemoteInvitePreview_Deserialize = {
	hostName: string,
	address: string,
	fingerprint: string,
	/**  The host this computer is paired with now, when accepting would replace it. */
	replaces?: string | null,
};

/**  What an invite would do, for the user to agree to. Mirrors `RemoteInvitePreview`. */
export type RemoteInvitePreview_Serialize = {
	hostName: string,
	address: string,
	fingerprint: string,
	/**  The host this computer is paired with now, when accepting would replace it. */
	replaces: string | null,
};

/**  One job the paired host could do. Mirrors `RemoteJob` in `ui/src/lib/ipc.ts`. */
export type RemoteJobInfo = RemoteJobInfo_Serialize | RemoteJobInfo_Deserialize;

/**  One job the paired host could do. Mirrors `RemoteJob` in `ui/src/lib/ipc.ts`. */
export type RemoteJobInfo_Deserialize = {
	id: HostJob,
	onHost: boolean,
	runsHere: boolean,
	/**  Sharing and provider readiness are separate in Python's greeting. */
	offered: boolean,
	available?: boolean | null,
	/**  What answers there, such as "Ollama · small". */
	with: string,
};

/**  One job the paired host could do. Mirrors `RemoteJob` in `ui/src/lib/ipc.ts`. */
export type RemoteJobInfo_Serialize = {
	id: HostJob,
	onHost: boolean,
	runsHere: boolean,
	/**  Sharing and provider readiness are separate in Python's greeting. */
	offered: boolean,
	available: boolean | null,
	/**  What answers there, such as "Ollama · small". */
	with: string,
};

/**  Mirrors `RemoteJobs` in `ui/src/lib/ipc.ts`. */
export type RemoteJobsInfo = RemoteJobsInfo_Serialize | RemoteJobsInfo_Deserialize;

/**  Mirrors `RemoteJobs` in `ui/src/lib/ipc.ts`. */
export type RemoteJobsInfo_Deserialize = {
	/**  Why the host could not say what it does, if it couldn't. */
	problem?: string | null,
	jobs: RemoteJobInfo_Deserialize[],
	fingerprint: string,
	localName: string,
	engine: string,
	engineAvailable?: boolean | null,
	engineStatus: string,
	device: string,
	computeType: string,
	agentAsk: boolean,
	agentAskAvailable?: boolean | null,
	meetingOffered: MeetingServices,
	meetingRouted: MeetingServices,
	meetingOnHost: boolean,
	clientOnly: boolean,
	offersChecked: boolean,
	localMeetingModel: string,
};

/**  Mirrors `RemoteJobs` in `ui/src/lib/ipc.ts`. */
export type RemoteJobsInfo_Serialize = {
	/**  Why the host could not say what it does, if it couldn't. */
	problem: string | null,
	jobs: RemoteJobInfo_Serialize[],
	fingerprint: string,
	localName: string,
	engine: string,
	engineAvailable: boolean | null,
	engineStatus: string,
	device: string,
	computeType: string,
	agentAsk: boolean,
	agentAskAvailable: boolean | null,
	meetingOffered: MeetingServices,
	meetingRouted: MeetingServices,
	meetingOnHost: boolean,
	clientOnly: boolean,
	offersChecked: boolean,
	localMeetingModel: string,
};

/**  Mirrors `RemoteMcpGrant` in `ui/src/lib/ipc.ts`. */
export type RemoteMcpGrant = RemoteMcpGrant_Serialize | RemoteMcpGrant_Deserialize;

/**  Mirrors `RemoteMcpGrant` in `ui/src/lib/ipc.ts`. */
export type RemoteMcpGrant_Deserialize = {
	active: boolean,
	expiresAt?: string | null,
	readOnly: boolean,
	peerId?: string | null,
	port: number,
	hostToken?: string | null,
};

/**  Mirrors `RemoteMcpGrant` in `ui/src/lib/ipc.ts`. */
export type RemoteMcpGrant_Serialize = {
	active: boolean,
	expiresAt: string | null,
	readOnly: boolean,
	peerId: string | null,
	port: number,
	hostToken: string | null,
};

/**  Mirrors `RemotePairChallenge` in `ui/src/lib/ipc.ts`. */
export type RemotePairChallenge = {
	requestId: string,
	hostId: string,
	hostName: string,
	address: string,
	sasCode: string,
	fingerprint: string,
	expiresInSec: number,
	status: string,
};

/**  Mirrors `RemotePairCodeResult` in `ui/src/lib/ipc.ts`. */
export type RemotePairCodeResult = {
	code: string,
	expiresAt: string,
};

/**  Approved host awaiting a local credential-store retry. Never carries the key. */
export type RemotePairingSave = {
	id: string,
	hostName: string,
	address: string,
	fingerprint: string,
};

/**  Mirrors `RemotePendingApproval` in `ui/src/lib/ipc.ts`. */
export type RemotePendingApproval = {
	requestId: string,
	clientName: string,
	clientAddress: string,
	sasCode: string,
	expiresAt: string,
};

/**  Mirrors `RemoteSessionGrant` in `ui/src/lib/ipc.ts`. */
export type RemoteSessionGrant = RemoteSessionGrant_Serialize | RemoteSessionGrant_Deserialize;

/**  Mirrors `RemoteSessionGrant` in `ui/src/lib/ipc.ts`. */
export type RemoteSessionGrant_Deserialize = {
	active: boolean,
	expiresAt?: string | null,
	readOnly: boolean,
	peerId?: string | null,
};

/**  Mirrors `RemoteSessionGrant` in `ui/src/lib/ipc.ts`. */
export type RemoteSessionGrant_Serialize = {
	active: boolean,
	expiresAt: string | null,
	readOnly: boolean,
	peerId: string | null,
};

/**  Mirrors `RemoteStatusInfo` in `ui/src/lib/ipc.ts`. */
export type RemoteStatusSummary = RemoteStatusSummary_Serialize | RemoteStatusSummary_Deserialize;

/**  Mirrors `RemoteStatusInfo` in `ui/src/lib/ipc.ts`. */
export type RemoteStatusSummary_Deserialize = {
	pendingPairingSave?: RemotePairingSave | null,
	pairedHostName?: string | null,
	pairedHostAddress?: string | null,
	pairedFingerprint?: string | null,
	tailscaleFallback?: string | null,
	linkEngine?: string,
	linkDevice?: string,
	linkComputeType?: string,
	linkGpuName?: string,
	linkGpuMemoryMib?: number,
	connected: boolean,
	linkLatencyMs?: number | null,
	linkBeat?: number,
	linkActivity?: RemoteActivity,
	retryAfterMs?: number | null,
	reconnecting?: boolean,
	viaTailscale: boolean,
	hostModeEnabled: boolean,
	sharedEngine?: string | null,
	hostBindPort: number,
	hostFingerprint?: string | null,
	activePairingCode?: string | null,
	activePairingCodeExpiresAt?: string | null,
	pendingApproval?: RemotePendingApproval | null,
	connectedClients: RemoteConnectedClient[],
	historyGrant: RemoteSessionGrant_Deserialize,
	mcpGrant: RemoteMcpGrant_Deserialize,
};

/**  Mirrors `RemoteStatusInfo` in `ui/src/lib/ipc.ts`. */
export type RemoteStatusSummary_Serialize = {
	pendingPairingSave: RemotePairingSave | null,
	pairedHostName: string | null,
	pairedHostAddress: string | null,
	pairedFingerprint: string | null,
	tailscaleFallback: string | null,
	linkEngine: string,
	linkDevice: string,
	linkComputeType: string,
	linkGpuName: string,
	linkGpuMemoryMib: number,
	connected: boolean,
	linkLatencyMs: number | null,
	linkBeat: number,
	linkActivity: RemoteActivity,
	retryAfterMs: number | null,
	reconnecting: boolean,
	viaTailscale: boolean,
	hostModeEnabled: boolean,
	sharedEngine: string | null,
	hostBindPort: number,
	hostFingerprint: string | null,
	activePairingCode: string | null,
	activePairingCodeExpiresAt: string | null,
	pendingApproval: RemotePendingApproval | null,
	connectedClients: RemoteConnectedClient[],
	historyGrant: RemoteSessionGrant_Serialize,
	mcpGrant: RemoteMcpGrant_Serialize,
};

/**  Local Settings only. Keep peer lists and CLI diagnostics out of IPC. */
export type RemoteTailnetStatus = RemoteTailnetStatus_Serialize | RemoteTailnetStatus_Deserialize;

/**  Local Settings only. Keep peer lists and CLI diagnostics out of IPC. */
export type RemoteTailnetStatus_Deserialize = {
	state: string,
	name: string,
	address?: string | null,
	owner?: string | null,
};

/**  Local Settings only. Keep peer lists and CLI diagnostics out of IPC. */
export type RemoteTailnetStatus_Serialize = {
	state: string,
	name: string,
	address: string | null,
	owner: string | null,
};

/**  Mirrors `RemoveComponentResult` in `ui/src/lib/ipc.ts`. */
export type RemoveComponentResult = {
	removed: boolean,
	restartRequired: boolean,
	message: string,
};

/**  Mirrors `RerunMeetingStepResult` in `ui/src/lib/ipc.ts`. */
export type RerunMeetingStepResult = RerunMeetingStepResult_Serialize | RerunMeetingStepResult_Deserialize;

/**  Mirrors `RerunMeetingStepResult` in `ui/src/lib/ipc.ts`. */
export type RerunMeetingStepResult_Deserialize = {
	ok: boolean,
	message: string,
	detail?: UiMeetingDetail_Deserialize | null,
};

/**  Mirrors `RerunMeetingStepResult` in `ui/src/lib/ipc.ts`. */
export type RerunMeetingStepResult_Serialize = {
	ok: boolean,
	message: string,
	detail?: UiMeetingDetail_Serialize,
};

/**  Mirrors `ResolveRecoverableMeetingResult` in `ui/src/lib/ipc.ts`. */
export type ResolveRecoverableMeetingResult = ResolveRecoverableMeetingResult_Serialize | ResolveRecoverableMeetingResult_Deserialize;

/**  Mirrors `ResolveRecoverableMeetingResult` in `ui/src/lib/ipc.ts`. */
export type ResolveRecoverableMeetingResult_Deserialize = {
	ok: boolean,
	message: string,
	detail?: UiMeetingDetail_Deserialize | null,
};

/**  Mirrors `ResolveRecoverableMeetingResult` in `ui/src/lib/ipc.ts`. */
export type ResolveRecoverableMeetingResult_Serialize = {
	ok: boolean,
	message: string,
	detail?: UiMeetingDetail_Serialize,
};

/**  Mirrors `RespondConsentResult` in `ui/src/lib/ipc.ts`. */
export type RespondConsentResult = {
	ok: boolean,
};

/**  Result of staging a backup restore for next launch (legacy / detailed form). */
export type RestoreStageOutcome = RestoreStageOutcome_Serialize | RestoreStageOutcome_Deserialize;

/**  Result of staging a backup restore for next launch (legacy / detailed form). */
export type RestoreStageOutcome_Deserialize = {
	stageName: string,
	stageDir: string,
	restartRequired: boolean,
	inspection: BackupInspection_Deserialize,
};

/**  Result of staging a backup restore for next launch (legacy / detailed form). */
export type RestoreStageOutcome_Serialize = {
	stageName: string,
	stageDir: string,
	restartRequired: boolean,
	inspection: BackupInspection_Serialize,
};

/**
 *  The directory is part of the confirmation. A save-folder change must never
 *  apply a pending deletion to the newly selected directory.
 */
export type RetentionPolicy = {
	root: string,
	days: number,
};

export type ReviewAction = "copy" | "save" | "close";

export type ReviewOptions = {
	hidden: Kind[],
	words: string[],
	markedOnly: boolean,
};

/**
 *  The client chooses a concrete set of jobs. Newly advertised services never
 *  join a pending "Send all" request and storage is not a routable job.
 */
export type RouteChange = RouteChange_Serialize | RouteChange_Deserialize;

/**
 *  The client chooses a concrete set of jobs. Newly advertised services never
 *  join a pending "Send all" request and storage is not a routable job.
 */
export type RouteChange_Deserialize = {
	fingerprint: string,
	toHost: boolean,
	dictation: boolean,
	meetings: boolean,
	ai: HostJob[],
	/**  What the user saw when choosing the combined Meeting AI row. */
	meetingServices?: MeetingServices | null,
};

/**
 *  The client chooses a concrete set of jobs. Newly advertised services never
 *  join a pending "Send all" request and storage is not a routable job.
 */
export type RouteChange_Serialize = {
	fingerprint: string,
	toHost: boolean,
	dictation: boolean,
	meetings: boolean,
	ai: HostJob[],
	/**  What the user saw when choosing the combined Meeting AI row. */
	meetingServices: MeetingServices | null,
};

/**  Readiness status shown in Settings > Actions > Route by voice. */
export type RoutingStatus = RoutingStatus_Serialize | RoutingStatus_Deserialize;

/**  Readiness status shown in Settings > Actions > Route by voice. */
export type RoutingStatus_Deserialize = {
	enabled: boolean,
	ready: boolean,
	message: string,
	fix?: string | null,
};

/**  Readiness status shown in Settings > Actions > Route by voice. */
export type RoutingStatus_Serialize = {
	enabled: boolean,
	ready: boolean,
	message: string,
	fix: string | null,
};

export type Runtime = Runtime_Serialize | Runtime_Deserialize;

export type Runtime_Deserialize = {
	family?: string,
	model?: string,
	selected?: Selected_Deserialize,
	devices?: string[],
	languages?: string[],
	compute_types?: { [key in string]: string[] },
	transcript_styles?: string[],
	dependencies?: Dependency_Deserialize[],
};

export type Runtime_Serialize = {
	family: string,
	model: string,
	selected: Selected_Serialize,
	devices: string[],
	languages: string[],
	compute_types: { [key in string]: string[] },
	transcript_styles?: string[],
	dependencies: Dependency_Serialize[],
};

/**  Mirrors `SaveFolderInfo` in `ui/src/lib/ipc.ts`. */
export type SaveFolderInfo = {
	/**  `recordings`, `meetings` or `captures`. */
	kind: string,
	path: string,
	/**  `default`, `main` or `custom`. */
	source: string,
	items: number,
	bytes: number,
};

/**  Mirrors `SaveFoldersState` in `ui/src/lib/ipc.ts`. */
export type SaveFoldersState = {
	/**  The main save folder, or "" for the data folder. */
	main: string,
	dataRoot: string,
	folders: SaveFolderInfo[],
	/**  What the change that returned this state moved. */
	moved: MoveReport,
};

export type Selected = Selected_Serialize | Selected_Deserialize;

export type Selected_Deserialize = {
	device?: string,
	language?: string,
	compute_type?: string,
	transcript_style?: string,
};

export type Selected_Serialize = {
	device: string,
	language?: string,
	compute_type?: string,
	transcript_style?: string,
};

export type SendOptions = {
	agents: string[],
	t3: boolean,
	projects: Project[],
	recentFolders: string[],
};

export type ServerEndpointStatus = {
	running: boolean,
	url: string,
};

export type ServerStatuses = ServerStatuses_Serialize | ServerStatuses_Deserialize;

export type ServerStatuses_Deserialize = {
	historyApi: ServerEndpointStatus,
	mcpServer: ServerEndpointStatus,
	remoteHost: RemoteHostEndpointStatus_Deserialize,
	meetingDashboard: MeetingDashboardEndpointStatus_Deserialize,
};

export type ServerStatuses_Serialize = {
	historyApi: ServerEndpointStatus,
	mcpServer: ServerEndpointStatus,
	remoteHost: RemoteHostEndpointStatus_Serialize,
	meetingDashboard: MeetingDashboardEndpointStatus_Serialize,
};

/**  Mirrors `SetMeetingInsightsResult` in `ui/src/lib/ipc.ts`. */
export type SetMeetingInsightsResult = {
	enabled: boolean,
	message: string,
};

export type SetServerEnabledResult = SetServerEnabledResult_Serialize | SetServerEnabledResult_Deserialize;

export type SetServerEnabledResult_Deserialize = {
	running: boolean,
	url?: string | null,
	message?: string | null,
};

export type SetServerEnabledResult_Serialize = {
	running: boolean,
	url?: string,
	message?: string,
};

export type SetupModels = SetupModels_Serialize | SetupModels_Deserialize;

export type SetupModels_Deserialize = {
	speech: string,
	remote: boolean,
	speechError?: string | null,
	missing: UiComponentInfo[],
	speakers?: SpeakerSetup_Deserialize | null,
	remoteSpeakers?: boolean | null,
	ready: boolean,
};

export type SetupModels_Serialize = {
	speech: string,
	remote: boolean,
	speechError: string | null,
	missing: UiComponentInfo[],
	speakers: SpeakerSetup_Serialize | null,
	remoteSpeakers: boolean | null,
	ready: boolean,
};

export type Signal = "detected" | "quiet" | "no_blocks" | "open_failed" | "tone_failed" | "disabled" | "unchecked";

export type SnapFrame = SnapFrame_Serialize | SnapFrame_Deserialize;

export type SnapFrame_Deserialize = {
	width: number,
	height: number,
	imageUrl: string,
	targets: Rect[],
	walkthrough: boolean,
	meetingSeconds?: number | null,
};

export type SnapFrame_Serialize = {
	width: number,
	height: number,
	imageUrl: string,
	targets: Rect[],
	walkthrough: boolean,
	meetingSeconds?: number,
};

/**  How the Redact tool permanently covers pixels in a kept screenshot. */
export type SnapRedactStyle = "blackout" | "blur" | "pixelate";

export type Snapshot = Snapshot_Serialize | Snapshot_Deserialize;

export type Snapshot_Deserialize = {
	revision: number,
	close: boolean,
	flight?: Animation | null,
	shortcuts: [boolean, boolean],
} & View_Deserialize;

export type Snapshot_Serialize = {
	revision: number,
	close: boolean,
	flight: Animation | null,
	shortcuts: [boolean, boolean],
} & View_Serialize;

export type SpeakerSetup = SpeakerSetup_Serialize | SpeakerSetup_Deserialize;

export type SpeakerSetup_Deserialize = {
	modelReady: boolean,
	runtimeReady: boolean,
	downloadBytes: number,
	requiresConsent: boolean,
	blocked?: string | null,
};

export type SpeakerSetup_Serialize = {
	modelReady: boolean,
	runtimeReady: boolean,
	downloadBytes: number,
	requiresConsent: boolean,
	blocked: string | null,
};

/**  Mirrors `stage_backup_restore` return shape `{ staged, message }` in `ui/src/lib/ipc.ts`. */
export type StageBackupRestoreResponse = {
	staged: boolean,
	message: string,
};

/**  Staged runtime component entry embedded in [`UpdateCheckOutcome`]. */
export type StagedComponentInfo = {
	id: string,
	name: string,
	version: string,
	requiresRestart: boolean,
};

/**  Mirrors `stop_dictation` return shape `{ state, entry? }` in `ui/src/lib/ipc.ts`. */
export type StopDictationResponse = StopDictationResponse_Serialize | StopDictationResponse_Deserialize;

/**  Mirrors `stop_dictation` return shape `{ state, entry? }` in `ui/src/lib/ipc.ts`. */
export type StopDictationResponse_Deserialize = {
	state: DictationState,
	entry?: UiHistoryEntry_Deserialize | null,
};

/**  Mirrors `stop_dictation` return shape `{ state, entry? }` in `ui/src/lib/ipc.ts`. */
export type StopDictationResponse_Serialize = {
	state: DictationState,
	entry?: UiHistoryEntry_Serialize,
};

/**  Mirrors `TestAutomationActionResult` in `ui/src/lib/ipc.ts`. */
export type TestAutomationActionResult = TestAutomationActionResult_Serialize | TestAutomationActionResult_Deserialize;

/**  Mirrors `TestAutomationActionResult` in `ui/src/lib/ipc.ts`. */
export type TestAutomationActionResult_Deserialize = {
	ok: boolean,
	message: string,
	output?: string | null,
	canceled: boolean,
};

/**  Mirrors `TestAutomationActionResult` in `ui/src/lib/ipc.ts`. */
export type TestAutomationActionResult_Serialize = {
	ok: boolean,
	message: string,
	output?: string,
	canceled: boolean,
};

/**  A saved text filter (Settings > Hooks). */
export type TextFilterConfig = TextFilterConfig_Serialize | TextFilterConfig_Deserialize;

/**  A saved text filter (Settings > Hooks). */
export type TextFilterConfig_Deserialize = {
	id: string,
	name: string,
	kind: FilterKind,
	stage: FilterStage,
	url?: string,
	program?: string,
	args?: string[],
	timeout_ms?: number,
	enabled?: boolean,
};

/**  A saved text filter (Settings > Hooks). */
export type TextFilterConfig_Serialize = {
	id: string,
	name: string,
	kind: FilterKind,
	stage: FilterStage,
	url: string,
	program: string,
	args: string[],
	timeout_ms: number,
	enabled: boolean,
};

/**  A saved rewrite transform instruction with an optional global shortcut. */
export type TextTransform = TextTransform_Serialize | TextTransform_Deserialize;

/**  A saved rewrite transform instruction with an optional global shortcut. */
export type TextTransform_Deserialize = {
	id: string,
	name: string,
	instruction: string,
	hotkey?: string,
};

/**  A saved rewrite transform instruction with an optional global shortcut. */
export type TextTransform_Serialize = {
	id: string,
	name: string,
	instruction: string,
	hotkey: string,
};

export type Thread = {
	id: string,
	title: string,
	status: string,
	updatedAt: string,
	state: string,
	project: Project,
};

export type Tool = "pen" | "arrow" | "box" | "ellipse" | "highlight" | "text" | "step" | "redact" | "region" | "window";

/**  The displayed version. Both source texts remain intact when this changes. */
export type TranscriptVersion = "original" | "ai";

/**  Mirrors `TransferRemoteRecordsResult` in `ui/src/lib/ipc.ts`. */
export type TransferRemoteRecordsResult = {
	transferred: number,
	busy: boolean,
	message: string,
};

/**  Mirrors `AppSettings` in `ui/src/lib/ipc.ts` 1:1 (camelCase). */
export type UiAppSettings = UiAppSettings_Serialize | UiAppSettings_Deserialize;

/**  Partial patch mirroring `Partial<AppSettings>` in `ui/src/lib/ipc.ts`. */
export type UiAppSettingsPatch = UiAppSettingsPatch_Serialize | UiAppSettingsPatch_Deserialize;

/**  Partial patch mirroring `Partial<AppSettings>` in `ui/src/lib/ipc.ts`. */
export type UiAppSettingsPatch_Deserialize = {
	autoPaste?: boolean | null,
	copyToClipboard?: boolean | null,
	restoreClipboard?: boolean | null,
	minimizeToTray?: boolean | null,
	launchAtLogin?: boolean | null,
	retentionMode?: string | null,
	retentionMaxCount?: number | null,
	retentionMaxMb?: number | null,
	audioInputDeviceId?: string | null,
	audioInputPriority?: string[] | null,
	echoCancellation?: boolean | null,
	noiseSuppression?: boolean | null,
	vadEnabled?: boolean | null,
	selectedBackend?: string | null,
	selectedModelId?: string | null,
	computeDevice?: string | null,
	language?: string | null,
	dictationLanguages?: string[] | null,
	addDictationLanguage?: string | null,
	activeLanguage?: string | null,
	streamingEnabled?: boolean | null,
	hfAccessPolicy?: string | null,
	recordToggleHotkey?: string | null,
	globalHotkeysEnabled?: boolean | null,
	handsFreeLatch?: boolean | null,
	cancelHotkey?: string | null,
	toggleHotkey?: string | null,
	minimizeTrayHotkey?: string | null,
	scratchpadHotkey?: string | null,
	routeByVoiceHotkey?: string | null,
	pasteOriginalHotkey?: string | null,
	switchLanguageHotkey?: string | null,
	screenshotHotkey?: string | null,
	recordMode?: string | null,
	meetingToggleHotkey?: string | null,
	walkthroughHotkey?: string | null,
	pasteWalkthroughHotkey?: string | null,
	commandModeHotkey?: string | null,
	themeMode?: string | null,
	accentColor?: string | null,
	fontScale?: number | null,
	lastTabIndex?: number | null,
	acknowledgeMeetingMode?: MeetingModeNotice | null,
	overlayLook?: string | null,
	overlayShowLabels?: boolean | null,
	overlayLabelParts?: UiOverlayLabelParts | null,
	previewLayout?: string | null,
	previewFontSizePt?: number | null,
	cleanupEnabled?: boolean | null,
	cleanupLevel?: string | null,
	cleanupProvider?: string | null,
	cleanupModel?: string | null,
	cleanupCustomPrompt?: string | null,
	meetingModeIntroSeen?: boolean | null,
	meetingSeparateEngine?: boolean | null,
	meetingAutoNotes?: boolean | null,
	meetingInsightsEnabled?: boolean | null,
	meetingPastRecallEnabled?: boolean | null,
	meetingDashboardBind?: string | null,
	meetingDashboardPort?: number | null,
	meetingLlmProvider?: string | null,
	meetingLlmModel?: string | null,
	walkthroughDefaultExport?: string | null,
	walkthroughAiWriteup?: boolean | null,
	mcpSessionActive?: boolean | null,
	mcpPort?: number | null,
	mcpAllowWriteTools?: boolean | null,
	remotePairedHost?: string | null,
	remoteHostAddress?: string | null,
	remoteConnected?: boolean | null,
	checkForUpdates?: boolean | null,
	notifyUpdates?: boolean | null,
	betaChannel?: boolean | null,
	developerMode?: boolean | null,
};

/**  Partial patch mirroring `Partial<AppSettings>` in `ui/src/lib/ipc.ts`. */
export type UiAppSettingsPatch_Serialize = {
	autoPaste: boolean | null,
	copyToClipboard: boolean | null,
	restoreClipboard: boolean | null,
	minimizeToTray: boolean | null,
	launchAtLogin: boolean | null,
	retentionMode: string | null,
	retentionMaxCount: number | null,
	retentionMaxMb: number | null,
	audioInputDeviceId?: string,
	audioInputPriority: string[] | null,
	echoCancellation: boolean | null,
	noiseSuppression: boolean | null,
	vadEnabled: boolean | null,
	selectedBackend: string | null,
	selectedModelId: string | null,
	computeDevice: string | null,
	language: string | null,
	dictationLanguages: string[] | null,
	addDictationLanguage: string | null,
	activeLanguage: string | null,
	streamingEnabled: boolean | null,
	hfAccessPolicy: string | null,
	recordToggleHotkey: string | null,
	globalHotkeysEnabled: boolean | null,
	handsFreeLatch: boolean | null,
	cancelHotkey: string | null,
	toggleHotkey: string | null,
	minimizeTrayHotkey: string | null,
	scratchpadHotkey: string | null,
	routeByVoiceHotkey: string | null,
	pasteOriginalHotkey: string | null,
	switchLanguageHotkey: string | null,
	screenshotHotkey: string | null,
	recordMode: string | null,
	meetingToggleHotkey: string | null,
	walkthroughHotkey: string | null,
	pasteWalkthroughHotkey: string | null,
	commandModeHotkey: string | null,
	themeMode: string | null,
	accentColor: string | null,
	fontScale: number | null,
	lastTabIndex: number | null,
	acknowledgeMeetingMode: MeetingModeNotice | null,
	overlayLook: string | null,
	overlayShowLabels: boolean | null,
	overlayLabelParts: UiOverlayLabelParts | null,
	previewLayout: string | null,
	previewFontSizePt: number | null,
	cleanupEnabled: boolean | null,
	cleanupLevel: string | null,
	cleanupProvider: string | null,
	cleanupModel: string | null,
	cleanupCustomPrompt: string | null,
	meetingModeIntroSeen: boolean | null,
	meetingSeparateEngine: boolean | null,
	meetingAutoNotes: boolean | null,
	meetingInsightsEnabled: boolean | null,
	meetingPastRecallEnabled: boolean | null,
	meetingDashboardBind: string | null,
	meetingDashboardPort: number | null,
	meetingLlmProvider: string | null,
	meetingLlmModel: string | null,
	walkthroughDefaultExport: string | null,
	walkthroughAiWriteup: boolean | null,
	mcpSessionActive: boolean | null,
	mcpPort: number | null,
	mcpAllowWriteTools: boolean | null,
	remotePairedHost: string | null,
	remoteHostAddress: string | null,
	remoteConnected: boolean | null,
	checkForUpdates: boolean | null,
	notifyUpdates: boolean | null,
	betaChannel: boolean | null,
	developerMode: boolean | null,
};

/**  Mirrors `AppSettings` in `ui/src/lib/ipc.ts` 1:1 (camelCase). */
export type UiAppSettings_Deserialize = {
	autoPaste: boolean,
	copyToClipboard: boolean,
	restoreClipboard: boolean,
	minimizeToTray: boolean,
	launchAtLogin: boolean,
	retentionMode: string,
	retentionMaxCount: number,
	retentionMaxMb: number,
	audioInputDeviceId?: string | null,
	audioInputPriority: string[],
	echoCancellation: boolean,
	noiseSuppression: boolean,
	vadEnabled: boolean,
	selectedBackend: string,
	selectedModelId: string,
	computeDevice: string,
	language: string,
	engineLanguage: string,
	languageOptions: string[],
	dictationLanguages: string[],
	activeLanguage: string,
	streamingEnabled: boolean,
	hfAccessPolicy: string,
	recordToggleHotkey: string,
	globalHotkeysEnabled: boolean,
	handsFreeLatch: boolean,
	cancelHotkey: string,
	toggleHotkey: string,
	minimizeTrayHotkey: string,
	scratchpadHotkey: string,
	routeByVoiceHotkey: string,
	pasteOriginalHotkey: string,
	switchLanguageHotkey: string,
	screenshotHotkey: string,
	recordMode: string,
	meetingToggleHotkey: string,
	walkthroughHotkey: string,
	pasteWalkthroughHotkey: string,
	commandModeHotkey: string,
	themeMode: string,
	accentColor: string,
	fontScale: number,
	lastTabIndex: number,
	meetingModeNotice?: MeetingModeNotice | null,
	overlayLook: string,
	overlayVisibleLook: string,
	overlayShowLabels: boolean,
	overlayLabelParts?: UiOverlayLabelParts | null,
	previewLayout: string,
	previewFontSizePt: number,
	cleanupEnabled: boolean,
	cleanupLevel: string,
	cleanupPreset: string,
	cleanupProvider: string,
	cleanupModel: string,
	cleanupCustomPrompt: string,
	meetingSetupComplete?: boolean,
	meetingModeIntroSeen?: boolean,
	meetingSeparateEngine: boolean,
	meetingAutoNotes: boolean,
	meetingInsightsEnabled: boolean,
	meetingPastRecallEnabled: boolean,
	meetingDashboardBind: string,
	meetingDashboardPort: number,
	meetingLlmProvider: string,
	meetingLlmModel: string,
	walkthroughDefaultExport: string,
	walkthroughAiWriteup: boolean,
	mcpSessionActive: boolean,
	mcpPort: number,
	mcpAllowWriteTools: boolean,
	remotePairedHost?: string | null,
	remoteHostAddress: string,
	remoteConnected: boolean,
	checkForUpdates: boolean,
	notifyUpdates: boolean,
	betaChannel: boolean,
	developerMode: boolean,
};

/**  Mirrors `AppSettings` in `ui/src/lib/ipc.ts` 1:1 (camelCase). */
export type UiAppSettings_Serialize = {
	autoPaste: boolean,
	copyToClipboard: boolean,
	restoreClipboard: boolean,
	minimizeToTray: boolean,
	launchAtLogin: boolean,
	retentionMode: string,
	retentionMaxCount: number,
	retentionMaxMb: number,
	audioInputDeviceId: string | null,
	audioInputPriority: string[],
	echoCancellation: boolean,
	noiseSuppression: boolean,
	vadEnabled: boolean,
	selectedBackend: string,
	selectedModelId: string,
	computeDevice: string,
	language: string,
	engineLanguage: string,
	languageOptions: string[],
	dictationLanguages: string[],
	activeLanguage: string,
	streamingEnabled: boolean,
	hfAccessPolicy: string,
	recordToggleHotkey: string,
	globalHotkeysEnabled: boolean,
	handsFreeLatch: boolean,
	cancelHotkey: string,
	toggleHotkey: string,
	minimizeTrayHotkey: string,
	scratchpadHotkey: string,
	routeByVoiceHotkey: string,
	pasteOriginalHotkey: string,
	switchLanguageHotkey: string,
	screenshotHotkey: string,
	recordMode: string,
	meetingToggleHotkey: string,
	walkthroughHotkey: string,
	pasteWalkthroughHotkey: string,
	commandModeHotkey: string,
	themeMode: string,
	accentColor: string,
	fontScale: number,
	lastTabIndex: number,
	meetingModeNotice: MeetingModeNotice | null,
	overlayLook: string,
	overlayVisibleLook: string,
	overlayShowLabels: boolean,
	overlayLabelParts?: UiOverlayLabelParts,
	previewLayout: string,
	previewFontSizePt: number,
	cleanupEnabled: boolean,
	cleanupLevel: string,
	cleanupPreset: string,
	cleanupProvider: string,
	cleanupModel: string,
	cleanupCustomPrompt: string,
	meetingSetupComplete: boolean,
	meetingModeIntroSeen: boolean,
	meetingSeparateEngine: boolean,
	meetingAutoNotes: boolean,
	meetingInsightsEnabled: boolean,
	meetingPastRecallEnabled: boolean,
	meetingDashboardBind: string,
	meetingDashboardPort: number,
	meetingLlmProvider: string,
	meetingLlmModel: string,
	walkthroughDefaultExport: string,
	walkthroughAiWriteup: boolean,
	mcpSessionActive: boolean,
	mcpPort: number,
	mcpAllowWriteTools: boolean,
	remotePairedHost: string | null,
	remoteHostAddress: string,
	remoteConnected: boolean,
	checkForUpdates: boolean,
	notifyUpdates: boolean,
	betaChannel: boolean,
	developerMode: boolean,
};

/**  Mirrors `AppStyleRule` in `ui/src/lib/ipc.ts`. */
export type UiAppStyleRule = {
	id: string,
	appName: string,
	category: string,
	tone: string,
	customInstruction: string,
	enabled: boolean,
};

export type UiAppStyleRuleInput = UiAppStyleRuleInput_Serialize | UiAppStyleRuleInput_Deserialize;

export type UiAppStyleRuleInput_Deserialize = {
	id?: string | null,
	appName: string,
	category: string,
	tone: string,
	customInstruction?: string,
	enabled?: boolean,
};

export type UiAppStyleRuleInput_Serialize = {
	id: string | null,
	appName: string,
	category: string,
	tone: string,
	customInstruction: string,
	enabled: boolean,
};

/**  Mirrors `AppUsageBreakdown` in `ui/src/lib/ipc.ts`. */
export type UiAppUsageBreakdown = {
	appName: string,
	words: number,
	dictations: number,
	percentage: number | null,
};

/**  Mirrors `AudioDevice` in `ui/src/lib/ipc.ts`. */
export type UiAudioDevice = {
	id: string,
	name: string,
	hostApi: string,
	isDefault: boolean,
	isConnected: boolean,
	sampleRateHz: number,
	channels: number,
};

export type UiBackupStatus = UiBackupStatus_Serialize | UiBackupStatus_Deserialize;

export type UiBackupStatus_Deserialize = {
	frequency: BackupFrequency,
	destination: string,
	retentionCount: number,
	lastBackup?: BackupArchiveInfo | null,
	nextBackupAt?: number | null,
	lastError: string,
};

export type UiBackupStatus_Serialize = {
	frequency: BackupFrequency,
	destination: string,
	retentionCount: number,
	lastBackup: BackupArchiveInfo | null,
	nextBackupAt: number | null,
	lastError: string,
};

/**  Mirrors `CleanupRule` in `ui/src/lib/ipc.ts`. */
export type UiCleanupRule = {
	id: string,
	name: string,
	instruction: string,
	source: string,
	enabled: boolean,
};

export type UiCleanupRuleInput = UiCleanupRuleInput_Serialize | UiCleanupRuleInput_Deserialize;

export type UiCleanupRuleInput_Deserialize = {
	id?: string | null,
	name: string,
	instruction: string,
	source?: string,
	enabled?: boolean,
};

export type UiCleanupRuleInput_Serialize = {
	id: string | null,
	name: string,
	instruction: string,
	source: string,
	enabled: boolean,
};

/**  Mirrors `ComponentInfo` in `ui/src/lib/ipc.ts`. */
export type UiComponentInfo = {
	id: string,
	name: string,
	kind: string,
	status: string,
	version: string,
	sizeBytes: number,
	restartRequired: boolean,
	detail: string,
};

export type UiDictationStats = UiDictationStats_Serialize | UiDictationStats_Deserialize;

export type UiDictationStats_Deserialize = {
	profile?: UiRecordingProfile | null,
	transcriptionMs: number,
	cleanupMs?: number | null,
	fileSizeBytes?: number | null,
	remoteHost?: string | null,
	networkMs?: number | null,
	hostMs?: number | null,
	requests: number,
};

export type UiDictationStats_Serialize = {
	profile?: UiRecordingProfile,
	transcriptionMs: number,
	cleanupMs: number | null,
	fileSizeBytes: number | null,
	remoteHost: string | null,
	networkMs: number | null,
	hostMs: number | null,
	requests: number,
};

/**  Mirrors `DictionaryEntry` in `ui/src/lib/ipc.ts`. */
export type UiDictionaryEntry = UiDictionaryEntry_Serialize | UiDictionaryEntry_Deserialize;

export type UiDictionaryEntryInput = UiDictionaryEntryInput_Serialize | UiDictionaryEntryInput_Deserialize;

export type UiDictionaryEntryInput_Deserialize = {
	id?: string | null,
	phrase: string,
	replacement: string,
	caseSensitive?: boolean,
	notes?: string | null,
};

export type UiDictionaryEntryInput_Serialize = {
	id: string | null,
	phrase: string,
	replacement: string,
	caseSensitive: boolean,
	notes: string | null,
};

/**  Mirrors `DictionaryEntry` in `ui/src/lib/ipc.ts`. */
export type UiDictionaryEntry_Deserialize = {
	starred: boolean,
	learned: boolean,
	protected: boolean,
	id: string,
	phrase: string,
	replacement: string,
	caseSensitive: boolean,
	notes?: string | null,
};

/**  Mirrors `DictionaryEntry` in `ui/src/lib/ipc.ts`. */
export type UiDictionaryEntry_Serialize = {
	starred: boolean,
	learned: boolean,
	protected: boolean,
	id: string,
	phrase: string,
	replacement: string,
	caseSensitive: boolean,
	notes?: string,
};

/**  Mirrors `HistoryEntry` in `ui/src/lib/ipc.ts`. */
export type UiHistoryEntry = UiHistoryEntry_Serialize | UiHistoryEntry_Deserialize;

/**  Mirrors `Partial<Pick<HistoryEntry, "title" | "tags" | "starred" | "annotations" | "version">>` in `ui/src/lib/ipc.ts`. */
export type UiHistoryEntryPatch = UiHistoryEntryPatch_Serialize | UiHistoryEntryPatch_Deserialize;

/**  Mirrors `Partial<Pick<HistoryEntry, "title" | "tags" | "starred" | "annotations" | "version">>` in `ui/src/lib/ipc.ts`. */
export type UiHistoryEntryPatch_Deserialize = {
	version?: TranscriptVersion | null,
	title?: string | null,
	tags?: string[] | null,
	starred?: boolean | null,
	annotations?: string | null,
};

/**  Mirrors `Partial<Pick<HistoryEntry, "title" | "tags" | "starred" | "annotations" | "version">>` in `ui/src/lib/ipc.ts`. */
export type UiHistoryEntryPatch_Serialize = {
	version: TranscriptVersion | null,
	title: string | null,
	tags: string[] | null,
	starred: boolean | null,
	annotations: string | null,
};

/**  Mirrors `HistoryEntry` in `ui/src/lib/ipc.ts`. */
export type UiHistoryEntry_Deserialize = {
	id: string,
	sourceName?: string | null,
	/**  Present only on the live result. Historical records don't retain host timings. */
	dictationStats?: UiDictationStats_Deserialize | null,
	originDeviceId?: string | null,
	originDeviceName?: string | null,
	/**  `R-001`, `M-001` or `W-001`. */
	ref?: string | null,
	title: string,
	text: string,
	rawText: string,
	version?: TranscriptVersion | null,
	/**  The AI alternative is only sent separately when the original is displayed. */
	aiText?: string | null,
	createdAt: string,
	durationMs: number,
	wordCount: number,
	source: string,
	modelId: string,
	appContext?: string | null,
	tags: string[],
	starred: boolean,
	cleanedUp: boolean,
	annotations?: string | null,
	audioPath?: string | null,
};

/**  Mirrors `HistoryEntry` in `ui/src/lib/ipc.ts`. */
export type UiHistoryEntry_Serialize = {
	id: string,
	sourceName?: string,
	/**  Present only on the live result. Historical records don't retain host timings. */
	dictationStats?: UiDictationStats_Serialize,
	originDeviceId?: string,
	originDeviceName?: string,
	/**  `R-001`, `M-001` or `W-001`. */
	ref?: string,
	title: string,
	text: string,
	rawText: string,
	version?: TranscriptVersion,
	/**  The AI alternative is only sent separately when the original is displayed. */
	aiText?: string,
	createdAt: string,
	durationMs: number,
	wordCount: number,
	source: string,
	modelId: string,
	appContext?: string,
	tags: string[],
	starred: boolean,
	cleanedUp: boolean,
	annotations?: string,
	audioPath?: string,
};

/**  Mirrors `HistoryQuery` in `ui/src/lib/ipc.ts`. */
export type UiHistoryQuery = UiHistoryQuery_Serialize | UiHistoryQuery_Deserialize;

/**  Mirrors `HistoryQuery` in `ui/src/lib/ipc.ts`. */
export type UiHistoryQuery_Deserialize = {
	localOnly?: boolean,
	search?: string | null,
	source?: string | null,
	tag?: string | null,
	starredOnly?: boolean | null,
	limit?: number | null,
	offset?: number | null,
};

/**  Mirrors `HistoryQuery` in `ui/src/lib/ipc.ts`. */
export type UiHistoryQuery_Serialize = {
	localOnly: boolean,
	search: string | null,
	source: string | null,
	tag: string | null,
	starredOnly: boolean | null,
	limit: number | null,
	offset: number | null,
};

/**  Mirrors `MeetingDetail` in `ui/src/lib/ipc.ts`. */
export type UiMeetingDetail = UiMeetingDetail_Serialize | UiMeetingDetail_Deserialize;

/**  Mirrors `MeetingDetail` in `ui/src/lib/ipc.ts`. */
export type UiMeetingDetail_Deserialize = {
	capture?: CaptureStatus | null,
	noteTakerMessage?: string | null,
	id: string,
	originDeviceId?: string | null,
	originDeviceName?: string | null,
	/**  `R-001`, `M-001` or `W-001`. */
	ref?: string | null,
	title: string,
	startedAt: string,
	durationSec: number,
	speakerCount: number,
	wordCount: number,
	status: string,
	finalizationStatus?: string | null,
	backgroundAvailable?: boolean,
	finalization?: FinalizationDocument_Deserialize | null,
	hasNotes: boolean,
	hasInsights: boolean,
	engineLabel: string,
	audioPath?: string | null,
	hasAudio?: boolean,
	hasRecordingFolder?: boolean,
	readerRevision?: string,
	speakers?: ReaderSpeaker_Deserialize[],
	agentAnnotation?: RecordAnnotation_Deserialize | null,
	readerReport?: ReaderReport | null,
	summaryMarkdown: string,
	notesMarkdown?: string,
	capturedNotesMarkdown?: string,
	segments: UiMeetingSpeakerSegment_Deserialize[],
	insights: UiMeetingInsight_Deserialize[],
};

/**  Mirrors `MeetingDetail` in `ui/src/lib/ipc.ts`. */
export type UiMeetingDetail_Serialize = {
	capture?: CaptureStatus,
	noteTakerMessage?: string,
	id: string,
	originDeviceId?: string,
	originDeviceName?: string,
	/**  `R-001`, `M-001` or `W-001`. */
	ref?: string,
	title: string,
	startedAt: string,
	durationSec: number,
	speakerCount: number,
	wordCount: number,
	status: string,
	finalizationStatus?: string,
	backgroundAvailable: boolean,
	finalization?: FinalizationDocument_Serialize,
	hasNotes: boolean,
	hasInsights: boolean,
	engineLabel: string,
	audioPath?: string,
	hasAudio: boolean,
	hasRecordingFolder: boolean,
	readerRevision: string,
	speakers: ReaderSpeaker_Serialize[],
	agentAnnotation?: RecordAnnotation_Serialize,
	readerReport?: ReaderReport,
	summaryMarkdown: string,
	notesMarkdown: string,
	capturedNotesMarkdown: string,
	segments: UiMeetingSpeakerSegment_Serialize[],
	insights: UiMeetingInsight_Serialize[],
};

/**  Mirrors `MeetingInsight` in `ui/src/lib/ipc.ts`. */
export type UiMeetingInsight = UiMeetingInsight_Serialize | UiMeetingInsight_Deserialize;

/**  Mirrors `MeetingInsight` in `ui/src/lib/ipc.ts`. */
export type UiMeetingInsight_Deserialize = {
	id: string,
	kind: string,
	text: string,
	owner?: string | null,
	timestampSec?: number | null,
};

/**  Mirrors `MeetingInsight` in `ui/src/lib/ipc.ts`. */
export type UiMeetingInsight_Serialize = {
	id: string,
	kind: string,
	text: string,
	owner?: string,
	timestampSec?: number | null,
};

/**  Mirrors `MeetingSpeakerSegment` in `ui/src/lib/ipc.ts`. */
export type UiMeetingSpeakerSegment = UiMeetingSpeakerSegment_Serialize | UiMeetingSpeakerSegment_Deserialize;

/**  Mirrors `MeetingSpeakerSegment` in `ui/src/lib/ipc.ts`. */
export type UiMeetingSpeakerSegment_Deserialize = {
	id: string,
	speakerKey?: string | null,
	channelLabel?: string,
	speaker: string,
	speakerColor: string,
	startSec: number | null,
	endSec: number | null,
	text: string,
};

/**  Mirrors `MeetingSpeakerSegment` in `ui/src/lib/ipc.ts`. */
export type UiMeetingSpeakerSegment_Serialize = {
	id: string,
	speakerKey?: string,
	channelLabel: string,
	speaker: string,
	speakerColor: string,
	startSec: number | null,
	endSec: number | null,
	text: string,
};

/**  Mirrors `MeetingSummary` in `ui/src/lib/ipc.ts`. */
export type UiMeetingSummary = UiMeetingSummary_Serialize | UiMeetingSummary_Deserialize;

/**  Mirrors `MeetingSummary` in `ui/src/lib/ipc.ts`. */
export type UiMeetingSummary_Deserialize = {
	id: string,
	originDeviceId?: string | null,
	originDeviceName?: string | null,
	/**  `R-001`, `M-001` or `W-001`. */
	ref?: string | null,
	title: string,
	startedAt: string,
	durationSec: number,
	speakerCount: number,
	wordCount: number,
	status: string,
	finalizationStatus?: string | null,
	backgroundAvailable?: boolean,
	hasNotes: boolean,
	hasInsights: boolean,
	engineLabel: string,
	audioPath?: string | null,
};

/**  Mirrors `MeetingSummary` in `ui/src/lib/ipc.ts`. */
export type UiMeetingSummary_Serialize = {
	id: string,
	originDeviceId?: string,
	originDeviceName?: string,
	/**  `R-001`, `M-001` or `W-001`. */
	ref?: string,
	title: string,
	startedAt: string,
	durationSec: number,
	speakerCount: number,
	wordCount: number,
	status: string,
	finalizationStatus?: string,
	backgroundAvailable: boolean,
	hasNotes: boolean,
	hasInsights: boolean,
	engineLabel: string,
	audioPath?: string,
};

/**  Mirrors `OverlayLabelPartsConfig` in `ui/src/lib/ipc.ts`. */
export type UiOverlayLabelParts = {
	dot: boolean,
	status: boolean,
	timer: boolean,
};

/**
 *  Only the visible recording format travels to Quick Record. The prompt
 *  and app targets stay with the original snapshot in the controller.
 */
export type UiRecordingProfile = {
	id: string,
	name: string,
	hotkey: string,
};

/**  Mirrors `RuntimeStatus` in `ui/src/lib/ipc.ts`. */
export type UiRuntimeStatus = UiRuntimeStatus_Serialize | UiRuntimeStatus_Deserialize;

/**  Mirrors `RuntimeStatus` in `ui/src/lib/ipc.ts`. */
export type UiRuntimeStatus_Deserialize = {
	recognitionHints: boolean,
	livePreviewSupported: boolean,
	backend: string,
	runtimeName: string,
	deviceActive: string,
	loadedModelId?: string | null,
	loadedModelName?: string | null,
	ready: boolean,
	vramMb?: number | null,
	message: string,
};

/**  Mirrors `RuntimeStatus` in `ui/src/lib/ipc.ts`. */
export type UiRuntimeStatus_Serialize = {
	recognitionHints: boolean,
	livePreviewSupported: boolean,
	backend: string,
	runtimeName: string,
	deviceActive: string,
	loadedModelId: string | null,
	loadedModelName: string | null,
	ready: boolean,
	vramMb?: number,
	message: string,
};

/**  Mirrors `SnippetEntry` in `ui/src/lib/ipc.ts`. */
export type UiSnippetEntry = {
	allowClipboard: boolean,
	formatted: boolean,
	id: string,
	trigger: string,
	expansion: string,
	category: string,
	enabled: boolean,
};

export type UiSnippetEntryInput = UiSnippetEntryInput_Serialize | UiSnippetEntryInput_Deserialize;

export type UiSnippetEntryInput_Deserialize = {
	allowClipboard?: boolean,
	formatted?: boolean,
	id?: string | null,
	trigger: string,
	expansion: string,
	category?: string,
	enabled?: boolean,
};

export type UiSnippetEntryInput_Serialize = {
	allowClipboard: boolean,
	formatted: boolean,
	id: string | null,
	trigger: string,
	expansion: string,
	category: string,
	enabled: boolean,
};

/**  Mirrors `SpeechModelInfo` in `ui/src/lib/ipc.ts`. */
export type UiSpeechModelInfo = UiSpeechModelInfo_Serialize | UiSpeechModelInfo_Deserialize;

/**  Mirrors `SpeechModelInfo` in `ui/src/lib/ipc.ts`. */
export type UiSpeechModelInfo_Deserialize = {
	id: string,
	name: string,
	backend: string,
	family: string,
	sizeMb: number,
	languages: string,
	installed: boolean,
	active: boolean,
	description: string,
	streamingSupported: boolean,
	englishOnly?: boolean,
};

/**  Mirrors `SpeechModelInfo` in `ui/src/lib/ipc.ts`. */
export type UiSpeechModelInfo_Serialize = {
	id: string,
	name: string,
	backend: string,
	family: string,
	sizeMb: number,
	languages: string,
	installed: boolean,
	active: boolean,
	description: string,
	streamingSupported: boolean,
	englishOnly: boolean,
};

/**  Mirrors `StatsSummary` in `ui/src/lib/ipc.ts`. */
export type UiStatsSummary = {
	totalDictations: number,
	todayWords: number,
	totalWords: number,
	averageWpm: number | null,
	timeSavedMinutes: number,
	streakDays: number,
	storageUsedMb: number,
};

export type UiUploadFileInput = UiUploadFileInput_Serialize | UiUploadFileInput_Deserialize;

export type UiUploadFileInput_Deserialize = {
	/**  A fresh client UUID lets progress and cancellation address the row before IPC returns. */
	requestId?: string | null,
	fileName: string,
	fileSizeBytes: number,
	filePath?: string | null,
};

export type UiUploadFileInput_Serialize = {
	/**  A fresh client UUID lets progress and cancellation address the row before IPC returns. */
	requestId?: string,
	fileName: string,
	fileSizeBytes: number,
	filePath: string | null,
};

/**  Mirrors `UploadJob` in `ui/src/lib/ipc.ts`. */
export type UiUploadJob = UiUploadJob_Serialize | UiUploadJob_Deserialize;

/**  Mirrors `UploadJob` in `ui/src/lib/ipc.ts`. */
export type UiUploadJob_Deserialize = {
	id: string,
	fileName: string,
	fileSizeBytes: number,
	durationSec?: number | null,
	combined?: boolean,
	rawTranscript?: string | null,
	status: string,
	progress: number,
	modelId: string,
	transcript?: string | null,
	error?: string | null,
	createdAt: string,
};

/**  Mirrors `UploadJob` in `ui/src/lib/ipc.ts`. */
export type UiUploadJob_Serialize = {
	id: string,
	fileName: string,
	fileSizeBytes: number,
	durationSec?: number | null,
	combined: boolean,
	rawTranscript?: string,
	status: string,
	progress: number,
	modelId: string,
	transcript?: string,
	error?: string,
	createdAt: string,
};

/**  Mirrors `WalkthroughDetail` in `ui/src/lib/ipc.ts`. */
export type UiWalkthroughDetail = UiWalkthroughDetail_Serialize | UiWalkthroughDetail_Deserialize;

/**  Mirrors `WalkthroughDetail` in `ui/src/lib/ipc.ts`. */
export type UiWalkthroughDetail_Deserialize = {
	id: string,
	/**  `R-001`, `M-001` or `W-001`. */
	ref?: string | null,
	title: string,
	createdAt: string,
	shotCount: number,
	durationSec: number,
	status: string,
	exportFormat: string,
	writeupMarkdown: string,
	writeupVersions?: UiWalkthroughWriteupVersion[],
	activeWriteupVersion?: number | null,
	shots: UiWalkthroughShot_Deserialize[],
	trailingNarration?: string,
	trailingAgentNotes?: string[],
};

/**  Mirrors `WalkthroughDetail` in `ui/src/lib/ipc.ts`. */
export type UiWalkthroughDetail_Serialize = {
	id: string,
	/**  `R-001`, `M-001` or `W-001`. */
	ref?: string,
	title: string,
	createdAt: string,
	shotCount: number,
	durationSec: number,
	status: string,
	exportFormat: string,
	writeupMarkdown: string,
	writeupVersions: UiWalkthroughWriteupVersion[],
	activeWriteupVersion?: number,
	shots: UiWalkthroughShot_Serialize[],
	trailingNarration: string,
	trailingAgentNotes?: string[],
	notesEnabled: boolean,
	/**  Current session's active click observer, independent of the saved preference. */
	autoMode: boolean,
	/**  Computed from the current draft and WAV, never trusted from a sidecar. */
	draftAudioReady?: boolean,
	/**  Only returned by the finish command. Never replay a clipboard confirmation on reopen. */
	copied?: boolean,
};

/**  Mirrors `WalkthroughShot` in `ui/src/lib/ipc.ts`. */
export type UiWalkthroughShot = UiWalkthroughShot_Serialize | UiWalkthroughShot_Deserialize;

/**  Mirrors `WalkthroughShot` in `ui/src/lib/ipc.ts`. */
export type UiWalkthroughShot_Deserialize = {
	id: string,
	stepNumber: number,
	timestampSec: number | null,
	title: string,
	narration: string,
	agentNotes?: string[],
	windowTitle: string,
	annotationSummary: string,
	aspectColor: string,
	included?: boolean,
	imageDataUrl?: string | null,
	imagePath?: string | null,
};

/**  Mirrors `WalkthroughShot` in `ui/src/lib/ipc.ts`. */
export type UiWalkthroughShot_Serialize = {
	id: string,
	stepNumber: number,
	timestampSec: number | null,
	title: string,
	narration: string,
	agentNotes?: string[],
	windowTitle: string,
	annotationSummary: string,
	aspectColor: string,
	included: boolean,
	imageDataUrl?: string,
	imagePath?: string,
};

/**  Mirrors `WalkthroughSummary` in `ui/src/lib/ipc.ts`. */
export type UiWalkthroughSummary = UiWalkthroughSummary_Serialize | UiWalkthroughSummary_Deserialize;

/**  Mirrors `WalkthroughSummary` in `ui/src/lib/ipc.ts`. */
export type UiWalkthroughSummary_Deserialize = {
	id: string,
	/**  `R-001`, `M-001` or `W-001`. */
	ref?: string | null,
	title: string,
	createdAt: string,
	shotCount: number,
	durationSec: number,
	status: string,
	exportFormat: string,
	writtenUp?: boolean,
};

/**  Mirrors `WalkthroughSummary` in `ui/src/lib/ipc.ts`. */
export type UiWalkthroughSummary_Serialize = {
	id: string,
	/**  `R-001`, `M-001` or `W-001`. */
	ref?: string,
	title: string,
	createdAt: string,
	shotCount: number,
	durationSec: number,
	status: string,
	exportFormat: string,
	writtenUp: boolean,
};

/**  Mirrors `WalkthroughWriteupVersion` in `ui/src/lib/ipc.ts`. */
export type UiWalkthroughWriteupVersion = {
	version: number,
	style: string,
	createdAt: string,
	markdown: string,
};

/**  Mirrors `UpdateCheckResult` in `ui/src/lib/ipc.ts`. */
export type UpdateCheckOutcome = UpdateCheckOutcome_Serialize | UpdateCheckOutcome_Deserialize;

/**  Mirrors `UpdateCheckResult` in `ui/src/lib/ipc.ts`. */
export type UpdateCheckOutcome_Deserialize = {
	currentVersion: string,
	latestVersion: string,
	updateAvailable: boolean,
	channel: string,
	sourceConfigured: boolean,
	releaseNotes: string,
	checkedAt: string,
	downloadUrl?: string | null,
	sha256?: string | null,
	stagedComponents: StagedComponentInfo[],
};

/**  Mirrors `UpdateCheckResult` in `ui/src/lib/ipc.ts`. */
export type UpdateCheckOutcome_Serialize = {
	currentVersion: string,
	latestVersion: string,
	updateAvailable: boolean,
	channel: string,
	sourceConfigured: boolean,
	releaseNotes: string,
	checkedAt: string,
	downloadUrl: string | null,
	sha256: string | null,
	stagedComponents: StagedComponentInfo[],
};

/**
 *  File-only choices. An explicit cleanup profile overrides the global toggle
 *  for this request, without changing the live dictation selection.
 */
export type UploadOptions = UploadOptions_Serialize | UploadOptions_Deserialize;

/**
 *  File-only choices. An explicit cleanup profile overrides the global toggle
 *  for this request, without changing the live dictation selection.
 */
export type UploadOptions_Deserialize = {
	relation?: BatchRelation,
	customInstructions?: string,
	customCombine?: boolean,
	profileId?: string,
	decodeOnHost?: boolean,
};

/**
 *  File-only choices. An explicit cleanup profile overrides the global toggle
 *  for this request, without changing the live dictation selection.
 */
export type UploadOptions_Serialize = {
	relation: BatchRelation,
	customInstructions: string,
	customCombine: boolean,
	profileId: string,
	decodeOnHost: boolean,
};

export type UsageSummary = UsageSummary_Serialize | UsageSummary_Deserialize;

export type UsageSummary_Deserialize = {
	words_all_time: number,
	entries: number,
	day_streak: number,
	longest_streak: number,
	dictated_today: boolean,
	first_day?: string | null,
	next_milestone: number,
	/**  Words per day for the last 53 weeks, oldest first. */
	activity: ([string, number])[],
	periods: PeriodStats_Deserialize[],
};

export type UsageSummary_Serialize = {
	words_all_time: number,
	entries: number,
	day_streak: number,
	longest_streak: number,
	dictated_today: boolean,
	first_day: string | null,
	next_milestone: number,
	/**  Words per day for the last 53 weeks, oldest first. */
	activity: ([string, number])[],
	periods: PeriodStats_Serialize[],
};

export type Value = null | boolean | number | string | Value[] | { [key in string]: Value };

export type View = View_Serialize | View_Deserialize;

export type View_Deserialize = {
	redactStyle: SnapRedactStyle,
	tool?: Tool | null,
	color: number,
	autoMode: boolean,
	keep: boolean,
	infill: boolean,
	snapEdges: boolean,
	delay: number,
	countdownMs: number,
	finishText: boolean,
	canUndo: boolean,
	canRedo: boolean,
	busy: boolean,
	hasRegion: boolean,
	canvas?: Canvas_Deserialize | null,
};

export type View_Serialize = {
	redactStyle: SnapRedactStyle,
	tool: Tool | null,
	color: number,
	autoMode: boolean,
	keep: boolean,
	infill: boolean,
	snapEdges: boolean,
	delay: number,
	countdownMs: number,
	finishText: boolean,
	canUndo: boolean,
	canRedo: boolean,
	busy: boolean,
	hasRegion: boolean,
	canvas: Canvas_Serialize | null,
};

export type WalkthroughAction = { kind: "tool"; tool: Tool } | { kind: "color"; index: number } | { kind: "keep"; enabled: boolean } | { kind: "infill"; enabled: boolean } | { kind: "redact_style"; style: SnapRedactStyle } | { kind: "snap_edges"; enabled: boolean } | { kind: "delay"; seconds: number } | { kind: "undo" } | { kind: "redo" } | { kind: "clear" } | { kind: "drop" } | { kind: "clear_region" } | { kind: "capture" } | { kind: "begin" } | { kind: "abort" } | { kind: "draw"; tool: Tool; points: PointF[]; text: string; pinned: boolean };

/**  Default clipboard/copy output format for finished walkthroughs. */
export type WalkthroughCopyFormat = "pdf" | "agent_task" | "both" | "agent" | "word";

/**  Review always reveals the PDF for the selected version. */
export type WalkthroughDocumentAction = "open_pdf" | "open_word" | "open_markdown" | "reveal";

export type WalkthroughDraftAction = "attach" | "resume" | "recover";

/**  Result of exporting a walkthrough to PDF, DOCX, or Markdown. */
export type WalkthroughExportOutcome = WalkthroughExportOutcome_Serialize | WalkthroughExportOutcome_Deserialize;

/**  Result of exporting a walkthrough to PDF, DOCX, or Markdown. */
export type WalkthroughExportOutcome_Deserialize = {
	walkthroughId: string,
	format: string,
	outputPath: string,
	fileName: string,
	bytesWritten: number,
	content?: string | null,
};

/**  Result of exporting a walkthrough to PDF, DOCX, or Markdown. */
export type WalkthroughExportOutcome_Serialize = {
	walkthroughId: string,
	format: string,
	outputPath: string,
	fileName: string,
	bytesWritten: number,
	content: string | null,
};

export type WalkthroughMark = {
	redactStyle: SnapRedactStyle,
	tool: Tool,
	points: PointF[],
	color: number,
	fill: boolean,
	text: string,
	step: number,
	pinned: boolean,
};

/**
 *  Transient delivery information for the non-activating ready window. A newly
 *  mounted window can read the latest status even if the paste already finished.
 */
export type WalkthroughReady = WalkthroughReady_Serialize | WalkthroughReady_Deserialize;

/**
 *  Transient delivery information for the non-activating ready window. A newly
 *  mounted window can read the latest status even if the paste already finished.
 */
export type WalkthroughReady_Deserialize = {
	id: string,
	version: number,
	title: string,
	reference?: string | null,
	shotCount: number,
	durationSec: number,
	writtenUp: boolean,
	copied?: boolean | null,
	exportFormat: string,
	pastePending: boolean,
	writeUpError?: string | null,
	pasteStatus?: string | null,
};

/**
 *  Transient delivery information for the non-activating ready window. A newly
 *  mounted window can read the latest status even if the paste already finished.
 */
export type WalkthroughReady_Serialize = {
	id: string,
	version: number,
	title: string,
	reference: string | null,
	shotCount: number,
	durationSec: number,
	writtenUp: boolean,
	copied: boolean | null,
	exportFormat: string,
	pastePending: boolean,
	writeUpError: string | null,
	pasteStatus: string | null,
};

/**  Screenshot capture mode for walkthroughs. */
export type WalkthroughSnapMode = "region" | "window" | "screen" | "delayed";

export type WalkthroughWriting = {
	id: string,
	operation: string,
	automatic: boolean,
	stopping: boolean,
};

/**  A saved webhook subscription (Settings > Hooks). */
export type WebhookConfig = WebhookConfig_Serialize | WebhookConfig_Deserialize;

/**  A saved webhook subscription (Settings > Hooks). */
export type WebhookConfig_Deserialize = {
	id: string,
	name: string,
	url: string,
	events?: string[],
	enabled?: boolean,
};

/**  A saved webhook subscription (Settings > Hooks). */
export type WebhookConfig_Serialize = {
	id: string,
	name: string,
	url: string,
	events: string[],
	enabled: boolean,
};

/**  Named AI write-up prompt preset. */
export type WriteUpStyle = {
	id: string,
	name: string,
	instructions: string,
};

/**
 *  Write-ups normally reuse a storyboard preview. Older markup revisions
 *  may need their own thumbnail after the original frame was replaced.
 */
export type WriteupScreenshot = WriteupScreenshot_Serialize | WriteupScreenshot_Deserialize;

/**
 *  Write-ups normally reuse a storyboard preview. Older markup revisions
 *  may need their own thumbnail after the original frame was replaced.
 */
export type WriteupScreenshot_Deserialize = {
	id: string,
	shotId?: string | null,
	imageDataUrl?: string | null,
};

/**
 *  Write-ups normally reuse a storyboard preview. Older markup revisions
 *  may need their own thumbnail after the original frame was replaced.
 */
export type WriteupScreenshot_Serialize = {
	id: string,
	shotId?: string,
	imageDataUrl?: string,
};
