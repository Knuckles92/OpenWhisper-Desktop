import { useId, useLayoutEffect, useRef, useState, type ReactNode, type Ref } from "react";

export interface DialogProps {
  label: string;
  /** Escape or a click on the backdrop. The dialog stays open until its owner unmounts it. */
  onClose: () => void;
  className?: string;
  ref?: Ref<HTMLDialogElement>;
  children: ReactNode;
}

/** Rendered as the first child, because React runs effects in child order. The dialog is
 * then already open when a later child asks for autofocus, even above another dialog. */
function ShowModal({ id }: { id: string }) {
  // Read during render, before anything moves the focus.
  const [opener] = useState(() => typeof document === "undefined" ? null : document.activeElement);
  useLayoutEffect(() => {
    const dialog = document.getElementById(id) as HTMLDialogElement;
    dialog.showModal();
    // showModal picks the first button, which is usually Close.
    dialog.focus({ preventScroll: true });
    return () => {
      dialog.close();
      // Wait for the removal, then only rescue focus that nothing else claimed.
      queueMicrotask(() => {
        const active = document.activeElement;
        if ((!active || active === document.body) && opener instanceof HTMLElement && opener.isConnected) {
          opener.focus({ preventScroll: true });
        }
      });
    };
  }, [id, opener]);
  return null;
}

/** A full-window native modal. The browser keeps focus inside, makes the page behind it
 * inert and stacks dialogs in opening order. `children` draws the visible panel. */
export function Dialog({ label, onClose, className = "ow-modal-backdrop", ref, children }: DialogProps) {
  const id = useId();
  const asked = useRef(false);

  return (
    <dialog
      ref={ref}
      id={id}
      className={className}
      role="dialog"
      aria-modal="true"
      aria-label={label}
      tabIndex={-1}
      onClick={event => {
        if (event.target === event.currentTarget) onClose();
      }}
      onKeyDown={event => {
        // Portals and nested dialogs bubble here too, and close themselves.
        if (event.key !== "Escape" || event.defaultPrevented) return;
        if ((event.target as Element).closest("dialog") !== event.currentTarget) return;
        event.preventDefault();
        onClose();
      }}
      onCancel={event => {
        // Escape while focus is on the page itself, or a system Back gesture.
        if (event.target !== event.currentTarget) return;
        event.preventDefault();
        asked.current = true;
        onClose();
      }}
      onClose={event => {
        if (event.target !== event.currentTarget || event.currentTarget.open) return;
        // Browsers can force a second close request through. The owner still decides.
        const alreadyAsked = asked.current;
        asked.current = false;
        event.currentTarget.showModal();
        if (!alreadyAsked) onClose();
      }}
    >
      <ShowModal id={id} />
      {children}
    </dialog>
  );
}
