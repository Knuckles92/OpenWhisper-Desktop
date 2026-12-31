import { useEffect, useRef, useState } from "react";
import { CheckCircle2, Mic, Volume2 } from "lucide-react";
import { Modal } from "../components";
import { IS_MAC } from "../lib/platform";
import { installSpeechPackage } from "../components/SpeechSetup";
import { formatBytes } from "../lib/format";
import {
  checkMeetingAudio, closeMeetingSetup, inspectMeetingSetup, installSpeakerModel,
  macAccess, openMeetingSetup, subscribeEvent, type MeetingCheckProgress, type MeetingCheckResult,
  type MeetingSetupModels, type MeetingSignal,
} from "../lib/ipc";

const signal: Record<MeetingSignal, string> = {
  detected: "Signal detected", quiet: "No signal detected", no_blocks: "No audio received",
  open_failed: "Could not open", tone_failed: "Could not play the test sound",
  disabled: "Off for this meeting", unchecked: "Not checked",
};

export function setupAction(models: MeetingSetupModels | null, audio: MeetingCheckResult | null, starting: boolean) {
  const ready = models?.ready && audio?.microphone === "detected" &&
    (audio.systemAudio === "detected" || audio.systemAudio === "disabled");
  if (ready) return { label: starting ? "Start Meeting" : "Done", complete: audio.systemAudio === "detected", captureOnly: false };
  if (!starting || !models || models.speechError || !audio || (models.remote && models.missing.length)) return null;
  if (models.missing.length) return { label: "Start without live transcription", complete: false, captureOnly: true };
  const unverified = audio.microphone !== "detected" || !["detected", "disabled"].includes(audio.systemAudio);
  return { label: unverified ? "Start with unverified audio" : "Start with basic speaker labels",
    complete: false, captureOnly: false };
}

function advice(audio: MeetingCheckResult | null) {
  if (!audio) return "";
  const lines = [];
  if (audio.microphone !== "detected") lines.push(audio.microphone === "quiet"
    ? "Speak closer to the microphone or turn up the input level."
    : "Check the selected microphone and microphone access.");
  if (!["detected", "disabled"].includes(audio.systemAudio)) {
    lines.push("Select your speakers or headphones as the default output and check the volume.");
  }
  return lines.join(" ");
}

type Phase = "inspect" | "download" | "check" | "close" | "idle";

