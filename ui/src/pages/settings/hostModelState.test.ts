import { describe, expect, it } from "vitest";
import type { HostModelCatalog, HostDependency, HostModel } from "../../lib/ipc";
import { dependencyState, engineName, modelConfirmation, modelState } from "./hostModelState";

const cpu: HostDependency = {
  device:"cpu", label:"transcribe.cpp", installed:true, ready:true, installable:false,
  update_required:false, update_available:false, reason:"", download_bytes:10485760,
};
const gpu = {...cpu, device:"cuda"};
const model: HostModel = {
  family:"qwen_asr", model:"fourier-2b", label:"Fourier 2B", cached:true, runtime_ready:true,
  download_size:"2 GB", selected_device:"auto", dependencies:[cpu,gpu],
};
const idle = {state:"", family:"", model:"", label:"", device:"", error:"", done:0, total:0};
const host: HostModelCatalog = {
  models:[model], host:"Study", scope:"pair-1", engine_by_backend:{qwen_asr:"transcribe_cpp"},
  engine:{family:model.family, model:model.model, label:model.label, available:true,
    device:"VULKAN", gpu:"", memory_mib:0},
  engine_loading:false, can_select:true, can_install_runtime:true,
  download:idle, installation:idle,
};

describe("paired host models", () => {
  it("resolves auto to the running device and allows switching to the other device", () => {
    expect(engineName(host,model)).toBe("transcribe.cpp");
    expect(modelState(host,model)).toMatchObject({dep:gpu, active:true, canUse:false});
    expect(modelState(host,model,"cpu")).toMatchObject({dep:cpu, active:false, canUse:true});
    const fallback = {...host, engine:{...host.engine,device:"cpu"}};
    expect(modelState(fallback,model)).toMatchObject({dep:cpu, active:true});
    expect(modelState({...host,engine_loading:true}, model)).toMatchObject({active:false,canUse:false});
  });
  it("blocks use on missing or stale runtimes and does not queue duplicate jobs", () => {
    const dep = {...gpu,ready:false,installable:true,update_required:true,update_available:true};
    const item = {...model,dependencies:[dep]};
    expect(dependencyState(dep)).toBe("Update needed");
    expect(modelState(host,item)).toMatchObject({canInstall:true,canUse:false});
    const installing = {...host, installation:{...idle,state:"installing"}};
    expect(modelState(installing,item).canInstall).toBe(false);
    const downloading = {...host, download:{...idle,state:"downloading"}};
    expect(modelState(downloading,{...item,cached:false}).canDownload).toBe(false);
    const approval = modelConfirmation(host,item,dep,"install_runtime");
    expect(approval?.action).toBe("Update");
    expect(approval?.request).toEqual({op:"install_runtime",family:model.family,model:model.model,scope:host.scope,device:"cuda"});
  });
  it("keeps confirmation scoped, including charges, license and impact on other clients", () => {
    const download = modelConfirmation(host,model,gpu,"download_model");
    expect(download?.text).toMatch(/Study.*network.*CC BY-NC 4.0/);
    expect(download?.request).not.toHaveProperty("device");
    const selection = modelConfirmation(host,model,gpu,"select_model");
    expect(selection?.text).toMatch(/Study using GPU.*every connected client/);
    expect(selection?.request).toMatchObject({scope:host.scope, device:"cuda"});
  });
  it("does not send a device override to a legacy host", () => {
    const legacy = {...host,can_install_runtime:false};
    const req = modelConfirmation(legacy,model,cpu,"select_model")?.request;
    expect(JSON.parse(JSON.stringify(req))).not.toHaveProperty("device");
    expect(modelState(legacy,{...model,dependencies:[],runtime_ready:false}).ready).toBe(false);
    expect(modelState(legacy,{...model,selected_device:"cpu"}).active).toBe(true);
  });
});
