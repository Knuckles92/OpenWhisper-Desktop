import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import "./calendarMonthPicker.css";

export function monthKey(day: Date): number {
  return day.getFullYear() * 12 + day.getMonth();
}

interface Props {
  year: number;
  month: number;
  counts: ReadonlyMap<number, number>;
  onChoose: (year: number, month: number) => void;
  onClose: () => void;
}

const months = Array.from({length: 12}, (_, i) => i);
const yearPage = 4;

/** Shared month and year drill-down. Browsing doesn't change the calendar until a month is picked. */
export function CalendarMonthPicker({year, month, counts, onChoose, onClose}: Props) {
  const [cursor, setCursor] = useState(year * 12 + month);
  const [years, setYears] = useState(false);
  const [pageEnd, setPageEnd] = useState(year + 1);
  const panel = useRef<HTMLDivElement>(null);
  const focused = useRef<HTMLButtonElement>(null);
  const currentYear = Math.floor(cursor / 12);
  const currentMonth = cursor % 12;
  const today = new Date();
  const yearCounts = (y: number) => months.map(m => counts.get(y * 12 + m) ?? 0);
  const chooseToday = () => onChoose(today.getFullYear(), today.getMonth());
  const step = (direction: number) => {
    const delta = direction * (years ? yearPage : 1);
    setCursor(cursor + delta * 12);
    if (years) setPageEnd(pageEnd + delta);
  };
  const toggleYears = () => {
    if (!years) setPageEnd(currentYear + 1);
    setYears(!years);
  };
  const selectYear = (y: number) => {
    const busy = months.filter(m => counts.get(y * 12 + m));
    setCursor(y * 12 + (y === year ? month : busy.at(-1) ?? 0));
    setYears(false);
  };

  useLayoutEffect(() => {
    focused.current?.focus({preventScroll:true});
    panel.current?.scrollIntoView({block:"nearest", inline:"nearest"});
  }, [cursor, years]);

  useEffect(() => {
    const node = panel.current!;
    const outside = (event: Event) => {
      if (!node.parentElement?.contains(event.target as Node)) onClose();
    };
    let accumulated = 0;
    const wheel = (event: WheelEvent) => {
      event.preventDefault();
      accumulated += event.deltaY * (event.deltaMode === 1 ? 40 : 1);
      if (Math.abs(accumulated) < 80) return;
      step(Math.sign(accumulated));
      accumulated = 0;
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    node.addEventListener("wheel", wheel, {passive:false});
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
      node.removeEventListener("wheel", wheel);
    };
  });

  function handleKey(event: KeyboardEvent) {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const key = event.key.toLowerCase();
    if (key === "escape") {
      if (years) toggleYears();
      else {
        panel.current?.parentElement?.querySelector("button")?.focus();
        onClose();
      }
    } else if (key === "y") toggleYears();
    else if (key === "home" || key === "t") chooseToday();
    else if (key === "pageup" || key === "pagedown") step(key === "pageup" ? -1 : 1);
    else if (["arrowup", "arrowdown", "arrowleft", "arrowright"].includes(key)) {
      const delta = key === "arrowup" || key === "arrowleft" ? -1 : 1;
      if (years) {
        const target = currentYear - delta;
        if (target > pageEnd || target <= pageEnd - yearPage) setPageEnd(pageEnd - delta * yearPage);
        setCursor(target * 12 + currentMonth);
      } else if (key === "arrowleft" || key === "arrowright") setCursor(cursor + delta);
      else if (currentMonth + 3 * delta >= 0 && currentMonth + 3 * delta < 12) setCursor(cursor + 3 * delta);
    } else {
      // Native buttons handle Enter and Space. Keep the parent's shortcuts out.
      event.stopPropagation();
      return;
    }
    event.stopPropagation();
    event.preventDefault();
  }

  return <div className="ow-cal-month-popover" role="dialog" aria-label="Choose a month" ref={panel}
    onKeyDown={handleKey}>
    <div className="ow-cal-month-popover__year">
      <button type="button" className="ow-cal-circle-btn" aria-label={years ? "Older years" : "Previous year"}
        onClick={() => step(-1)}><ChevronLeft size={13} /></button>
      <button type="button" className="ow-cal-month-popover__btn" onClick={toggleYears}
        title={years ? "Show months (Y)" : "Choose a year (Y)"}>
        {years ? (pageEnd - yearPage + 1) + " – " + pageEnd : currentYear}
      </button>
      <button type="button" className="ow-cal-circle-btn" aria-label={years ? "Newer years" : "Next year"}
        onClick={() => step(1)}><ChevronRight size={13} /></button>
    </div>
    {years ? Array.from({length:yearPage}, (_, i) => {
      const y = pageEnd - i;
      const values = yearCounts(y);
      const maximum = Math.max(1, ...values);
      const total = values.reduce((sum, value) => sum + value, 0);
      return <button type="button" key={y} className="ow-cal-month-popover__btn ow-picker-year"
        ref={y === currentYear ? focused : null} tabIndex={y === currentYear ? 0 : -1}
        aria-label={String(y)} title={y + " · " + total} onClick={() => selectYear(y)}>
        <strong>{y}</strong>
        <span className="ow-picker-bars" aria-hidden="true">
          {values.map((count, i) => <i key={i} style={{height: Math.max(2, count / maximum * 16), opacity: count ? 1 : 0.24}} />)}
        </span>
        {total}
      </button>;
    }) : <div className="ow-cal-month-popover__grid">
      {months.map(m => {
        const date = new Date(currentYear, m, 1);
        const count = counts.get(monthKey(date)) ?? 0;
        const title = date.toLocaleDateString(undefined, {month:"long", year:"numeric"});
        return <button type="button" key={m}
          ref={m === currentMonth ? focused : null} tabIndex={m === currentMonth ? 0 : -1}
          className={"ow-cal-month-popover__btn" + (year === currentYear && month === m ? " is-active" : "")}
          title={title + " · " + count} aria-label={title} onClick={() => onChoose(currentYear, m)}>
          {date.toLocaleDateString(undefined, {month:"short"})}
          {count > 0 && <small className="ow-picker-count">{count}</small>}
        </button>;
      })}
    </div>}
    <button type="button" className="ow-cal-month-popover__btn ow-picker-today"
      title="This month (T)" onClick={chooseToday}>This month</button>
  </div>;
}
