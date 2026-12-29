import { useEffect, useState } from "react";
import { formatDurationSec } from "../lib/format";
import { audioPlaybackState, type AudioPlaybackState } from "../lib/ipc";

/** Only the active row polls the player. A paired recording can have a new
 * temporary path each time, so match the path returned by this playback. */
export function HistoryPlaybackLine({ initial, onEnd }: {
  initial: AudioPlaybackState;
  onEnd: () => void;
}) {
  const [state, setState] = useState(initial);
  useEffect(() => {
    let closed = false;
    let timer = 0;
    async function refresh() {
      try {
        const current = await audioPlaybackState();
        if (closed) return;
        if (!current.playing || current.path !== initial.path) {
          onEnd();
          return;
        }
        setState(current);
        timer = window.setTimeout(refresh, 200);
      } catch {
        if (!closed) onEnd();
      }
    }
    void refresh();
    return () => {
      closed = true;
      window.clearTimeout(timer);
    };
  }, [initial.path, onEnd]);

  if (!state.playing || !state.durationMs) return null;
  const elapsed = Math.min(state.durationMs, Math.max(0, state.positionMs));
  const clock = formatDurationSec(elapsed / 1000) + " / " + formatDurationSec(state.durationMs / 1000);
  return <div className="ow-hist-playback">
    <progress value={elapsed} max={state.durationMs} aria-label="Recording playback" aria-valuetext={clock} />
    <span>{clock}</span>
  </div>;
}
