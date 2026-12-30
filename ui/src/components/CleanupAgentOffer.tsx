import { useEffect, useState } from "react";
import { Modal } from "./Modal";
import {
  applyCleanupRunner,
  listInstalledAgents,
  updateSettings,
  type AppSettings,
  type InstalledAgentInfo,
} from "../lib/ipc";

export function offerableAgents(agents: InstalledAgentInfo[]) {
  return ["claude_code", "codex"].flatMap(id =>
    agents.filter(agent => agent.id === id && agent.available && agent.signedIn === true)
  );
}

/** "Claude Code CLI" and "OpenAI Codex CLI" are longer than a button needs. */
function shortName(agent: InstalledAgentInfo) {
  return agent.name.replace(/^OpenAI /, "").replace(/ CLI$/, "");
}

/** Render only after setup closes and while the default runner is untouched. */
export function CleanupAgentOffer({settings, onChange}: {
  settings: AppSettings;
  onChange: (settings: AppSettings) => void;
}) {
  const [agents, setAgents] = useState<InstalledAgentInfo[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    void listInstalledAgents().then(items => {
      if (active) setAgents(offerableAgents(items));
    }).catch(() => {});
    return () => { active = false; };
  }, []);

  const answer = async (agent?: InstalledAgentInfo) => {
    if (busy) return;
    setBusy(true);
    try {
      if (!agent) {
        onChange(await updateSettings({cleanupAgentOfferAnswered: true}));
      } else {
        const model = settings.cleanupModelMemory[agent.id] ?? "";
        const result = await applyCleanupRunner("installed-agent", model, agent.id, true);
        if (!result.applied) throw new Error("The selected agent could not be applied.");
        onChange(result.settings);
      }
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };
  if (!agents.length) return null;
  const names = agents.map(shortName).join(" or ");
  return (
    <Modal open title={`Use ${names} for AI cleanup?`}
      onClose={() => void answer()}
      footer={<>
        <button type="button" className="ow-btn ow-btn--neutral ow-modal__aside" disabled={busy}
          onClick={() => void answer()}>Keep OpenRouter</button>
        {agents.map(agent => (
          <button type="button" key={agent.id} className="ow-btn ow-btn--primary" disabled={busy}
            onClick={() => void answer(agent)}>
            Use {shortName(agent)}{settings.cleanupModelMemory[agent.id] ? " · " + settings.cleanupModelMemory[agent.id] : ""}
          </button>
        ))}
      </>}>
      <p>AI cleanup is set to OpenRouter, which needs an API key. You’re already signed in
        to {agents.map(shortName).join(" and ")} on this computer, so cleanup can use {agents.length > 1 ? "either one" : "it"} instead.</p>
      <p className="ow-muted">Your finished dictation text goes to the one you pick, and it may send that text online. Your audio is not sent.</p>
      {error && <p role="alert">{error}</p>}
    </Modal>
  );
}
