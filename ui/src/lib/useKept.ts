import { useCallback, useRef, useState, type Dispatch, type SetStateAction } from "react";

const kept = new Map<string, unknown>();

/**
 * useState for data a page loads each time it opens. The last value outlives the page, so coming
 * back shows it at once while the page reloads. `known` is false until something has loaded:
 * check it before saying a list is empty.
 */
export function useKept<T>(key: string, initial: T): [value: T, set: Dispatch<SetStateAction<T>>, known: boolean] {
  const [state, setState] = useState(() =>
    kept.has(key) ? { value: kept.get(key) as T, known: true } : { value: initial, known: false });
  const latest = useRef(state.value);
  const set = useCallback((next: SetStateAction<T>) => {
    latest.current = typeof next === "function" ? (next as (old: T) => T)(latest.current) : next;
    kept.set(key, latest.current);
    setState({ value: latest.current, known: true });
  }, [key]);
  return [state.value, set, state.known];
}
