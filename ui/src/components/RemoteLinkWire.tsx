import { useEffect, useRef, useState } from "react";
import { subscribeEvent, type RemoteActivity, type RemoteStatusInfo } from "../lib/ipc";
import "./remoteLinkWire.css";

// Speech activity is a small independent event, so each preview packet
// doesn't reload pairing, record transfer or model information.
export function useRemoteActivity(status?: RemoteStatusInfo | null) {
  const [activity, setActivity] = useState<RemoteActivity>();
  useEffect(() => { setActivity(status?.linkActivity); }, [status]);
  useEffect(() => {
    if (!status?.connected) return;
    const stop = subscribeEvent("remote:activity", setActivity);
    return () => { void stop.then(unsubscribe => unsubscribe()); };
  }, [status?.connected]);
  return status?.connected ? activity : undefined;
}

interface Props {
  activity?: RemoteActivity;
  beat?: number;
  connected: boolean;
  connecting?: boolean;
}

export function RemoteLinkWire({ activity, beat = 0, connected, connecting }: Props) {
  const replies = activity?.replies ?? 0;
  const busy = !!activity?.busy;
  const last = useRef({ replies, beat, connected });
  const reply = useRef<HTMLElement>(null);
  const heartbeat = useRef<HTMLElement>(null);

  useEffect(() => {
    const previous = last.current;
    last.current = { replies, beat, connected };
    if (!connected || !previous.connected || document.hidden ||
        matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const returning = [
      { transform: "translateX(100%)", opacity: 0 },
      { opacity: 1, offset: 0.5 },
      { transform: "translateX(0)", opacity: 0 },
    ];
    if (replies > previous.replies) {
      reply.current?.animate(returning, { duration: 420, easing: "ease-in-out" });
    }
    if (beat > previous.beat && !busy) {
      heartbeat.current?.animate(returning, { duration: 900, easing: "ease-in-out" });
    }
  }, [busy, replies, beat, connected]);

  return <span className="ow-remote-wire" aria-hidden="true"
    data-state={connected ? "connected" : connecting ? "connecting" : "offline"}>
    {connected && <>
      <i ref={reply} className="ow-remote-wire__reply" />
      <i ref={heartbeat} className="ow-remote-wire__beat" />
      {busy && <><i className="ow-remote-wire__send" /><i className="ow-remote-wire__send" /></>}
    </>}
    {!connected && connecting && <><i /><i /><i /></>}
  </span>;
}
