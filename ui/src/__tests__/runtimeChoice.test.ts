import { describe, expect, it } from "vitest";
import { DEFAULT_SETTINGS, downloadComponent, getSettings, listComponents, type ComponentInfo, updateSettings } from "../lib/ipc";
import { modelApproval, speechDownloadPlan } from "../lib/runtimeChoice";

const pkg = (id:string): ComponentInfo => ({
  id, name:id, sizeBytes:200, version:"alpha", kind:"runtime", status:"available",
  restartRequired:false, detail:"",
});
const cpu = pkg("asr-nvidia-cpu");
const gpu = pkg("asr-nvidia-cuda");
const model: ComponentInfo = { ...pkg("parakeet-v3"), kind:"model", runtimeId:cpu.id,
  gpuRuntime:gpu.id, gpuName:"RTX 2060" };
const settings = {...DEFAULT_SETTINGS, selectedBackend:"parakeet" as const, selectedModelId:model.id};

describe("local speech runtime prompts", () => {
  it("only offers a GPU named by the local catalog with a published, available runtime", () => {
    const plan = speechDownloadPlan(model, [cpu,gpu], settings);
    expect(plan).toEqual({model, runtime:cpu, gpu});
    for (const other of [{...model, gpuName:undefined}, {...model, gpuRuntime:undefined}]) {
      expect(speechDownloadPlan(other, [cpu,gpu], settings).gpu).toBeUndefined();
    }
    expect(speechDownloadPlan(model, [cpu,gpu], {...settings, computeDevice:"cpu"}).gpu).toBeUndefined();
    expect(speechDownloadPlan(model, [cpu,{...gpu, status:"unavailable"}], settings).gpu).toBeUndefined();
    expect(speechDownloadPlan(model, [cpu,{...gpu, downloading:true}], settings).problem).toMatch(/downloading/);
    // Fetching an unselected model follows its own stored backend device.
    expect(speechDownloadPlan(model,[cpu,gpu],{...DEFAULT_SETTINGS, computeDevice:"cpu"}).gpu).toBe(gpu);
  });
  it("never offers duplicate installs for working, in-flight or staged runtimes", () => {
    for (const status of ["installed","external","update_available"]) {
      expect(speechDownloadPlan(model,[{...cpu,status},gpu],settings)).toEqual({model});
    }
    expect(speechDownloadPlan(model,[{...cpu, downloading:true},gpu],settings).problem).toMatch(/downloading/);
    expect(speechDownloadPlan(model,[{...cpu, restartRequired:true},gpu],settings).problem).toMatch(/Restart/);
  });
  it("a one-time exception applies only to that model and cannot replace HF_HUB_OFFLINE", async () => {
    expect(modelApproval(model, "offline", "always")).toBeUndefined();
    expect(modelApproval(model, "offline", "once")).toEqual({save:false, onceOfflineModel:model.id});
    expect(modelApproval(model, "ask", "always")).toEqual({save:true, onceOfflineModel:undefined});
    expect(modelApproval(cpu, "ask", "once")).toBeUndefined();
    for (const policy of ["ask","offline","always"] as const) {
      expect(modelApproval({...model,hfOffline:true}, policy, "once")).toBeUndefined();
      expect(modelApproval({...model,hfOffline:true}, policy, "always")).toBeUndefined();
    }
    const item = (await listComponents()).find(c => c.kind === "model" && c.status === "available")!;
    const before = (await getSettings()).hfAccessPolicy;
    try {
      await updateSettings({hfAccessPolicy:"offline"});
      expect((await downloadComponent(item.id,true)).status).toBe("offline");
      expect((await downloadComponent(item.id,true,"other")).started).toBe(false);
      expect((await downloadComponent(item.id,false,item.id)).started).toBe(false);
      expect((await downloadComponent(item.id,true,item.id)).started).toBe(true);
      expect((await getSettings()).hfAccessPolicy).toBe("offline");
    } finally {
      await updateSettings({hfAccessPolicy:before});
    }
  });
});
