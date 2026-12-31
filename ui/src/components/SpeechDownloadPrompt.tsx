import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { formatBytes } from "../lib/format";
import { downloadProfiles, type AppSettings, type ComponentInfo, type DownloadProfile } from "../lib/ipc";
import { isUsableComponent } from "../lib/modelDownloads";
import { modelApproval, type ModelDecision, type SpeechDownloadPlan } from "../lib/runtimeChoice";
import { Modal } from "./Modal";
import "./speechDownload.css";

type Download = (pkg: ComponentInfo, onceOfflineModel?: string) => void;
type Props = {
  settings: AppSettings;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onSettings: () => void;
  download: Download;
};

type Request = { step: "model" | "runtime"; plan: SpeechDownloadPlan };

// Both entry points use the same two independent approvals. Starting the
// model never authorizes installation of executable runtime libraries.
export function useSpeechDownload({settings, onUpdateSettings, onSettings, download}: Props) {
  const [request, setRequest] = useState<Request>();
  const askRuntime = (plan: SpeechDownloadPlan) => {
    setRequest(plan.runtime ? {step:"runtime", plan} : undefined);
  };
  const review = (plan: SpeechDownloadPlan) => {
    if (isUsableComponent(plan.model)) return askRuntime(plan);
    if (settings.hfAccessPolicy === "always" && modelApproval(plan.model, "always", "once")) {
      download(plan.model);
      askRuntime(plan);
    } else setRequest({step:"model", plan});
  };
  const close = () => setRequest(undefined);
  const decide = (decision: ModelDecision) => {
    if (request?.step !== "model") return;
    const {plan} = request;
    const approval = modelApproval(plan.model, settings.hfAccessPolicy, decision);
    if (!approval) return;
    if (approval.save) void onUpdateSettings({hfAccessPolicy:"always"});
    download(plan.model, approval.onceOfflineModel);
    askRuntime(plan);
  };
  const prompt = request && createPortal(
    <div onClick={e => e.stopPropagation()}>
      <DownloadReview key={request.step + request.plan.model.id} request={request} policy={settings.hfAccessPolicy}
        close={close} decide={decide} settings={() => { close(); onSettings(); }}
        install={pkg => { close(); download(pkg); }}/>
    </div>, document.body);
  return {review, prompt};
}

const fact = (profile: DownloadProfile | undefined, field: string) =>
  profile?.facts.find(([label]) => label === field)?.[1];
const bytes = (pkg: ComponentInfo) => pkg.sizeBytes ? formatBytes(pkg.sizeBytes) : "size unknown";

function DownloadReview({request, policy, close, decide, settings, install}: {
  request: Request; policy: AppSettings["hfAccessPolicy"]; close: () => void;
  decide: (action: ModelDecision) => void; settings: () => void; install: Download;
}) {
  const [profiles, setProfiles] = useState<DownloadProfile[]>();
  const [error, setError] = useState("");
  const safe = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    let active = true;
    safe.current?.focus();
    void downloadProfiles().then(p => { if (active) setProfiles(p); })
      .catch(e => { if (active) setError(String(e)); });
    return () => { active = false; };
  }, []);
  const {model, runtime, gpu, problem} = request.plan;
  const profile = profiles?.find(p => p.id === model.id);
  const modelStep = request.step === "model";
  const title = modelStep ? `Download ${model.name}${model.sizeBytes ? " (about " + bytes(model) + ")" : ""}?`
    : gpu ? `Run ${fact(profile, "Engine") ?? model.name} on the ${model.gpuName}?` : runtime?.name + " is required";
  const blocked = modelStep && model.hfOffline;
  const ready = profiles && (modelStep ? !!profile : !!runtime && profiles.some(p => p.id === runtime.id)
    && (!gpu || profiles.some(p => p.id === gpu.id)));
  const choice = (item: ComponentInfo) => {
    const info = profiles?.find(p => p.id === item.id);
    const size = fact(info, "Download size") ?? bytes(item);
    const disk = fact(info, "Install size");
    return <p key={item.id}><strong>{item.name}</strong> · {size} download{disk && " · " + disk + " on disk"}
      {item === gpu ? <> · {item.id.endsWith("vulkan") ? "Vulkan" : "CUDA"} on {model.gpuName}</> :
        gpu ? " · CPU" : null}</p>;
  };
  return <Modal open title={title} onClose={close} footer={<>
    <button type="button" autoFocus ref={safe} className="ow-btn ow-btn--neutral" onClick={close}>
      {blocked ? "Close" : modelStep ? "Cancel" : "Later"}
    </button>
    {modelStep && !blocked && <>
      {policy === "offline" ? <button type="button" className="ow-btn ow-btn--neutral" onClick={settings}>Open Settings</button>
        : <button type="button" className="ow-btn ow-btn--neutral" disabled={!ready} onClick={() => decide("always")}>Always allow</button>}
      <button type="button" className="ow-btn ow-btn--primary" disabled={!ready} onClick={() => decide("once")}>Download once</button>
    </>}
    {!modelStep && runtime && <>
      <button type="button" disabled={!ready} className={"ow-btn " + (gpu ? "ow-btn--neutral" : "ow-btn--primary")}
        onClick={() => install(runtime)}>{gpu ? "Use the CPU" : "Install required runtime"}</button>
      {gpu && <button type="button" disabled={!ready} className="ow-btn ow-btn--primary" onClick={() => install(gpu)}>Use this GPU</button>}
    </>}
  </>}>
    <div className="ow-download-review ow-selectable">
      {blocked ? <p>HF_HUB_OFFLINE disables model downloads. Unset the environment variable and restart RustyWhisper to allow downloads.</p>
        : modelStep && policy === "offline" && <p>“Never connect” is on. Download once allows only this model and keeps that setting.</p>}
      {!ready && <p role="status">{error || (profiles ? "Details unavailable. Check Models & engines." : "Reading download details…")}</p>}
      {ready && modelStep && profile && <>
        <p>{model.name} is missing from this computer. Downloading connects to {fact(profile, "Download host")}.</p>
        {profile.notice && <p><strong>{profile.notice}</strong></p>}
        <dl>{["Repository","Maintainer","License","Version","Download checks"].map(key => <div key={key}>
          <dt>{key}</dt><dd>{fact(profile, key)}</dd>
        </div>)}</dl>
        <p>License terms · {profile.links.find(link => link.kind === "license")?.url}</p>
        <p>Third-party models and runtimes can contain vulnerabilities. Integrity checks do not guarantee security or accuracy. Keep RustyWhisper and its runtimes updated and review important transcripts for errors.</p>
        {runtime && !blocked && <p>Transcription also needs {runtime.name}{gpu && " or " + gpu.name}. After approving the model, you can decide whether to install the runtime separately.</p>}
        {problem && <p>{problem}</p>}
        <p className="ow-muted">With a compatible runtime installed, these files work offline. {model.modelsDir}</p>
      </>}
      {ready && !modelStep && runtime && <>
        <p>{model.name} also needs a speech runtime to transcribe audio. Compatible models share this software.</p>
        {gpu && choice(gpu)}
        {choice(runtime)}
        <p>Installing a runtime downloads third-party executable software. Archive integrity checks do not guarantee security. Keep runtimes updated and review the source and license in Models &amp; engines.</p>
        <p>The selected model loads once both downloads finish. If you choose Later, you can install a runtime in Models &amp; engines when you need it.</p>
      </>}
    </div>
  </Modal>;
}
