import { useCallback, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Modal } from "./Modal";

export interface ConfirmRequest {
  title: string;
  message: string;
  /** Names what happens, such as "Remove plugin". */
  action: string;
  danger?: boolean;
}

/** An in-app replacement for window.confirm, which shows a browser box naming tauri.localhost.
 * Render `confirmation` anywhere in the component that asks. */
export function useConfirm(): { ask: (request: ConfirmRequest) => Promise<boolean>; confirmation: ReactNode } {
  const [request, setRequest] = useState<ConfirmRequest | null>(null);
  const resolve = useRef<((answer: boolean) => void) | null>(null);

  const answer = useCallback((approved: boolean) => {
    resolve.current?.(approved);
    resolve.current = null;
    setRequest(null);
  }, []);
  const ask = useCallback((next: ConfirmRequest) => new Promise<boolean>(done => {
    resolve.current?.(false);
    resolve.current = done;
    setRequest(next);
  }), []);

  const confirmation = request && createPortal(
    <Modal open title={request.title} onClose={() => answer(false)} footer={<>
      <button type="button" autoFocus className="ow-btn ow-btn--neutral" onClick={() => answer(false)}>Cancel</button>
      <button type="button" className={`ow-btn ${request.danger ? "ow-btn--danger" : "ow-btn--primary"}`}
        onClick={() => answer(true)}>{request.action}</button>
    </>}>
      <p>{request.message}</p>
    </Modal>, document.body);
  return { ask, confirmation };
}
