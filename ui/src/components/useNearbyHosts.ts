import { useCallback, useEffect, useRef, useState } from "react";
import { scanRemoteHosts, type RemoteDiscoveredHost } from "../lib/ipc";

// Host discovery is independent of history, model loading and status refreshes.
// Keep the last successful list visible while a new search is in progress.
export function useNearbyHosts(open: boolean) {
  const [hosts, setHosts] = useState<RemoteDiscoveredHost[]>([]);
  const [scanning, setScanning] = useState(open);
  const [message, setMessage] = useState("");
  const ticket = useRef(0);
  const scan = useCallback(async (sweep = false) => {
    const current = ++ticket.current;
    setScanning(true);
    setMessage(sweep ? "Checking addresses on this network…" : "Looking for RustyWhisper on this network and Tailscale…");
    try {
      const found = await scanRemoteHosts(sweep);
      if (ticket.current !== current) return;
      setHosts(found);
      setMessage(found.length ? "" : sweep
        ? "No engines answered. Check sharing on the host or enter its address below."
        : "No engines found. Turn on sharing on the host, or try Check every address if your router blocks discovery.");
    } catch (error) {
      if (ticket.current === current) setMessage(`Search failed. ${String(error)}`);
    } finally {
      if (ticket.current === current) setScanning(false);
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    void scan();
    return () => { ticket.current++; };
  }, [open, scan]);
  return { hosts, scanning, scan, message };
}
