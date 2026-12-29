import type { HostModel, HostModelCatalog, HostDependency, HostModelChange } from "../../lib/ipc";
import { formatBytes } from "../../lib/format";

import { deviceName, familyName } from "../../lib/speechEngines";

const engines: Record<string, string> = { nemo_speech: "NeMo-Speech", transcribe_cpp: "transcribe.cpp", faster_whisper: "faster-whisper",
  mlx: "MLX", pytorch: "PyTorch", moonshine: "Moonshine" };
export function engineName(catalog: HostModelCatalog, m: HostModel) {
  const id = catalog.engine_by_backend[m.family];
  return engines[id] ?? id ?? familyName(m);
}
export function dependencyState(dep: HostDependency) {
  return dep.update_required ? "Update needed" : dep.update_available ? "Update available"
    : dep.ready ? "Ready" : dep.installable ? "Setup needed" : "Unavailable";
}
export function modelState(c: HostModelCatalog, model: HostModel, preferred?: string) {
  const options = model.dependencies;
  const engine = c.engine;
  const live = engine.device.toLowerCase();
  const matches = (device: string) => !live || device === live ||
    (["auto","cuda"].includes(device) && ["vulkan","cuda","metal","gpu","mps"].includes(live));
  const sameBackend = engine.available && engine.family === model.family;
  // A Python host can save "auto" while offering only CPU and GPU. Default
  // to the device in use, including after falling back to CPU.
  const dep = options.find(d => d.device === preferred)
    ?? options.find(d => d.device === model.selected_device)
    ?? options.find(d => sameBackend && !!live && matches(d.device))
    ?? [...options].reverse().find(d => d.ready || d.update_required)
    ?? options[0];
  const active = sameBackend && !c.engine_loading && engine.model === model.model &&
    (!dep || !c.can_install_runtime || matches(dep.device));
  const ready = dep ? dep.ready : model.runtime_ready;
  return { dep, active, ready,
    canDownload: !model.cached && c.download.state !== "downloading",
    canInstall: !!dep?.installable && c.can_install_runtime && c.installation.state !== "installing",
    canUse: !active && !c.engine_loading && model.cached && ready && c.can_select,
  };
}

export function modelConfirmation(c: HostModelCatalog, m: HostModel, dep: HostDependency | undefined, op: HostModelChange["op"]) {
  const item = {scope:c.scope, family:m.family, model:m.model};
  if (op === "download_model") {
    const notice = m.model === "fourier-2b" ? " Fourier 2B is licensed for noncommercial use (CC BY-NC 4.0)." : "";
    return { title: "Download on host?", action:"Download",
      text: `Download ${m.label} (${m.download_size || "size unknown"}) on ${c.host}? This uses the host’s network and disk space.${notice}`,
      request:{op, ...item},
    };
  }
  if (op === "install_runtime" && dep) {
    const action = dep.update_available ? "Update" : "Install";
    const size = dep.download_bytes ? ` (${formatBytes(dep.download_bytes)})` : "";
    return {title:dep.update_available ? "Update engine on host?" : "Install runtime on host?", action,
      text: `${action} ${dep.label} on ${c.host}${size}? This downloads verified runtime files using the host’s network and disk space. The current model stays selected.`,
      request:{op, ...item, device:dep.device},
    };
  }
  if (op !== "select_model") return null;
  const device = c.can_install_runtime ? dep?.device : undefined;
  return { title:"Change the host’s engine?", action:"Use on host",
    text:`Use ${m.label} on ${c.host}${device ? " using " + deviceName(device) : ""}? This changes the engine for the host and every connected client.`,
    request:{ op, ...item, device },
  };
}