export function MeetingSetup({ starting, system, offline, onExit }: {
  starting: boolean;
  system: boolean;
  offline: boolean;
  onExit: (start: boolean, audioOnly: boolean) => void;
}) {
  const [models, setModels] = useState<MeetingSetupModels | null>(null);
  const [audio, setAudio] = useState<MeetingCheckResult | null>(null);
  const [sample, setSample] = useState<MeetingCheckProgress | null>(null);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  const [phase, setPhase] = useState<Phase>("inspect");
  const session = useRef<string | null>(null);
  const closing = useRef(false);
  const action = setupAction(models, audio, starting);
  const speakers = models?.speakers;
  const needSpeakers = speakers && (!speakers.modelReady || !speakers.runtimeReady);
  const packages = models?.missing ?? [];
  const download = packages.length > 0 || (needSpeakers && !speakers.blocked);
  const blocked = offline && packages.some(pkg => pkg.kind === "model");
  const busy = phase !== "idle";
  const active = (id: string) => !closing.current && session.current === id;

  async function inspect(id: string) {
    setPhase("inspect");
    setModels(null);
    setError("");
    try {
      const next = await inspectMeetingSetup(id);
      if (active(id)) setModels(next);
    } catch (err) {
      if (active(id)) setError(String(err));
    } finally {
      if (active(id)) setPhase("idle");
    }
  }

  useEffect(() => {
    let mounted = true;
    // Only claim the devices for a mounted dialog. Strict Mode can dispose a
    // first render immediately, before the desktop has returned a session ID.
    const start = window.setTimeout(() => {
      void openMeetingSetup().then(id => {
        if (!mounted || closing.current) return closeMeetingSetup(id, false);
        session.current = id;
        return inspect(id);
      }).catch(err => {
        if (mounted) { setError(String(err)); setPhase("idle"); }
      });
    }, 0);
    return () => {
      mounted = false;
      window.clearTimeout(start);
      const id = session.current;
      session.current = null;
      if (id && !closing.current) void closeMeetingSetup(id, false).catch(() => {});
    };
  }, []);

  async function leave(finish: boolean) {
    if (closing.current || (finish && (!action || busy))) return;
    closing.current = true;
    setPhase("close");
    const id = session.current;
    try {
      if (id) await closeMeetingSetup(id, finish && Boolean(action?.complete));
      session.current = null;
      onExit(finish && starting, finish && !!action?.captureOnly);
    } catch (err) {
      closing.current = false;
      setPhase("idle");
      setError(String(err));
    }
  }

  async function prepare() {
    const id = session.current;
    if (!id || busy || blocked) return;
    setError("");
    setPhase("download");
    setMessage("Preparing meeting files…");
    try {
      for (const pkg of packages) {
        if (!active(id)) return;
        await installSpeechPackage(pkg, setMessage);
      }
      if (needSpeakers && !speakers.blocked && active(id)) {
        setMessage("Installing the speaker identification model…");
        await installSpeakerModel(true);
      }
      if (active(id)) await inspect(id);
    } catch (err) {
      if (active(id)) { await inspect(id); setError(String(err)); }
    }
  }

  async function verify() {
    const id = session.current;
    if (!id || busy) return;
    setError("");
    setPhase("check");
    setAudio(null);
    setSample({ system: false, remainingMs: 6000, level: 0 });
    let off: (() => void) | undefined;
    try {
      off = await subscribeEvent("meeting:audio-check", event => {
        if (active(id) && event.id === id) setSample(event.sample);
      }, { requireNativeListener: true });
      if (!active(id)) return;
      const result = await checkMeetingAudio(id, system);
      if (active(id)) setAudio(result);
    } catch (err) {
      if (active(id)) setError(String(err));
    } finally {
      off?.();
      if (active(id)) { setSample(null); setPhase("idle"); }
    }
  }

  const speakerStatus = models?.remoteSpeakers != null
    ? (models.remoteSpeakers ? "Available on the paired computer" : "Unavailable on the paired computer. The meeting will use Me and Others.")
    : !speakers ? "Off (Me and Others)" : speakers.blocked ?? (needSpeakers ? "Download needed" : "Local model installed");
  const hint = phase === "close" ? (sample ? "Closing the audio check…" : "Closing…")
    : sample ? (sample.system ? "Checking system audio with a short tone." : "Say a few words into your microphone.") +
        " " + Math.ceil(sample.remainingMs / 1000) + " s left."
    : action?.captureOnly ? "This records locally without notes. Install the speech files later and recover the meeting to transcribe it."
    : action?.complete ? "Ready to start a meeting."
    : action && models?.ready && audio?.microphone === "detected" && !system
      ? "Microphone ready. Check system audio before using it in a future meeting." : advice(audio);

  return <Modal open title="Set up Meeting Mode" onClose={() => void leave(false)} footer={<>
    <button className="ow-btn ow-btn--neutral" disabled={phase === "close"}
      onClick={() => void leave(false)}>{starting ? "Back" : "Close"}</button>
    <button className="ow-btn ow-btn--primary" disabled={!action || busy}
      onClick={() => void leave(true)}>{action?.label ?? (starting ? "Start Meeting" : "Done")}</button>
  </>}>
    <div className="ow-meeting-setup">
      {models ? <section>
        <strong>Speech transcription</strong>
        <div>{models.speechError ?? (models.speech + (packages.length ? " · Download needed" : models.remote ? " · Ready" : " · Local files ready"))}</div>
        <strong>Live speaker labels</strong>
        <div>{speakerStatus}</div>
        {packages.map(p => <small key={p.id}>{p.name} · {formatBytes(p.sizeBytes)} · {p.kind === "model" ? "Hugging Face" : "GitHub"}</small>)}
        {needSpeakers && !speakers.blocked && <small>Speaker files · {formatBytes(speakers.downloadBytes)} · Hugging Face and GitHub</small>}
        {blocked && <div>Speech model downloads are disabled in Downloads settings.</div>}
        {download && <button className="ow-btn ow-btn--sm ow-btn--neutral" disabled={busy || blocked}
          onClick={() => void prepare()}>Download missing files</button>}
        {phase === "download" && <div role="status">{message} The current download continues if you close setup.</div>}
      </section> : phase === "inspect" && <div role="status">Checking speech and speaker identification…</div>}
      {(!models?.ready && session.current && !busy) && <button className="ow-studio-link"
        onClick={() => void inspect(session.current!)}>Recheck speech and speakers</button>}
      <section className="ow-meeting-setup-audio">
        {([false, true] as const).map(output => {
          const result = output ? audio?.systemAudio ?? (system ? "unchecked" : "disabled") : audio?.microphone ?? "unchecked";
          return <div key={String(output)}>
            <div className="ow-meeting-setup-source">
              {output ? <Volume2 size={16} /> : <Mic size={16} />}
              <strong>{output ? "System audio" : audio?.microphoneName ? "Microphone (" + audio.microphoneName + ")" : "Microphone"}</strong>
              {result === "detected" && <CheckCircle2 size={16} />}
              <span>{sample && sample.system === output ? "Checking…" : sample?.system && !output ? "Checked" : signal[result]}</span>
            </div>
            {sample && (!output || system) && <meter aria-label={output ? "System audio level" : "Microphone level"}
              value={sample.system === output ? sample.level : 0} />}
          </div>;
        })}
        {!audio && !sample && <div>Speak into your microphone when prompted. {system ? "RustyWhisper then plays a short tone to check system audio. " : ""}Test audio is discarded.</div>}
        <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy || !session.current}
          onClick={() => void verify()}>{audio ? "Check audio again" : "Check audio"}</button>
        <div role="status">{hint}</div>
        {IS_MAC && system && audio && !busy && ["open_failed", "quiet", "no_blocks"].includes(audio.systemAudio) &&
          <div>
            In System Settings → Privacy &amp; Security → Screen &amp; System Audio Recording, allow
            RustyWhisper under System Audio Recording Only, then check audio again. On older versions
            of macOS, the fallback recorder needs Screen Recording permission.
            <button type="button" className="ow-btn ow-btn--sm ow-btn--neutral"
              onClick={() => void macAccess("open_screen_recording").catch(err => setError(String(err)))}>
              Request Screen Recording for fallback
            </button>
          </div>}
        {error && <div role="alert" className="ow-mtg-warning">{error}</div>}
      </section>
    </div>
  </Modal>;
}
