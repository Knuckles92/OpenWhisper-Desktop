import { useEffect, useRef, useState } from "react";
import { Mic, MicOff } from "lucide-react";
import { isTauriRuntime, type AccentPreset } from "../lib/ipc";
import { monitorMicrophone } from "../lib/micMonitor";
import {
  SAMPLE_VOICE_LOOP_S, SAMPLE_VOICE_STAGES, WaveformOverlay, continuousSampleVoiceLevel,
  sampleVoiceLevel, type OverlayLabelParts, type OverlayLookId, type OverlayPreviewLayout,
  type OverlayState, type SampleVoiceStage,
} from "../overlays";

export interface RecordingLookPreviewProps {
  value: OverlayLookId;
  deviceId?: string | null;
  isDark: boolean;
  accentPreset: AccentPreset;
  previewLayout: OverlayPreviewLayout;
  previewFontSizePt: number;
  labelParts: OverlayLabelParts;
}

const stages = {
  loop: "Full cycle",
  Recording: "Recording",
  Streaming: "Live preview",
  Processing: "Processing",
  CleaningUp: "Cleanup",
  Walkthrough: "Walkthrough",
  MomentCopied: "Copied",
  MomentCanceled: "Canceled",
  MomentLanguage: "Language",
  MomentLargeFileSplit: "Split file",
} as const;
export type PreviewStageMode = keyof typeof stages;
const cycle: Record<SampleVoiceStage["name"], OverlayState> = {
  recording: "Recording", processing: "Processing", transcribing: "Processing", done: "Hidden",
};

/** One real overlay on the same 9.4 second sample loop as the Qt preview. */
export function RecordingLookPreview({
  value, deviceId, isDark, accentPreset, previewLayout, previewFontSizePt, labelParts,
}: RecordingLookPreviewProps) {
  const [stage, setStage] = useState<PreviewStageMode>("loop");
  const [phase, setPhase] = useState<SampleVoiceStage["name"]>("recording");
  const [listen, setListen] = useState(false);
  const [device, setDevice] = useState("");
  const [error, setError] = useState("");
  const [visible, setVisible] = useState(!document.hidden);
  const [width, setWidth] = useState(300);
  const [replay, setReplay] = useState(0);
  const frame = useRef<HTMLDivElement>(null);
  const level = useRef(0);

  useEffect(() => {
    const observer = new ResizeObserver(([entry]) => setWidth(Math.min(300, Math.floor(entry.contentRect.width))));
    if (frame.current) observer.observe(frame.current);
    const changed = () => {
      setVisible(!document.hidden);
      if (document.hidden) setListen(false);
    };
    document.addEventListener("visibilitychange", changed);
    return () => {
      document.removeEventListener("visibilitychange", changed);
      observer.disconnect();
    };
  }, []);

  useEffect(() => {
    if (!listen || !visible) return;
    setDevice("");
    setError("");
    level.current = 0;
    return monitorMicrophone({
      deviceId,
      started: setDevice,
      level: (_, rms) => { level.current = rms; },
      failed: reason => {
        setListen(false);
        setError("Couldn’t open the microphone. " + String(reason).replace(/^Error: /, ""));
      },
    });
  }, [listen, visible, deviceId]);

  useEffect(() => {
    setPhase("recording");
    if (!visible || listen) return;
    const start = performance.now();
    let last = "recording";
    const tick = () => {
      const t = ((performance.now() - start) / 1000) % SAMPLE_VOICE_LOOP_S;
      if (stage === "loop") {
        const next = SAMPLE_VOICE_STAGES.filter(s => t >= s.start).at(-1)!.name;
        if (next !== last) {
          last = next;
          setPhase(next);
        }
        level.current = next === "recording" ? sampleVoiceLevel(t) : 0;
      } else {
        level.current = continuousSampleVoiceLevel(t);
      }
    };
    tick();
    const timer = window.setInterval(tick, 33);
    return () => window.clearInterval(timer);
  }, [stage, value, visible, listen, replay]);

  const state = listen ? "Recording" : stage === "loop" ? cycle[phase] : stage;
  const source = !listen ? "Playing a sample voice."
    : !device ? "Opening microphone…"
    : isTauriRuntime() ? `Listening to ${device}. Nothing is recorded.` : "Simulating microphone levels.";
  return <div className="ow-look-preview">
    <div ref={frame} className="ow-look-preview__stage" data-phase={state}>
      {visible && width > 0 && <WaveformOverlay
        key={`${value}-${stage}-${listen}-${replay}`}
        width={width} mode="preview" state={state} look={value}
        audioLevelRef={level} isDark={isDark} accentPreset={accentPreset}
        processingStage={phase === "transcribing" ? "transcribing" : "processing"}
        labelParts={labelParts} previewLayout={previewLayout} previewFontSizePt={previewFontSizePt}
        transcript={state === "Streaming" ? {stable:"These words appear ", tail:"as you speak."} : undefined}
        languageCode="EN" languageName="English" largeFileSizeMb={48.6}
        showWalkthroughControls={state === "Walkthrough"}
      />}
    </div>
    <span className="ow-muted" role="status">{error || source}</span>
    <div className="ow-look-preview__controls">
      <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" aria-pressed={listen}
        onClick={() => setListen(!listen)}>
        {listen ? <MicOff size={14}/> : <Mic size={14}/>}
        {listen ? "Stop microphone" : "Try with my microphone"}
      </button>
      {!listen && <>
        <select className="ow-select" aria-label="Preview stage" value={stage}
          onChange={e => setStage(e.currentTarget.value as PreviewStageMode)}>
          {Object.entries(stages).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
        </select>
        {stage.startsWith("Moment") &&
          <button type="button" className="ow-btn ow-btn--link ow-btn--sm" onClick={() => setReplay(replay + 1)}>Replay</button>}
      </>}
    </div>
  </div>;
}
