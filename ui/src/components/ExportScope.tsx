import { useId, useState } from "react";
import { calendarDay } from "../lib/historyControls";
import "./ExportScope.css";

export function initialDates(today = new Date()) {
  // Clamp to the last day of the previous month, including leap years.
  const start = new Date(today.getFullYear(), today.getMonth(), 0);
  start.setDate(Math.min(start.getDate(), today.getDate()));
  return { filter: false, from: calendarDay(start), to: calendarDay(today) };
}

type Item = { id: string; label: string };
interface Props {
  selected: boolean;
  onScope: (selected: boolean) => void;
  from: string;
  to: string;
  dateFilter: boolean;
  onDates: (filter: boolean, from: string, to: string) => void;
  only: boolean;
  onOnly: (only: boolean) => void;
  onlyLabel: string;
  items: Item[];
  checked: Set<string>;
  onChecked: (next: Set<string>) => void;
  noun: "meetings" | "transcriptions";
}

export function exportSelection(checked: Set<string>, visible: Item[], select: boolean) {
  const next = new Set(checked);
  for (const item of visible) {
    if (select) next.add(item.id);
    else next.delete(item.id);
  }
  return next;
}

export function ExportScope(props: Props) {
  const { selected, onScope, dateFilter, from, to, onDates, noun, checked } = props;
  const name = useId();
  const [query, setQuery] = useState("");
  const search = query.trim().toLowerCase();
  const visible = selected ? props.items.filter(item => item.label.toLowerCase().includes(search)) : [];
  const toggle = (items: Item[], select: boolean) => props.onChecked(exportSelection(checked, items, select));
  return <section className="ow-export-scope" aria-label="What to export">
    <div className="ow-export-scope__row">
      <label><input type="radio" name={name} checked={!selected} onChange={() => onScope(false)} />
        {noun === "meetings" ? "All past meetings" : "All history"}</label>
      <label><input type="radio" name={name} checked={selected} onChange={() => onScope(true)} />
        Selected {noun}</label>
    </div>
    {selected ? <>
      <div className="ow-export-scope__row">
        <input type="search" className="ow-input" aria-label={`Search ${noun}`} placeholder={`Search ${noun}…`}
          value={query} onChange={e => setQuery(e.target.value)} />
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={!visible.length}
          onClick={() => toggle(visible, true)}>Select all</button>
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={!visible.length}
          onClick={() => toggle(visible, false)}>Clear selection</button>
      </div>
      <div className="ow-export-scope__list" role="group" aria-label={`Matching ${noun}`}>
        {visible.length ? visible.map(item =>
          <label key={item.id}><input type="checkbox" checked={checked.has(item.id)}
            onChange={e => toggle([item], e.target.checked)} />{item.label}</label>
        ) : <p className="ow-muted">No matching {noun}.</p>}
      </div>
    </> : <>
      <label><input type="checkbox" checked={dateFilter}
        onChange={e => onDates(e.target.checked, from, to)} />Date range</label>
      {dateFilter && <div className="ow-export-scope__row">
        <label>From<input className="ow-input" type="date" value={from}
          onChange={e => onDates(true, e.target.value, to)} /></label>
        <label>To<input className="ow-input" type="date" value={to}
          onChange={e => onDates(true, from, e.target.value)} /></label>
      </div>}
      <label><input type="checkbox" checked={props.only}
        onChange={e => props.onOnly(e.target.checked)} />{props.onlyLabel}</label>
    </>}
  </section>;
}
