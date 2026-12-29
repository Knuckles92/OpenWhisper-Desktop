import { useCallback, useEffect, useState } from "react";

const confirmationMs = 5_000;

// A delayed timer (for example in a hidden webview) must never extend the
// time allowed to discard, or let a prior prompt cancel another recording.
export function createWalkthroughCancel(show: (id: string | null) => void) {
  let pending: string | null = null;
  let deadline = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function clear() {
    clearTimeout(timer);
    pending = null;
  }

  function keep() {
    clear();
    show(null);
  }

  function request(id: string) {
    clear();
    pending = id;
    deadline = performance.now() + confirmationMs;
    timer = setTimeout(keep, confirmationMs);
    show(id);
  }

  function discard(id: string, onDiscard: () => void) {
    const confirmed = pending === id && performance.now() < deadline;
    keep();
    if (confirmed) onDiscard();
  }

  return { request, keep, discard, clear };
}

export function useWalkthroughCancel(id: string | null, busy: boolean, onDiscard: () => void) {
  const [pending, setPending] = useState<string | null>(null);
  const [guard] = useState(() => createWalkthroughCancel(setPending));
  useEffect(() => {
    guard.keep();
    return guard.clear;
  }, [guard, id, busy]);

  // A live session can contain audio even while its whole-second counter
  // still reads zero. Confirm from the moment recording starts.
  const request = useCallback(() => {
    if (id && !busy) guard.request(id);
  }, [guard, id, busy]);

  const discard = () => {
    if (id && !busy) guard.discard(id, onDiscard);
  };
  return { confirming: !!id && pending === id && !busy, request, keep: guard.keep, discard };
}
