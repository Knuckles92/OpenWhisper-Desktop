import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { DEFAULT_CORE_SETTINGS, DEFAULT_SETTINGS, cancelComponentDownload, downloadProfiles,
  listSpeechModels, openDownloadLink, type ComponentInfo } from "../lib/ipc";
import { previewProfiles } from "../lib/downloadPreview";
import { componentActions, downloadTarget, isUsableComponent, visibleModels } from "../lib/modelDownloads";
import { DownloadInspector } from "../pages/settings/DownloadInspector";
import { DownloadActions } from "../pages/settings/DownloadActions";
import type { SettingsSharedContext } from "../pages/settings/destinations";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

describe("Downloads inspector", () => {
  it("reaches the selected model, component or engine without mixing tab targets", () => {
    expect(downloadTarget("model:base")).toMatchObject({tab:"models",inspector:"base"});
    expect(downloadTarget("component:asr-transcribe")).toMatchObject({tab:"components",inspector:"asr-transcribe"});
    expect(downloadTarget("engine:parakeet_unified")).toMatchObject({engine:"parakeet_unified",inspector:undefined});
    expect(downloadTarget("Components & runtimes").tab).toBe("components");
    expect(downloadTarget("engine:unknown").engine).toBe("");
  });

  it("shows selectable facts and links in the panel and finds model repositories", async () => {
    const models = await listSpeechModels();
    const index = new Map((await downloadProfiles()).map(p => [p.id,p]));
    const profile = index.get("parakeet-unified-en")!;
    const html = renderToStaticMarkup(<DownloadInspector profile={profile} name="Unified"
      component={false} docked onClose={() => {}}/>);
    for (const label of ["Model details", "Best for", "Tradeoffs", "Hugging Face", "Original", "License",
      "Download checks", "Published speed", "Dictation · Meetings"]) expect(html).toContain(label);
    expect(visibleModels(models,"all","handy-computer","all","recommended",index).map(m => m.id))
      .toEqual(["parakeet-unified-en"]);
    expect(visibleModels(models,"all","","all","recommended",index,"parakeet_unified").map(m => m.id))
      .toEqual(["parakeet-unified-en"]);
    const runtime = renderToStaticMarkup(<DownloadInspector profile={index.get("nemo-speech-cpu")!}
      name="CPU" component docked={false} onClose={() => {}}/>);
    for (const label of ["Component details", "Payload", "Requires", "Install size", "Releases", "Project"])
      expect(runtime).toContain(label);
    const remote = previewProfiles(models,[],DEFAULT_SETTINGS,{...DEFAULT_CORE_SETTINGS,
      meeting_speech_separate:true,meeting_asr_source:"remote"});
    expect(remote.some(p => p.usage.includes("Meetings"))).toBe(false);
  });

  it("sends the item ID and link kind to the native shell, and a component ID to Cancel", async () => {
    const {invoke} = await import("@tauri-apps/api/core");
    vi.stubGlobal("window", {__TAURI_INTERNALS__: {}});
    try {
      await downloadProfiles();
      expect(invoke).toHaveBeenCalledWith("download_profiles");
      await openDownloadLink("base", "license");
      expect(invoke).toHaveBeenCalledWith("open_download_link", {id:"base",kind:"license"});
      await cancelComponentDownload("asr-transcribe");
      expect(invoke).toHaveBeenCalledWith("cancel_component_download", {componentId:"asr-transcribe"});
    } finally { vi.unstubAllGlobals(); }
  });

  it("keeps pending changes and external runtimes read-only, and exposes the correct recovery action", () => {
    const base: ComponentInfo = {id:"cpu",name:"CPU",kind:"runtime",status:"installed",
      version:"1",sizeBytes:1,restartRequired:false,detail:""};
    for (const status of ["external","staged","pending_removal","unavailable"]) {
      expect(componentActions({...base,status})).toMatchObject({remove:false,install:""});
    }
    for (const [status,install] of [["incompatible","Reinstall"],["broken","Repair"],["update_available","Update"]]) {
      expect(componentActions({...base,status})).toMatchObject({remove:true,install});
    }
    expect(componentActions({...base,restartRequired:true})).toMatchObject({staged:true,remove:false});
    expect(["installed","external","update_available","broken","incompatible","staged"]
      .filter(status => isUsableComponent({...base,status}))).toEqual(["installed","external","update_available"]);
    const actions = (downloading: boolean) => renderToStaticMarkup(<DownloadActions
      ctx={{componentBusy:{},downloadProgress:{}} as SettingsSharedContext}
      component={{...base,downloading}} modelBusy={false} onRemove={() => {}}/>);
    expect(actions(false)).toContain("Remove");
    expect(actions(false)).not.toContain("disabled");
    expect(actions(true)).toContain("Cancel");
    expect(actions(true)).not.toContain("Remove");
  });
});
