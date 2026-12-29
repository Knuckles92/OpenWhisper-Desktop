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
  return (
    <Modal open title="Use a signed-in agent for AI cleanup?"
      onClose={() => void answer()}
      footer={<button className="ow-btn ow-btn--neutral" disabled={busy}
        onClick={() => void answer()}>Keep OpenRouter</button>}>
      <p>OpenRouter needs an API key. You can send completed dictation text to a signed-in
        command-line agent instead. The agent may send text to its online service.</p>
      <div className="ow-row ow-row--wrap">
        {agents.map(agent => (
          <button key={agent.id} className="ow-btn ow-btn--primary" disabled={busy}
            onClick={() => void answer(agent)}>
            Use {agent.name}{settings.cleanupModelMemory[agent.id] ? " · " + settings.cleanupModelMemory[agent.id] : ""}
          </button>
        ))}
      </div>
      {error && <p role="alert">{error}</p>}
    </Modal>
  );
}
