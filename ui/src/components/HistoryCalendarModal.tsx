import { useCallback, useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronLeft, ChevronRight, X } from "lucide-react";
import {
  listMeetings,
  type MeetingDetail,
  type RecordLocation,
  queryHistory,
  subscribeEvent,
  type HistoryEntry,
  type MeetingSummary,
} from "../lib/ipc";
import { locationLabel, mergeCopies, openMeeting, recordKey, usePairedRecords } from "../lib/pairedRecords";
import { formatDurationMs, formatDurationSec } from "../lib/format";

export interface HistoryCalendarModalProps {
  open: boolean;
  onClose: () => void;
  onOpenMeetingReader: (detail: MeetingDetail) => void;
  onOpenTranscriptViewer: (title: string, text: string, rawText?: string | null) => void;
}

type CalendarKind = "dictation" | "file" | "meeting";

interface CalendarItem extends RecordLocation {
  originDeviceId?: string;
  originDeviceName?: string;
  meetingId?: string;
  id: string;
  kind: CalendarKind;
  title: string;
  text: string;
  rawText?: string;
  createdAt: Date;
  durationSec: number;
  dayKey: string;
}

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTH_NAMES = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];
const MONTH_INITIALS = ["J", "F", "M", "A", "M", "J", "J", "A", "S", "O", "N", "D"];

