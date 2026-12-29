import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowUpRight, FolderOpen, Info, X } from "lucide-react";
import { Badge } from "../../components/Badge";
import { openDownloadLink, openModelsFolder, type DownloadProfile } from "../../lib/ipc";
import "./downloadInspector.css";

export function DownloadDetailsButton({ id, name, selected, onOpen }: {
  id: string;
  name: string;
  selected: boolean;
  onOpen: (id: string) => void;
}) {
  const button = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (selected) button.current?.scrollIntoView({ block: "nearest" });
  }, [selected]);
  return <button ref={button} type="button" className="ow-download-name" title={id}
    aria-label={`View details for ${name}`} aria-expanded={selected} onClick={() => onOpen(id)}>
    {name}<Info size={13} aria-hidden />
  </button>;
}

interface Props {
  name: string;
  profile: DownloadProfile;
  component: boolean;
  docked: boolean;
  onClose: () => void;
}

export function DownloadInspector({ name, profile, component, docked, onClose }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [error, setError] = useState("");
  const title = component ? "Component details" : "Model details";
  useEffect(() => {
    const modal = dialog.current;
    if (!modal) return;
    modal.showModal();
    return () => modal.close();
  }, [docked]);

  const content = <>
    <header>
      <div>
        <div className="ow-download-inspector__caption">{component ? "Component" : "Selected model"}</div>
        <h3 title={profile.id}>{name}</h3>
      </div>
      <button className="ow-btn ow-btn--ghost ow-btn--icon" type="button" onClick={onClose} aria-label="Close details">
        <X size={16} />
      </button>
    </header>
    <div className="ow-download-inspector__body ow-selectable">
      <div className="ow-row ow-row--wrap" style={{gap:5}}>
        <span className="ow-download-inspector__tags">{profile.tags}</span>
        {profile.usage && <Badge size="sm" tone="accent">{profile.usage}</Badge>}
      </div>
      {profile.notice && <p className="ow-download-inspector__notice">{profile.notice}</p>}
      <p>{profile.description}</p>
      <dl>{profile.facts.map(([label, value]) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
      <h4>Best for</h4><p>{profile.bestFor}</p>
      <h4>Tradeoffs</h4><ul>{profile.tradeoffs.map(item => <li key={item}>{item}</li>)}</ul>
      <p className="ow-muted">{profile.sourceNote}</p>
    </div>
    <footer>
      {error && <p role="alert">{error}</p>}
      {!component && <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
        onClick={() => {
          setError("");
          void openModelsFolder(profile.id).catch(err => setError(String(err)));
        }}><FolderOpen size={13} />Open folder</button>}
      {profile.links.map(link => <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
        key={link.kind} title={link.url} onClick={() => {
          setError("");
          void openDownloadLink(profile.id, link.kind).catch(err => setError(String(err)));
        }}>{link.label}<ArrowUpRight size={13} aria-hidden /></button>)}
      {!docked && <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={onClose}>Close</button>}
    </footer>
  </>;

  if (docked) return <aside aria-label={title} className="ow-download-inspector">{content}</aside>;
  return <dialog aria-label={title} ref={dialog} className="ow-download-dialog"
    onCancel={onClose} onKeyDown={e => e.stopPropagation()}
    onClick={e => { if (e.target === e.currentTarget) onClose(); }}>
    <div className="ow-download-inspector">{content}</div>
  </dialog>;
}
