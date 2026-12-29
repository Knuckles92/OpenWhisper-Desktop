import { useLayoutEffect, useRef } from "react";

// On smaller windows the panes stack. Reveal the new controls even when the
// user scrolled down to a recent item or file drop zone to reach this view.
export function useStudioScroll(view: string) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (ref.current) ref.current.scrollTop = 0;
  }, [view]);
  return ref;
}