function toDayKey(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

export function HistoryCalendarModal({
  open,
  onClose,
  onOpenMeetingReader,
  onOpenTranscriptViewer,
}: HistoryCalendarModalProps) {
  const today = useMemo(() => new Date(), []);
  const todayKey = toDayKey(today);

  const [viewYear, setViewYear] = useState(today.getFullYear());
  const [viewMonth, setViewMonth] = useState(today.getMonth());
  const [selectedDayKey, setSelectedDayKey] = useState(todayKey);
  const [monthPickerOpen, setMonthPickerOpen] = useState(false);

  const [showDictations, setShowDictations] = useState(true);
  const [showFiles, setShowFiles] = useState(true);
  const [place, setPlace] = useState("all");
  const [showMeetings, setShowMeetings] = useState(true);

  const [localHistory, setHistory] = useState<HistoryEntry[]>([]);
  const [localMeetings, setMeetings] = useState<MeetingSummary[]>([]);
  const [message, setMessage] = useState("");
  const notes = usePairedRecords(open ? "dictation" : null, 500);
  const calls = usePairedRecords(open ? "meeting" : null, 500);
  const notice = message || notes.notice || calls.notice;
  const host = notes.list?.host || calls.list?.host;
  const fromHost = Boolean(host && place === "host");
  const history = useMemo(() => mergeCopies(fromHost ? [] : localHistory, notes.list?.dictations ?? [], notes.list), [localHistory, notes.list, fromHost]);
  const meetings = useMemo(() => mergeCopies(fromHost ? [] : localMeetings, calls.list?.meetings ?? [], calls.list), [localMeetings, calls.list, fromHost]);

  // The reader stays above the calendar when a title is changed.
  useEffect(() => {
    if (!open) return;
    let active = true;
    const off = subscribeEvent("meeting:updated", event => {
      if (!active || (event.status !== "completed" && !event.deleted)) return;
      void listMeetings({ limit: 500 }).then(rows => { if (active) setMeetings(rows); }).catch(() => {});
    });
    return () => { active = false; void off.then(dispose => dispose()); };
  }, [open]);

  useEffect(() => {
    setMessage("");
    if (!open) return;
    let active = true;
    void Promise.all([
      queryHistory({ limit: 500 }).catch(() => []),
      listMeetings({ limit: 500 }).catch(() => []),
    ]).then(([hist, mtgs]) => {
      if (!active) return;
      setHistory(hist);
      setMeetings(mtgs);
    });
    return () => {
      active = false;
    };
  }, [open]);

  const allItems = useMemo<CalendarItem[]>(() => {
    const items: CalendarItem[] = [];
    for (const h of history) {
      const dt = new Date(h.createdAt);
      if (Number.isNaN(dt.getTime())) continue;
      const kind: CalendarKind =
        h.source === "upload" ? "file" : h.source === "meeting" ? "meeting" : "dictation";
      items.push({
        id: recordKey(h),
        storedOn: h.storedOn,
        alsoOn: h.alsoOn,
        originDeviceId: h.originDeviceId,
        originDeviceName: h.originDeviceName,
        kind,
        title: h.title || (kind === "file" ? "Audio file" : "Dictation"),
        text: h.text,
        rawText: h.rawText,
        createdAt: dt,
        durationSec: Math.round(h.durationMs / 1000),
        dayKey: toDayKey(dt),
      });
    }
    for (const m of meetings) {
      const dt = new Date(m.startedAt);
      if (Number.isNaN(dt.getTime())) continue;
      items.push({
        id: `mtg-${recordKey(m)}`,
        storedOn: m.storedOn,
        alsoOn: m.alsoOn,
        kind: "meeting",
        meetingId: m.id,
        originDeviceId: m.originDeviceId,
        originDeviceName: m.originDeviceName,
        title: m.title,
        text: m.storedOn ? (m.engineLabel || "Meeting") : `${m.speakerCount} speakers · ${m.wordCount.toLocaleString()} words · ${m.engineLabel}`,
        createdAt: dt,
        durationSec: m.durationSec,
        dayKey: toDayKey(dt),
      });
    }
    items.sort((a, b) => a.createdAt.getTime() - b.createdAt.getTime());
    return items;
  }, [history, meetings]);

  const origins = useMemo(() => {
    const devices = new Map<string, string>();
    for (const item of [...localHistory, ...localMeetings]) {
      if (item.originDeviceId) devices.set(item.originDeviceId, item.originDeviceName || "Paired computer");
    }
    return [...devices].sort((a, b) => a[1].localeCompare(b[1]));
  }, [localHistory, localMeetings]);
  const activePlace = fromHost || place === "local" || origins.some(([id]) => id === place.slice(5)) ? place : "all";
  const placeItems = useMemo(() => {
    if (activePlace === "all" || activePlace === "host") return allItems;
    return allItems.filter((item) =>
      activePlace === "local" ? !item.originDeviceId && !item.storedOn : item.originDeviceId === activePlace.slice(5)
    );
  }, [allItems, activePlace]);
  const filteredItems = useMemo(
    () => placeItems.filter((it) =>
      (it.kind === "dictation" && showDictations) ||
      (it.kind === "file" && showFiles) ||
      (it.kind === "meeting" && showMeetings)
    ),
    [placeItems, showDictations, showFiles, showMeetings]
  );

  const monthItems = useMemo(
    () =>
      filteredItems.filter(
        (it) => it.createdAt.getFullYear() === viewYear && it.createdAt.getMonth() === viewMonth
      ),
    [filteredItems, viewYear, viewMonth]
  );

  const monthAllKinds = useMemo(
    () =>
      placeItems.filter(
        (it) => it.createdAt.getFullYear() === viewYear && it.createdAt.getMonth() === viewMonth
      ),
    [placeItems, viewYear, viewMonth]
  );

  const dictationCount = monthAllKinds.filter((i) => i.kind === "dictation").length;
  const fileCount = monthAllKinds.filter((i) => i.kind === "file").length;
  const meetingCount = monthAllKinds.filter((i) => i.kind === "meeting").length;

  const byDay = useMemo(() => {
    const map = new Map<string, CalendarItem[]>();
    for (const item of filteredItems) {
      const list = map.get(item.dayKey);
      if (list) list.push(item);
      else map.set(item.dayKey, [item]);
    }
    return map;
  }, [filteredItems]);

  const busiestDay = useMemo(() => {
    let bestKey: string | null = null;
    let bestCount = 0;
    const seen = new Map<string, number>();
    for (const item of monthItems) {
      const c = (seen.get(item.dayKey) ?? 0) + 1;
      seen.set(item.dayKey, c);
      if (c > bestCount) {
        bestCount = c;
        bestKey = item.dayKey;
      }
    }
    return bestKey ? { key: bestKey, count: bestCount } : null;
  }, [monthItems]);

  const monthActiveDays = useMemo(
    () => new Set(monthItems.map((i) => i.dayKey)).size,
    [monthItems]
  );

  const monthTotalAudioSec = useMemo(
    () => monthItems.reduce((sum, i) => sum + i.durationSec, 0),
    [monthItems]
  );

  const streakDays = useMemo(() => {
    let streak = 0;
    const cursor = new Date(today.getFullYear(), today.getMonth(), today.getDate());
    while (byDay.has(toDayKey(cursor))) {
      streak += 1;
      cursor.setDate(cursor.getDate() - 1);
    }
    return streak;
  }, [byDay, today]);

  // 12-month trailing strip ending at viewYear/viewMonth
  const yearStrip = useMemo(() => {
    const cols: Array<{ year: number; month: number; initial: string; count: number }> = [];
    for (let offset = 11; offset >= 0; offset--) {
      const d = new Date(viewYear, viewMonth - offset, 1);
      const y = d.getFullYear();
      const m = d.getMonth();
      const count = filteredItems.filter(
        (it) => it.createdAt.getFullYear() === y && it.createdAt.getMonth() === m
      ).length;
      cols.push({ year: y, month: m, initial: MONTH_INITIALS[m], count });
    }
    return cols;
  }, [filteredItems, viewYear, viewMonth]);

  const maxYearMonthCount = Math.max(1, ...yearStrip.map((c) => c.count));

  // Calendar grid (35 or 42 cells starting Sunday)
  const gridCells = useMemo(() => {
    const firstOfMonth = new Date(viewYear, viewMonth, 1);
    const startOffset = firstOfMonth.getDay();
    const daysInMonth = new Date(viewYear, viewMonth + 1, 0).getDate();
    const totalCells = startOffset + daysInMonth > 35 ? 42 : 35;
    const cells: Array<{ date: Date; key: string; inMonth: boolean }> = [];
    for (let i = 0; i < totalCells; i++) {
      const d = new Date(viewYear, viewMonth, 1 - startOffset + i);
      cells.push({
        date: d,
        key: toDayKey(d),
        inMonth: d.getMonth() === viewMonth,
      });
    }
    return cells;
  }, [viewYear, viewMonth]);

  const stepMonth = useCallback((delta: number) => {
    const next = new Date(viewYear, viewMonth + delta, 1);
    setViewYear(next.getFullYear());
    setViewMonth(next.getMonth());
  }, [viewYear, viewMonth]);

  const jumpToToday = useCallback(() => {
    setViewYear(today.getFullYear());
    setViewMonth(today.getMonth());
    setSelectedDayKey(todayKey);
  }, [today, todayKey]);

  const selectedItems = byDay.get(selectedDayKey) ?? [];
  const openItem = useCallback(async (item: CalendarItem) => {
    if (!item.meetingId) {
      onOpenTranscriptViewer(item.title, item.text, item.rawText);
      return;
    }
    if (item.storedOn) setMessage("Getting meeting from " + item.storedOn.host + "…");
    const meeting = await openMeeting({ ...item, id: item.meetingId }).catch(err => {
      setMessage(String(err));
      return null;
    });
    if (!meeting) return;
    setMessage("");
    onOpenMeetingReader(meeting);
  }, [onOpenTranscriptViewer, onOpenMeetingReader]);

  // Keyboard navigation matching footer legend
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.target instanceof Element && e.target.closest(".ow-viewer-dialog")) return;
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
        return;
      }
      if (e.key === "PageUp") {
        e.preventDefault();
        stepMonth(-1);
        return;
      }
      if (e.key === "PageDown") {
        e.preventDefault();
        stepMonth(1);
        return;
      }
      if (e.key.toLowerCase() === "t") {
        e.preventDefault();
        jumpToToday();
        return;
      }
      if (e.key === "Enter" && selectedItems.length > 0) {
        e.preventDefault();
        const first = selectedItems[0];
        void openItem(first);
        return;
      }
      const deltaMap: Record<string, number> = {
        ArrowLeft: -1,
        ArrowRight: 1,
        ArrowUp: -7,
        ArrowDown: 7,
      };
      const delta = deltaMap[e.key];
      if (delta) {
        e.preventDefault();
        const [y, m, d] = selectedDayKey.split("-").map(Number);
        const next = new Date(y, m - 1, d + delta);
        setSelectedDayKey(toDayKey(next));
        setViewYear(next.getFullYear());
        setViewMonth(next.getMonth());
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose, stepMonth, jumpToToday, selectedDayKey, selectedItems, openItem]);

  if (!open) return null;

  const [selY, selM, selD] = selectedDayKey.split("-").map(Number);
  const selectedDate = new Date(selY, selM - 1, selD);
  const selectedWeekday = selectedDate.toLocaleDateString(undefined, { weekday: "long" });
  const selectedTitle = `${MONTH_NAMES[selM - 1]} ${selD}`;
  const selectedAudioSec = selectedItems.reduce((sum, i) => sum + i.durationSec, 0);

  return (
    <div className="ow-modal-backdrop" role="dialog" aria-modal="true" aria-label="History Calendar" onClick={onClose}>
      <div className="ow-cal-dialog" onClick={(e) => e.stopPropagation()}>
        {/* Top bar */}
        <div className="ow-cal-dialog__head">
          <div className="ow-cal-dialog__nav">
            <button type="button" className="ow-cal-today-btn" onClick={jumpToToday}>
              Today
            </button>
            <button type="button" className="ow-cal-circle-btn" onClick={() => stepMonth(-1)} aria-label="Previous month">
              <ChevronLeft size={14} />
            </button>
            <button type="button" className="ow-cal-circle-btn" onClick={() => stepMonth(1)} aria-label="Next month">
              <ChevronRight size={14} />
            </button>

            <div className="ow-cal-month-wrap">
              <button
                type="button"
                className="ow-cal-month-trigger"
                onClick={() => setMonthPickerOpen((v) => !v)}
              >
                <span>{MONTH_NAMES[viewMonth]} {viewYear}</span>
                <ChevronDown size={15} />
              </button>

              {monthPickerOpen && (
                <div className="ow-cal-month-popover">
                  <div className="ow-cal-month-popover__year">
                    <button type="button" className="ow-cal-circle-btn" onClick={() => setViewYear((y) => y - 1)}>
                      <ChevronLeft size={13} />
                    </button>
                    <strong>{viewYear}</strong>
                    <button type="button" className="ow-cal-circle-btn" onClick={() => setViewYear((y) => y + 1)}>
                      <ChevronRight size={13} />
                    </button>
                  </div>
                  <div className="ow-cal-month-popover__grid">
                    {MONTH_NAMES.map((name, idx) => (
                      <button
                        key={name}
                        type="button"
                        className={`ow-cal-month-popover__btn ${idx === viewMonth ? "is-active" : ""}`}
                        onClick={() => {
                          setViewMonth(idx);
                          setMonthPickerOpen(false);
                        }}
                      >
                        {name.slice(0, 3)}
                      </button>
                    ))}
                  </div>
                </div>
              )}
            </div>

            {streakDays > 0 && (
              <span className="ow-cal-streak-pill">{streakDays}-day streak</span>
            )}
          </div>

          {/* Kind filter chips */}
          <div className="ow-cal-dialog__filters">
            <button
              type="button"
              className={`ow-cal-filter-pill ${showDictations ? "is-on" : ""}`}
              onClick={() => setShowDictations((v) => !v)}
            >
              <span className="ow-cal-dot ow-cal-dot--dictation" />
              Dictations <strong>{dictationCount}</strong>
            </button>
            <button
              type="button"
              className={`ow-cal-filter-pill ${showFiles ? "is-on" : ""}`}
              onClick={() => setShowFiles((v) => !v)}
            >
              <span className="ow-cal-dot ow-cal-dot--file" />
              Files <strong>{fileCount}</strong>
            </button>
            <button
              type="button"
              className={`ow-cal-filter-pill ${showMeetings ? "is-on" : ""}`}
              onClick={() => setShowMeetings((v) => !v)}
            >
              <span className="ow-cal-dot ow-cal-dot--meeting" />
              Meetings <strong>{meetingCount}</strong>
            </button>

            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--icon"
              onClick={onClose}
              aria-label="Close calendar"
            >
              <X size={16} />
            </button>
          </div>
        </div>

        {/* Subheader summary */}
        <div className="ow-cal-dialog__subhead">
          {(origins.length > 0 || host) && (
            <select aria-label="Where" className="ow-cal-place" value={activePlace} onChange={(e) => setPlace(e.target.value)}>
              <option value="all">All computers</option>
              <option value="local">This computer</option>
              {host && <option value="host">Kept on {host}</option>}
              {origins.map(([id, name]) => (
                <option key={id} value={"from:" + id}>
                  From {name}{origins.some(([other, label]) => other !== id && label === name) ? " (" + id.slice(0, 8) + ")" : ""}
                </option>
              ))}
            </select>
          )}
          <div className="ow-cal-dialog__summary">
            <strong>{monthItems.length}</strong> recordings &middot;{" "}
            <strong>{formatDurationSec(monthTotalAudioSec)}</strong> of audio &middot;{" "}
            <strong>{monthActiveDays}</strong> days
            {busiestDay && (
              <>
                {" "}
                <button
                  type="button"
                  className="ow-link-btn"
                  onClick={() => setSelectedDayKey(busiestDay.key)}
                >
                  Busiest: {busiestDay.key} &middot; {busiestDay.count}
                </button>
              </>
            )}
          </div>

          {/* 12-month YearStrip */}
          <div className="ow-cal-yearstrip" aria-label="12 month activity">
            {yearStrip.map((m) => {
              const isCurrent = m.year === viewYear && m.month === viewMonth;
              const pct = m.count > 0 ? Math.max(20, Math.round((m.count / maxYearMonthCount) * 100)) : 8;
              return (
                <button
                  key={`${m.year}-${m.month}`}
                  type="button"
                  className={`ow-cal-yearstrip__col ${isCurrent ? "is-active" : ""}`}
                  onClick={() => {
                    setViewYear(m.year);
                    setViewMonth(m.month);
                  }}
                  title={`${MONTH_NAMES[m.month]} ${m.year}: ${m.count}`}
                >
                  <span className="ow-cal-yearstrip__bar-wrap">
                    <span
                      className={`ow-cal-yearstrip__bar ${m.count === 0 ? "is-empty" : ""}`}
                      style={{ height: `${pct}%` }}
                    />
                  </span>
                  <span className="ow-cal-yearstrip__lbl">{m.initial}</span>
                </button>
              );
            })}
          </div>
        </div>

        {/* Main 2-column body: MonthGrid left + Agenda panel right */}
        {notice && <div role="status" className="ow-paired-notice">{notice}</div>}
        <div className="ow-cal-dialog__body">
          <div className="ow-cal-grid-col">
            <div className="ow-cal-weekdays">
              {WEEKDAYS.map((w) => (
                <div key={w} className="ow-cal-weekdays__cell">
                  {w}
                </div>
              ))}
            </div>
            <div className="ow-cal-grid">
              {gridCells.map((cell) => {
                const items = byDay.get(cell.key) ?? [];
                const isSelected = cell.key === selectedDayKey;
                const isToday = cell.key === todayKey;
                const hasItems = items.length > 0;
                const heatLevel = Math.min(3, items.length);
                return (
                  <button
                    key={cell.key}
                    type="button"
                    className={`ow-cal-cell ${cell.inMonth ? "" : "ow-cal-cell--outside"} ${
                      hasItems ? `ow-cal-cell--heat-${heatLevel}` : ""
                    } ${isSelected ? "ow-cal-cell--selected" : ""}`}
                    onClick={() => {
                      setSelectedDayKey(cell.key);
                      if (!cell.inMonth) {
                        setViewYear(cell.date.getFullYear());
                        setViewMonth(cell.date.getMonth());
                      }
                    }}
                  >
                    <div className="ow-cal-cell__top">
                      <span className={`ow-cal-cell__day ${isToday ? "ow-cal-cell__day--today" : ""}`}>
                        {cell.date.getDate()}
                      </span>
                      {hasItems && <span className="ow-cal-cell__count">{items.length}</span>}
                    </div>
                    <div className="ow-cal-cell__items">
                      {items.slice(0, 3).map((it) => (
                        <div key={it.id} className="ow-cal-cell__line">
                          <span className={`ow-cal-dot ow-cal-dot--${it.kind}`} />
                          <span>{it.title}</span>
                        </div>
                      ))}
                    </div>
                    {hasItems && (
                      <div className="ow-cal-cell__bars">
                        {items.some((i) => i.kind === "dictation") && (
                          <span className="ow-cal-bar ow-cal-bar--dictation" />
                        )}
                        {items.some((i) => i.kind === "file") && (
                          <span className="ow-cal-bar ow-cal-bar--file" />
                        )}
                        {items.some((i) => i.kind === "meeting") && (
                          <span className="ow-cal-bar ow-cal-bar--meeting" />
                        )}
                      </div>
                    )}
                  </button>
                );
              })}
            </div>
          </div>

          {/* Right Day Agenda column */}
          <aside className="ow-cal-agenda">
            <div className="ow-cal-agenda__head">
              <div className="ow-row" style={{ gap: "8px" }}>
                <span className="ow-cal-agenda__weekday">{selectedWeekday}</span>
                {selectedDayKey === todayKey && (
                  <span className="ow-cal-agenda__today-pill">Today</span>
                )}
              </div>
              <h3 className="ow-cal-agenda__date">{selectedTitle}</h3>
              <p className="ow-cal-agenda__meta">
                {selectedItems.length} {selectedItems.length === 1 ? "recording" : "recordings"} &middot;{" "}
                {formatDurationSec(selectedAudioSec)} of audio
              </p>
            </div>

            <div className="ow-cal-agenda__list">
              {selectedItems.length === 0 ? (
                <div className="ow-sidebar__empty">No recordings on this day</div>
              ) : (
                selectedItems.map((it) => (
                  <button
                    key={it.id}
                    type="button"
                    className={`ow-agenda-card ow-agenda-card--${it.kind}`}
                    onClick={() => void openItem(it)}
                  >
                    <div className="ow-agenda-card__top">
                      <div className="ow-row" style={{ gap: "6px" }}>
                        <span className="ow-agenda-card__time">
                          {it.createdAt.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}
                        </span>
                        <span className={`ow-chip ow-chip--${it.kind === "file" ? "purple" : it.kind === "meeting" ? "warning" : "accent"}`}>
                          {it.kind === "file" ? "File" : it.kind === "meeting" ? "Meeting" : "Dictation"}
                        </span>
                      </div>
                      <span className="ow-agenda-card__dur">
                        {formatDurationMs(it.durationSec * 1000)}
                      </span>
                    </div>
                    {locationLabel(it) && activePlace !== "local" && <span className="ow-record-origin">{locationLabel(it)}</span>}
                    <div className="ow-agenda-card__title">{it.title}</div>
                    <p className="ow-agenda-card__excerpt">{it.text || "Nothing was transcribed"}</p>
                  </button>
                ))
              )}
            </div>
          </aside>
        </div>

        {/* Footer keyboard hints */}
        <div className="ow-cal-dialog__foot">
          Arrow keys move between days &middot; Page Up and Page Down change the month &middot; T goes to today &middot; Enter opens the day&apos;s first recording
        </div>
      </div>
    </div>
  );
}
