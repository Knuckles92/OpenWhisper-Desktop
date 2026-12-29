import { describe, expect, it, vi } from "vitest";
import type { ComponentInfo, DownloadProgressEvent, SpeechModelInfo } from "../lib/ipc";
import { estimatedSize, missingModels, ModelDownloadQueue, modelRailCaption, modelStorage, visibleModels } from "../lib/modelDownloads";

function model(id: string, sizeMb: number, installed = false, family = "Parakeet"): SpeechModelInfo {
  return {id, name:id, family, backend:family === "Parakeet" ? "parakeet" : "moonshine", sizeMb,
    installed, description:"speech", active:false, languages:"English", streamingSupported:true};
}
function component({id,installed,sizeMb}: SpeechModelInfo): ComponentInfo {
  return {id, name:id, sizeBytes:sizeMb * 1024 * 1024, status:installed ? "installed" : "available",
    kind:"model", version:"123", detail:"", restartRequired:false, modelsDir:"test-models"};
}
const models = [model("Big", 1024), model("Small", 25, false, "Moonshine"), model("Ready", 600, true), model("Custom", 0)];
const ids = (rows: SpeechModelInfo[]) => rows.map(row => row.id);
const catalog = models.map(component);
const missing = missingModels(models, catalog);

function fixture() {
  const start = vi.fn(async (_id: string, _consent: boolean) => ({started:true,status:"downloading",message:""}));
  const list = vi.fn(async () => catalog);
  let push: ((progress: DownloadProgressEvent) => void) | undefined;
  const queue = new ModelDownloadQueue({
    list, start, listen:async listener => {
      expect(push).toBeUndefined();
      push = listener;
      return () => { push = undefined; };
    },
  });
  return {queue, list, start, listening:() => Boolean(push), send:(id: string, status: string) =>
    push?.({id,status,bytesDownloaded:12,totalBytes:12,percent:100,message:status})};
}

describe("Local model downloads", () => {
  it("totals installed file bytes by local engine and displays active transfer progress", () => {
    const catalog: SpeechModelInfo[] = [
      { ...model("first", 0, true), storageBytes: 51 },
      { ...model("second", 1, true), storageBytes: 1987001 },
      model("missing", 30), { ...model("cloud", 99, true), backend: "openai_api" },
    ];
    const totals = modelStorage(catalog);
    expect(totals).toMatchObject({bytes: 1987052, installed: 2, total: 3});
    expect(totals.engines).toHaveLength(1);
    expect(totals.engines[0].size).toBe(1987052);
    expect(modelRailCaption(catalog, {})).toMatch(/^2 of 3/);
    expect(modelRailCaption(catalog, {missing: {id:"missing", status:"downloading",
      message:"", percent:5.8, bytesDownloaded:58, totalBytes:1000}})).toBe("Downloading missing · 6%");
  });

  it("filters by status, family and keywords and sorts without changing the catalog", () => {
    expect(ids(visibleModels(models,"all","moon","missing","name"))).toEqual(["Small"]);
    expect(ids(visibleModels(models,"Parakeet","eng","downloaded","name"))).toEqual(["Ready"]);
    expect(ids(visibleModels(models,"installed","","missing","size"))).toEqual([]);
    expect(ids(visibleModels(models,"all","","all","recommended"))).toEqual(["Ready","Small","Big","Custom"]);
    expect(ids(visibleModels(models,"all","","all","downloaded"))).toEqual(["Ready","Big","Custom","Small"]);
    expect(ids(visibleModels(models,"all","","all","name"))).toEqual(["Big","Custom","Ready","Small"]);
    expect(ids(visibleModels(models,"all","","all","size"))).toEqual(["Small","Ready","Big","Custom"]);
    for (const order of ["family","engine"] as const) {
      expect(ids(visibleModels(models,"all","", "all",order))).toEqual(["Ready","Big","Custom","Small"]);
    }
    expect(ids(models)).toEqual(["Big","Small","Ready","Custom"]);
  });

  it("excludes installed, unlisted, user-owned and runtime rows and handles unknown sizes", () => {
    const local = model("custom-file",16);
    const runtime = model("runtime",10);
    expect(missingModels([local,runtime,model("absent",6),...models],
      [component(local),{...component(runtime),kind:"runtime"},...catalog])).toEqual(missing);
    expect(estimatedSize(missing)).toBeNull();
    expect(estimatedSize(missing.slice(0,2))).toBe((1024+25)*1024*1024);
  });

  it("waits for verification even at 100 percent and stops after the current file", async () => {
    const f = fixture();
    const running = f.queue.run(missing);
    await vi.waitFor(() => expect(f.start).toHaveBeenCalledOnce());
    await f.queue.run(missing);
    f.send("Big","verifying");
    f.send("Small","installed");
    expect(f.queue.snapshot().progress?.status).toBe("verifying");
    f.queue.stop();
    expect(f.queue.snapshot().running).toBe(true);
    f.send("Big","installed");
    await running;
    expect(f.start.mock.calls).toEqual([["Big",true]]);
    expect(f.queue.snapshot()).toMatchObject({running:false,completed:1,stopped:true,failures:[]});
    expect(f.listening()).toBe(false);
  });

  it("catches early events, skips cached files and continues after a failure in catalog order", async () => {
    const f = fixture();
    f.list.mockResolvedValue(catalog.map(c => c.id === "Small" ? {...c,status:"installed"} : c));
    f.start.mockImplementation(async id => {
      f.send(id,id === "Big" ? "error" : "installed");
      return {started:true,status:"downloading",message:""};
    });
    await f.queue.run([...missing,missing[0]]);
    expect(f.start.mock.calls).toEqual([["Big",true],["Custom",true]]);
    expect(f.queue.snapshot()).toMatchObject({running:false,completed:2,stopped:false,failures:["Big · error"]});
    expect(f.listening()).toBe(false);
  });

  it("does not transfer a changed plan or send a second request after an offline refusal", async () => {
    for (const change of [{modelsDir:"other"}, {hfOffline:true}, {version:"other"}, {sizeBytes:2}]) {
      const f = fixture();
      f.list.mockResolvedValue(catalog.map(c => ({...c,...change})));
      await f.queue.run(missing);
      expect(f.start).not.toHaveBeenCalled();
      expect(f.queue.snapshot().stopped).toBe(true);
    }
    const f = fixture();
    f.start.mockResolvedValue({started:false,status:"offline",message:"Disabled"});
    await f.queue.run(missing);
    expect(f.start).toHaveBeenCalledOnce();
    expect(f.listening()).toBe(false);
    expect(f.queue.snapshot()).toMatchObject({running:false,stopped:true,failures:["Big · Disabled"]});
  });

  it("stops and releases the listener if the native worker stops reporting progress", async () => {
    vi.useFakeTimers();
    try {
      const f = fixture();
      const running = f.queue.run(missing);
      await vi.advanceTimersByTimeAsync(9 * 60 * 1000);
      f.send("Big","verifying");
      await vi.advanceTimersByTimeAsync(9 * 60 * 1000);
      expect(f.queue.snapshot().running).toBe(true);
      await vi.advanceTimersByTimeAsync(60 * 1000);
      await running;
      expect(f.start).toHaveBeenCalledOnce();
      expect(f.listening()).toBe(false);
      expect(f.queue.snapshot()).toMatchObject({running:false,stopped:true,completed:0});
    } finally {
      vi.useRealTimers();
    }
  });
});
