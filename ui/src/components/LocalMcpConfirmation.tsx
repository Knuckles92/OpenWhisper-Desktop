import { createPortal } from "react-dom";
import { Modal } from "./Modal";
import { StatusBanner } from "./StatusBanner";

interface Props {
  open: boolean;
  port: number;
  onClose: () => void;
  onStart: () => void;
}

export function LocalMcpConfirmation({ open, port, onClose, onStart }: Props) {
  if (!open) return null;
  return createPortal(
    <Modal
      open
      title="Start the local MCP server?"
      subtitle={`Only this computer can connect at http://127.0.0.1:${port}/mcp.`}
      onClose={onClose}
      footer={<>
        <button type="button" className="ow-btn ow-btn--neutral" autoFocus onClick={onClose}>
          Cancel
        </button>
        <button type="button" className="ow-btn ow-btn--primary" onClick={() => { onClose(); onStart(); }}>
          Start server
        </button>
      </>}
    >
      <StatusBanner
        tone="info"
        message="Connected assistants can read saved dictations, meetings and walkthroughs. Review permissions for live events, meeting notes and recording controls in Settings → API & MCP."
      />
    </Modal>,
    document.body
  );
}
