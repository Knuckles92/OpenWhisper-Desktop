import { useEffect, useState } from "react";
import "./components.css";
import { closeReaderWindow, getMeetingDetail, readReaderWindow, type MeetingDetail, type ReaderDocument } from "../lib/ipc";
import { TranscriptViewerModal } from "./TranscriptViewerModal";

type Loaded = { source: ReaderDocument; meeting?: MeetingDetail };

async function loadReader(): Promise<Loaded> {
  const source = await readReaderWindow();
  if (!source.meetingId) return { source };
  const meeting = await getMeetingDetail(source.meetingId);
  if (!meeting) throw new Error("Meeting no longer available.");
  return { source, meeting };
}

export default function ReaderWindow() {
  const [loaded, setLoaded] = useState<Loaded>();
  const [retry, setRetry] = useState(0);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState<{ message: string; error: boolean }>();
  useEffect(() => {
    let active = true;
    setError("");
    void loadReader().then(value => {
      if (active) setLoaded(value);
    }).catch(err => {
      if (active) setError(String(err));
    });
    return () => { active = false; };
  }, [retry]);

  useEffect(() => {
    if (!notice || notice.error) return;
    const timer = window.setTimeout(() => setNotice(undefined), 3000);
    return () => window.clearTimeout(timer);
  }, [notice]);

  function close() {
    void closeReaderWindow().catch(err => setNotice({ error: true, message: String(err) }));
  }

  return <div className="ow-reader-window">
    {loaded ? <TranscriptViewerModal open standalone
      {...loaded.source}
      initialPageId={loaded.source.pageId} initialRaw={loaded.source.raw}
      title={loaded.meeting?.title || loaded.source.title}
      meeting={loaded.meeting}
      onMeetingUpdated={(previous, meeting) => setLoaded(current =>
        current?.meeting === previous ? { ...current, meeting } : current)}
      onClose={close}
      onNotify={(kind, message) => setNotice({ error: kind === "error", message })}
    /> : error ? <div role="alert">
      <p>{error}</p>
      <button type="button" className="ow-btn ow-btn--neutral" onClick={() => setRetry(n => n + 1)}>Try again</button>
      <button type="button" className="ow-btn ow-btn--ghost" onClick={close}>Close</button>
    </div> : <span role="status">Opening document…</span>}
    {notice && <div className="ow-reader-window__notice" role={notice.error ? "alert" : "status"}>
      {notice.message}
      <button type="button" className="ow-btn ow-btn--ghost" onClick={() => setNotice(undefined)}>Dismiss</button>
    </div>}
  </div>;
}
