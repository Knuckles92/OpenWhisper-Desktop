import { useState } from "react";
import { shortcutLabel } from "../lib/format";
import { handsFreeHint } from "../pages/quickRecord";
import {
  cancelDictation,
  getDictationState,
  startDictation,
  stopDictation,
  type AppSettings,
  type DictationState,
} from "../lib/ipc";

export interface CompactRecordViewProps {
  settings: AppSettings;
  dictationState: DictationState;
  handsFree: boolean;
  onDictationStateChange: (state: DictationState) => void;
  onNotify: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

export function CompactRecordView({
  settings,
  dictationState,
  handsFree,
  onDictationStateChange,
  onNotify,
}: CompactRecordViewProps) {
  const [busy, setBusy] = useState(false);

  const isRecording = dictationState === "recording";
  const recordKey = settings.globalHotkeysEnabled ? shortcutLabel(settings.recordToggleHotkey) : "";
  const cancelKey = settings.globalHotkeysEnabled ? shortcutLabel(settings.cancelHotkey) : "";
  const isProcessing =
    dictationState === "transcribing" ||
    dictationState === "cleaning_up" ||
    dictationState === "pasting";

  const statusText =
    dictationState === "recording"
      ? handsFree ? handsFreeHint(recordKey) : "Recording in progress..."
      : dictationState === "transcribing"
        ? "Transcribing..."
        : dictationState === "cleaning_up"
          ? "Cleaning up..."
          : dictationState === "pasting"
            ? "Pasting..."
            : "Ready to record";

  const handleStart = async () => {
    if (busy || isRecording || isProcessing) return;
    setBusy(true);
    try {
      const next = await startDictation();
      onDictationStateChange(next);
    } catch (err) {
      const actual = await getDictationState().catch(() => "idle" as DictationState);
      onDictationStateChange(actual);
      onNotify("error", `Could not start recording: ${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    if (busy || !isRecording) return;
    setBusy(true);
    try {
      const res = await stopDictation();
      onDictationStateChange(res.state);
      if (res.entry?.text) {
        onNotify("success", "Transcription ready");
      }
    } catch (err) {
      const actual = await getDictationState().catch(() => "idle" as DictationState);
      onDictationStateChange(actual);
      onNotify("error", `Could not stop recording: ${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleCancel = async () => {
    if (busy || !isRecording) return;
    setBusy(true);
    try {
      const next = await cancelDictation();
      onDictationStateChange(next);
      onNotify("info", "Recording cancelled");
    } catch (err) {
      const actual = await getDictationState().catch(() => "idle" as DictationState);
      onDictationStateChange(actual);
      onNotify("error", `Could not cancel recording: ${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="ow-compact-view" aria-label="Compact recording controls">
      <p id="statusLabel" className="ow-compact-view__status" role="status">
        {statusText}
      </p>
      <div className="ow-compact-view__row">
        <button
          id="successButton"
          type="button"
          className="ow-btn ow-btn--success ow-compact-view__btn"
          data-inactive={isRecording || isProcessing ? "true" : "false"}
          disabled={busy || isRecording || isProcessing}
          onClick={() => void handleStart()}
          title={recordKey ? `Record (${recordKey})` : "Record"}
          aria-label={isRecording ? "Recording" : "Record"}
          aria-description={recordKey || undefined}
        >
          {isRecording ? "Recording" : "Record"}
          {recordKey && <kbd aria-hidden="true">{recordKey}</kbd>}
        </button>

        <button
          id="dangerButton"
          type="button"
          className="ow-btn ow-btn--danger ow-compact-view__btn"
          data-inactive={!isRecording ? "true" : "false"}
          disabled={busy || !isRecording}
          onClick={() => void handleStop()}
          title={recordKey ? `Stop recording (${recordKey})` : "Stop recording"}
          aria-label="Stop"
          aria-description={recordKey || undefined}
        >
          Stop
          {recordKey && <kbd aria-hidden="true">{recordKey}</kbd>}
        </button>

        <button
          id="warningButton"
          type="button"
          className="ow-btn ow-btn--warning ow-compact-view__btn"
          data-inactive={!isRecording ? "true" : "false"}
          disabled={busy || !isRecording}
          onClick={() => void handleCancel()}
          title={cancelKey ? `Cancel recording (${cancelKey})` : "Cancel recording"}
          aria-label="Cancel"
          aria-description={cancelKey || undefined}
        >
          Cancel
          {cancelKey && <kbd aria-hidden="true">{cancelKey}</kbd>}
        </button>
      </div>
    </section>
  );
}
