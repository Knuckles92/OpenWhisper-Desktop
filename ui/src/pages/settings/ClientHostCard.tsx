import { Server } from "lucide-react";
import { SettingTile } from "../../components";
import { openFullEditionDownload } from "../../lib/ipc";
import type { SettingsSharedContext } from "./destinations";

export function ClientHostCard({ ctx, page }: {
  ctx: SettingsSharedContext;
  page: "voice" | "downloads" | "hosting";
}) {
  const host = ctx.remoteStatus ? ctx.remoteStatus.pairedHostName : ctx.settings.remotePairedHost;
  const hosting = page === "hosting";
  const title = hosting ? "Client edition" : host ? `Powered by ${host}` : "Connect to a host";
  const description = hosting ? "Hosting and storage for other computers require the full edition."
    : page === "voice" ? "Use a paired computer for speech recognition or choose the speech API below."
    : host ? "Model changes here run on your paired computer."
    : "Pair a computer to see and manage its speech models.";
  return (
    <SettingTile title={title} description={description}
      icon={<Server size={17} className="ow-ic-blue" />}>
      <div className="ow-row ow-row--wrap">
        {!hosting && (!host || page === "voice") && (
          <button className="ow-btn ow-btn--neutral ow-btn--sm" type="button"
            onClick={() => host ? ctx.onNavigate("downloads", "Manage host models") : ctx.onNavigate("remote_engine")}>
            {host ? "Manage host models" : "Connect to a host"}
          </button>
        )}
        <button type="button" className="ow-btn ow-btn--link ow-btn--sm"
          onClick={() => void openFullEditionDownload().catch(error => ctx.onNotify("error", String(error)))}>
          Get Full RustyWhisper (upstream releases)
        </button>
      </div>
    </SettingTile>
  );
}
