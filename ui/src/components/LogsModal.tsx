import { useEffect, useRef, useState, type MouseEvent } from "react";
import { X } from "lucide-react";
import { beginLogReview, finishLogReview, openLogsFolder, readLogs, revealLogExport,
  type LogFilter, type LogPage, type LogPreview } from "../lib/ipc";
import { daysLabel, levelFilter, logScopes, shortDate, sizeText, totals } from "../lib/logFilters";
import { LogShare } from "./LogShare";
import { LogEntries } from "./LogEntries";
import "./LogsModal.css";

interface Props {
  focusExport: boolean;
  onClose: () => void;
  onNotify: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

function ExportMenu({ filter, page, begin }: {
  filter: LogFilter; page: LogPage; begin: (filter: LogFilter, crash: boolean) => void;
}) {
  const scopes = logScopes(page, filter);
  const [index, setIndex] = useState(0);
  const [crash, setCrash] = useState(true);
  if (!scopes.length) return null;
  return <div className="log-menu" role="group" aria-label="Choose what to export">
    {scopes.map((scope, i) => <label key={scope.label}>
      <input type="radio" name="log-scope" checked={i === index} onChange={() => setIndex(i)} />
      <span><b>{scope.label}</b><small>{scope.count.toLocaleString()} {scope.count === 1 ? "entry" : "entries"}, {sizeText(scope.bytes)}</small></span>
    </label>)}
    {!!page.crashBytes && <label className="log-include">
      <input type="checkbox" checked={crash} onChange={e => setCrash(e.target.checked)} />
      Add the crash log ({sizeText(page.crashBytes)})
    </label>}
    <button className="log-btn log-primary" onClick={() => begin(scopes[index].filter, !!page.crashBytes && crash)}>
      Check, then copy or save…
    </button>
  </div>;
}

const initial: LogFilter = { day: "latest", days: [], level: "all", search: "", crash: false };
const format = (n: number) => n.toLocaleString();

function LogCounts({ warnings, errors }: { warnings: number; errors: number }) {
  return <span className="log-counts">
    {!!errors && <span className="is-error" aria-label={`${errors} errors`}>● {format(errors)}</span>}
    {!!warnings && <span className="is-shown" aria-label={`${warnings} warnings`}>● {format(warnings)}</span>}
  </span>;
}

export function LogsModal({ focusExport, onClose, onNotify }: Props) {
  const [filter, setFilter] = useState(initial);
  const [result, setResult] = useState<{ filter: LogFilter; page: LogPage }>();
  const [error, setError] = useState("");
  const [saved, setSaved] = useState("");
  const [menu, setMenu] = useState(false);
  const [review, setReview] = useState<LogPreview>();
  const [busy, setBusy] = useState(false);
  const opening = useRef(focusExport);
  const dayAnchor = useRef<string>("");
  const search = useRef<HTMLInputElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const revision = useRef<number | null>(null);
  const page = result?.page;
  const ready = result?.filter === filter;
  const active = filter.day && page ? { ...filter, day: undefined, days: page.days.slice(0, 1).map(d => d.day) } : filter;
  const anyLogs = !!page && (!!page.days.length || !!page.crashBytes || !!page.matched);
  const crash = active.crash;
  const days = active.days;
  const warnings = ["warnings_only", "warnings"].includes(active.level);
  const errors = ["errors", "warnings"].includes(active.level);
  const allDays = page?.days ?? [];
  const sum = totals(allDays.filter(d => !days.length || days.includes(d.day)));
  const max = Math.max(1, ...allDays.map(d => d.records));
  const filtered = !!active.search || active.level !== "all";

  useEffect(() => {
    const old = document.activeElement;
    dialog.current?.focus();
    return () => {
      if (revision.current != null) void finishLogReview(revision.current, "close").catch(() => {});
      if (old instanceof HTMLElement) old.focus();
    };
  }, []);

  useEffect(() => {
    let ignore = false;
    const timer = setTimeout(() => {
      void readLogs(filter).then(next => {
        if (ignore) return;
        const remaining = filter.days.filter(d => next.days.some(item => item.day === d));
        if (remaining.length < filter.days.length || (filter.crash && !next.crashBytes)) {
          setFilter({ ...filter, days: remaining, day: remaining.length ? undefined : "latest", crash: false });
          return;
        }
        setResult({ page: next, filter });
        setError("");
      }).catch(e => { if (!ignore) setError(String(e)); });
    }, filter.search ? 150 : 0);
    return () => { ignore = true; clearTimeout(timer); };
  }, [filter]);

  function update(patch: Partial<LogFilter>) {
    setMenu(false);
    setFilter({ ...active, ...patch });
  }

  async function begin(selection: LogFilter, includeCrash: boolean) {
    setBusy(true);
    setError("");
    setMenu(false);
    try {
      const preview = await beginLogReview(selection, includeCrash);
      if (!dialog.current) { void finishLogReview(preview.id, "close"); return; }
      revision.current = preview.id;
      setReview(preview);
      dialog.current.focus();
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }

  function closeReview(file?: string) {
    if (file) {
      setSaved(file);
      onNotify("success", `Saved ${file}`);
    } else if (revision.current != null) {
      void finishLogReview(revision.current, "close").catch(e => onNotify("error", String(e)));
    }
    setReview(undefined);
    revision.current = null;
    requestAnimationFrame(() => trigger.current?.focus());
  }

  function toggleExport() {
    if (!ready || !anyLogs || busy) return;
    if (crash || (!allDays.length && !page?.matched)) void begin({ ...active, crash: true }, true);
    else if (!allDays.length) void begin(active, false);
    else setMenu(!menu);
  }
  useEffect(() => {
    if (opening.current && ready && anyLogs) {
      opening.current = false;
      toggleExport();
    }
  }, [ready, anyLogs]);

  function chooseDay(event: MouseEvent, day: string) {
    const anchor = dayAnchor.current || days[0];
    let picked = [day];
    if (event.shiftKey && anchor) {
      const a = allDays.findIndex(d => d.day === anchor);
      const b = allDays.findIndex(d => d.day === day);
      if (a >= 0) picked = allDays.slice(Math.min(a, b), Math.max(a, b) + 1).map(d => d.day);
    } else {
      dayAnchor.current = day;
      if (!crash && (event.ctrlKey || event.metaKey)) {
        picked = days.includes(day) ? days.filter(d => d !== day) : [...days, day];
        if (!picked.length) picked = [day];
      }
    }
    update({ days: picked, crash: false });
  }

  function dismiss() {
    if (busy) return;
    if (review) closeReview();
    else if (menu) { setMenu(false); trigger.current?.focus(); }
    else if (document.activeElement === search.current && filter.search) update({ search: "" });
    else onClose();
  }

  return <div className="ow-modal-backdrop log-backdrop" onMouseDown={e => {
    if (e.target === e.currentTarget) dismiss();
  }}>
    <div className="log-window" ref={dialog} tabIndex={-1} role="dialog" aria-modal aria-label={review ? "Check before you share" : "Logs"}
      aria-busy={busy || !ready} onMouseDown={e => {
        if (menu && !(e.target as Element).closest(".log-menu,.log-export")) setMenu(false);
      }}
      onKeyDown={e => {
        const mod = e.ctrlKey || e.metaKey;
        const key = e.key.toLowerCase();
        if (key === "tab") {
          const nodes = Array.from(dialog.current!.querySelectorAll<HTMLElement>("button:enabled, input:enabled, [tabindex='0']"))
            .filter(n => n.getClientRects().length);
          if (e.shiftKey && (document.activeElement === nodes[0] || e.target === dialog.current)) {
            e.preventDefault(); nodes.at(-1)?.focus();
          } else if (!e.shiftKey && document.activeElement === nodes.at(-1)) { e.preventDefault(); nodes[0]?.focus(); }
          return;
        }
        if (key === "escape") dismiss();
        else if (mod && key === "s") { if (!review) toggleExport(); }
        else if ((mod && key === "r") || key === "f5") { if (!review && !busy) update({}); }
        else if (mod && key === "f") { if (!review && !crash) { search.current?.focus(); search.current?.select(); } }
        else return;
        e.preventDefault(); e.stopPropagation();
      }}>
      {review && <LogShare value={review} busy={busy} setBusy={setBusy} onClose={closeReview}
        onChange={next => { revision.current = next.id; setReview(next); }} />}
      <div className="log-browser" hidden={!!review}>
        <aside className="log-rail">
          <div className="log-days" role="group" aria-label="Days" title="Ctrl or Cmd selects several days. Shift selects a range.">
            {allDays.length > 1 && <button aria-pressed={!crash && !days.length}
              onClick={() => update({ days: [], crash: false })}>
              <span>All days <small>{allDays.length} kept</small></span><LogCounts {...totals(allDays)} />
            </button>}
            {allDays.map(d => {
              const label = daysLabel([d.day]);
              return <button key={d.day} aria-pressed={!crash && days.includes(d.day)}
                aria-label={`${label}, ${d.day}, ${d.records} entries, ${d.warnings} warnings, ${d.errors} errors`}
                onClick={e => chooseDay(e, d.day)}>
                <span>{label} {label !== shortDate(d.day) && <small>{shortDate(d.day)}</small>}</span>
                <LogCounts {...d} />
                <i style={{ width: `${100 * d.records / max}%` }} />
              </button>;
            })}
          </div>
          {!!page?.crashBytes && <button className="log-btn log-crash" aria-pressed={crash}
            onClick={() => update({ crash: true })}>Crash log
            <small>{page.crashCount ? `${page.crashCount} crash report${page.crashCount === 1 ? "" : "s"}` : sizeText(page.crashBytes)}</small>
          </button>}
          <div className="log-row">
            <button className="log-link" onClick={() => void openLogsFolder().catch(e => setError(String(e)))}>Open folder</button>
            <button className="log-link" disabled={busy} onClick={() => update({})}>Refresh</button>
          </div>
        </aside>
        <div className="log-view">
          <div className="log-tools">
            <input className="ow-input" aria-label="Search these logs" ref={search} value={active.search}
              type="search" placeholder={`Search ${daysLabel(days).toLowerCase()} (Ctrl+F)`} disabled={crash || busy}
              onChange={e => update({ search: e.target.value })} />
            <div className="log-row log-chips">
              <button className="log-btn" disabled={crash || busy} aria-pressed={!warnings && !errors}
                onClick={() => update({ level: "all" })}>All {format(sum.records)}</button>
              <button className="log-btn" disabled={crash || busy} aria-pressed={warnings}
                onClick={() => update({ level: levelFilter(!warnings, errors) })}>Warnings {format(sum.warnings)}</button>
              <button className="log-btn" disabled={crash || busy} aria-pressed={errors}
                onClick={() => update({ level: levelFilter(warnings, !errors) })}>Errors {format(sum.errors)}</button>
            </div>
            <button className="log-btn log-primary log-export" ref={trigger} disabled={!anyLogs || !ready || busy}
              aria-expanded={menu} onClick={toggleExport}>{busy ? "Checking…" : "Export…"}</button>
            <button className="log-icon" disabled={busy} aria-label="Close logs" onClick={onClose}><X size={18} /></button>
          </div>
          {menu && page && ready && <ExportMenu filter={active} page={page} begin={(f,c) => void begin(f,c)} />}
          {error && <div role="alert">{error}</div>}
          {page?.truncated && <div className="log-banner">Only the newest lines are shown. Export includes all matching entries.</div>}
          {page?.crashText != null ? <pre className="log-crash-text" tabIndex={0}>{page.crashText}</pre>
            : page?.records.length ? <LogEntries page={page} dated={days.length !== 1} />
            : <div className="log-empty">
              <b>{!ready && !error ? "Loading logs…" : filtered ? "No matching entries" : "No log entries"}</b>
              {filtered && <button className="log-link" onClick={() => update({ search: "", level: "all" })}>Clear filters</button>}
            </div>}
          <footer className="log-status" role="status">
            {crash ? "Crash reports don’t have dates." :
              `${format(page?.matched ?? 0)} ${page?.matched === 1 ? "entry" : "entries"}. Logs stay on this computer until you share them.`}
            {saved && <button className="log-link" onClick={() => void revealLogExport().catch(e => setError(String(e)))}>Show saved file</button>}
          </footer>
        </div>
      </div>
    </div>
  </div>;
}
