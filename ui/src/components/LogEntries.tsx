import { memo, useLayoutEffect, useRef, useState, type MouseEvent } from "react";
import type { LogPage } from "../lib/ipc";
import { shortDate } from "../lib/logFilters";

/** Local selection copies the lines as written. Export goes through a separate review. */
export const LogEntries = memo(function LogEntries({ page, dated }: { page: LogPage; dated: boolean }) {
  const list = useRef<HTMLDivElement>(null);
  const anchor = useRef(0);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [popup, setPopup] = useState<{ x: number; y: number }>();
  const records = page.records;
  useLayoutEffect(() => {
    setSelected(new Set());
    setPopup(undefined);
    anchor.current = 0;
    if (list.current) list.current.scrollTop = list.current.scrollHeight;
  }, [page]);

  function select(event: MouseEvent, i: number) {
    if (event.shiftKey) {
      const start = Math.min(i, anchor.current);
      setSelected(new Set(Array.from({ length: Math.abs(i - anchor.current) + 1 }, (_, j) => start + j)));
    } else {
      const next = new Set(event.ctrlKey || event.metaKey ? selected : []);
      if (next.has(i)) next.delete(i);
      else next.add(i);
      anchor.current = i;
      setSelected(next);
    }
  }

  return <div className="log-entries" tabIndex={0} role="listbox" aria-label="Log entries"
    aria-multiselectable ref={list} onBlur={() => setPopup(undefined)} onScroll={() => setPopup(undefined)}
    onClick={() => setPopup(undefined)}
    onCopy={e => {
      if (!selected.size) return;
      e.preventDefault();
      e.clipboardData.setData("text/plain", records.filter((_, i) => selected.has(i)).map(r => r.raw).reverse().join(""));
    }}
    onKeyDown={e => {
      if (e.key === "Escape" && popup) {
        e.preventDefault(); e.stopPropagation(); setPopup(undefined); return;
      }
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
        e.preventDefault();
        setSelected(new Set(records.keys()));
      }
    }}>
    {records.map((_, index) => {
      const i = records.length - index - 1;
      const r = records[i];
      const split = r.message.indexOf("\n");
      const warning = ["WARN", "WARNING"].includes(r.level);
      const error = ["ERROR", "CRITICAL"].includes(r.level);
      return <div key={i} role="option" aria-selected={selected.has(i)}
        className={`log-entry ${dated ? "dated" : ""} ${warning ? "warning" : error ? "error" : ""}`}
        onClick={event => { list.current?.focus({ preventScroll: true }); select(event, i); }} onContextMenu={e => {
          e.preventDefault();
          list.current?.focus();
          if (!selected.has(i)) select(e, i);
          setPopup({ x: Math.min(e.clientX, innerWidth - 310), y: Math.min(e.clientY, innerHeight - 53) });
        }}>
        <time>{dated && r.day ? shortDate(r.day) + " " : ""}{r.time}</time>
        <span title={r.level}>{r.area}</span>
        <div>{split < 0 ? r.message : r.message.slice(0, split)}
          {split >= 0 && <pre>{r.message.slice(split + 1)}</pre>}
        </div>
      </div>;
    })}
    {popup && <button type="button" className="log-btn log-copy-raw" style={{ left: popup.x, top: popup.y }}
      onMouseDown={e => e.preventDefault()} onClick={() => document.execCommand("copy")}>Copy selected lines as written</button>}
  </div>;
});
