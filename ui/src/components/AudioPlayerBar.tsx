import { useEffect, useRef, useState } from "react";
import { Pause, Play, Square, Volume2 } from "lucide-react";
import {
  audioPlaybackPause,
  audioPlaybackPlay,
  audioPlaybackSeek,
  audioPlaybackState,
  audioPlaybackStop,
  isTauriRuntime,
  subscribeEvent,
} from "../lib/ipc";
import { formatDurationMs } from "../lib/format";

export interface AudioPlayerBarProps {
  audioPath: string;
  durationMs?: number;
  label?: string;
  /** Optional external jump trigger (e.g., clicking a meeting transcript timestamp). */
  jumpRequest?: { positionMs: number; nonce: number } | null;
  onNotify?: (message: string) => void;
}

export function AudioPlayerBar({
  audioPath,
  durationMs: fallbackDurationMs = 0,
  label,
  jumpRequest,
  onNotify,
}: AudioPlayerBarProps) {
  const [playing, setPlaying] = useState(false);
  const [positionMs, setPositionMs] = useState(0);
  const [durationMs, setDurationMs] = useState(fallbackDurationMs);
  const [isActivePath, setIsActivePath] = useState(false);
  const [busy, setBusy] = useState(false);
  const lastJumpNonceRef = useRef<number | null>(null);

  useEffect(() => {
    setDurationMs((prev) => (fallbackDurationMs > 0 ? fallbackDurationMs : prev));
  }, [fallbackDurationMs]);

  // Sync with backend playback state on mount or path change
  useEffect(() => {
    let active = true;
    void audioPlaybackState()
      .then((state) => {
        if (!active) return;
        if (state.path === audioPath) {
          setIsActivePath(true);
          setPlaying(state.playing);
          setPositionMs(state.positionMs);
          if (state.durationMs > 0) setDurationMs(state.durationMs);
        } else {
          setIsActivePath(false);
          setPlaying(false);
          setPositionMs(0);
          setDurationMs(fallbackDurationMs);
        }
      })
      .catch(() => {
        // Ignore transient playback query errors
      });
    return () => {
      active = false;
    };
  }, [audioPath, fallbackDurationMs]);

  // Subscribe to live `audio:playback` events
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;
    void subscribeEvent("audio:playback", (ev) => {
      if (!active) return;
      if (ev.path === audioPath) {
        setIsActivePath(true);
        setPlaying(ev.playing);
        setPositionMs(ev.positionMs);
        if (ev.durationMs > 0) setDurationMs(ev.durationMs);
      } else {
        setIsActivePath(false);
        setPlaying(false);
        if (ev.path === null) {
          setPositionMs(0);
        }
      }
    }).then((fn) => {
      if (!active) fn();
      else unlisten = fn;
    });
    return () => {
      active = false;
      unlisten?.();
    };
  }, [audioPath]);

  // Smooth mock scrubber progression in browser preview mode
  useEffect(() => {
    if (!playing || isTauriRuntime()) return;
    const total = durationMs || fallbackDurationMs || 42_000;
    const timer = window.setInterval(() => {
      setPositionMs((prev) => {
        const next = prev + 250;
        if (next >= total) {
          void audioPlaybackStop();
          return 0;
        }
        return next;
      });
    }, 250);
    return () => window.clearInterval(timer);
  }, [playing, durationMs, fallbackDurationMs]);

  // External seek / jump request (e.g. clicking a speaker turn in MeetingsPage)
  useEffect(() => {
    if (!jumpRequest || jumpRequest.nonce === lastJumpNonceRef.current) return;
    lastJumpNonceRef.current = jumpRequest.nonce;
    const targetMs = Math.max(0, Math.floor(jumpRequest.positionMs));
    void (async () => {
      setBusy(true);
      try {
        const res = await audioPlaybackPlay(audioPath, targetMs);
        setIsActivePath(true);
        setPlaying(res.playing);
        setPositionMs(res.positionMs);
        if (res.durationMs > 0) setDurationMs(res.durationMs);
      } catch (err) {
        onNotify?.(`Playback failed: ${String(err)}`);
      } finally {
        setBusy(false);
      }
    })();
  }, [jumpRequest, audioPath, onNotify]);

  const effectiveDuration = Math.max(durationMs, fallbackDurationMs, positionMs, 1000);
  const clampedPos = Math.max(0, Math.min(effectiveDuration, positionMs));
  const displayLabel = label ?? audioPath.split(/[/\\]/).pop() ?? "Recording audio";

  const handlePlayPause = async () => {
    if (busy) return;
    setBusy(true);
    try {
      if (playing && isActivePath) {
        const res = await audioPlaybackPause();
        setPlaying(res.playing);
        setPositionMs(res.positionMs);
      } else {
        const startAt = isActivePath && clampedPos < effectiveDuration - 250 ? clampedPos : 0;
        const res = await audioPlaybackPlay(audioPath, startAt);
        setIsActivePath(true);
        setPlaying(res.playing);
        setPositionMs(res.positionMs);
        if (res.durationMs > 0) setDurationMs(res.durationMs);
      }
    } catch (err) {
      onNotify?.(`Audio playback error: ${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await audioPlaybackStop();
      setPlaying(false);
      setIsActivePath(false);
      setPositionMs(0);
    } catch (err) {
      onNotify?.(`Could not stop playback: ${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleSeek = async (nextMs: number) => {
    setPositionMs(nextMs);
    if (!isActivePath) {
      try {
        const res = await audioPlaybackPlay(audioPath, nextMs);
        setIsActivePath(true);
        setPlaying(res.playing);
        setPositionMs(res.positionMs);
        if (res.durationMs > 0) setDurationMs(res.durationMs);
      } catch (err) {
        onNotify?.(`Seek failed: ${String(err)}`);
      }
      return;
    }
    try {
      const res = await audioPlaybackSeek(nextMs);
      setPositionMs(res.positionMs);
    } catch (err) {
      onNotify?.(`Seek failed: ${String(err)}`);
    }
  };

  return (
    <div className="ow-audio-player" role="region" aria-label={`Audio player: ${displayLabel}`}>
      <div className="ow-audio-player__controls">
        <button
          type="button"
          className={`ow-btn ow-btn--icon ${playing ? "ow-btn--primary" : "ow-btn--neutral"}`}
          onClick={() => void handlePlayPause()}
          disabled={busy}
          title={playing ? "Pause audio" : "Play audio"}
          aria-label={playing ? "Pause audio" : "Play audio"}
        >
          {playing ? <Pause size={14} /> : <Play size={14} />}
        </button>

        <button
          type="button"
          className="ow-btn ow-btn--ghost ow-btn--icon"
          onClick={() => void handleStop()}
          disabled={busy || (!playing && !isActivePath && clampedPos === 0)}
          title="Stop playback"
          aria-label="Stop playback"
        >
          <Square size={13} />
        </button>
      </div>

      <div className="ow-audio-player__track">
        <div className="ow-audio-player__meta">
          <span className="ow-audio-player__label" title={audioPath}>
            <Volume2 size={13} />
            <span>{displayLabel}</span>
          </span>
          <span className="ow-mono ow-audio-player__time">
            {formatDurationMs(clampedPos)} / {formatDurationMs(effectiveDuration)}
          </span>
        </div>

        <input
          type="range"
          className="ow-audio-player__scrubber"
          min={0}
          max={effectiveDuration}
          step={100}
          value={clampedPos}
          aria-label="Seek audio position"
          onChange={(e) => void handleSeek(Number(e.target.value))}
        />
      </div>
    </div>
  );
}
