import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MicrophoneOptions, QuickLanguage, QuickMicrophone } from "../components/RecordingInputs";
import { DEFAULT_CORE_SETTINGS, DEFAULT_SETTINGS, listAudioDevices, listSpeechModels, resetSettings, updateSettings } from "../lib/ipc";
import { MeetingVoicePage } from "../pages/settings/MeetingPages";
import type { SettingsSharedContext } from "../pages/settings/destinations";

afterEach(async () => { await resetSettings(); });

describe("Meeting voice", () => {
  it("allows opted-in custom models and downloadable local choices while keeping meeting probes separate", async () => {
    const [model] = await listSpeechModels();
    const ctx = {
      settings: { ...DEFAULT_SETTINGS, remotePairedHost: "Studio PC" },
      core: { ...DEFAULT_CORE_SETTINGS, meeting_speech_separate: true, meeting_asr_model: "custom-my-model" },
      components: [],
      models: [
        { ...model, id:"custom-my-model", backend:"qwen_asr", name:"My model", meetingSupported:true },
        { ...model, id:"custom-disabled", name:"Disabled model", meetingSupported:false },
        { ...model, id:"local-needs-install", name:"Local model", installed:false, meetingSupported:true },
        { ...model, id:"hosted", backend:"openai_api", name:"Hosted", meetingSupported:true },
      ],
    } as unknown as SettingsSharedContext;
    const local = renderToStaticMarkup(<MeetingVoicePage ctx={ctx} />);
    expect(local).toContain('value="custom-my-model" selected=""');
    expect(local).toContain("Local model · Download needed");
    expect(local).not.toContain("Disabled model");
    expect(local).not.toContain("Hosted");
    expect(local).not.toContain("Test connection");
    expect(local).toContain("Download or add a model");
    ctx.core.meeting_asr_source = "remote";
    for (const clientOnly of [true, false]) {
      const remote = renderToStaticMarkup(<MeetingVoicePage ctx={{...ctx, clientOnly}} />);
      expect(remote).toContain("Test connection");
      expect(remote).not.toContain("Download or add a model");
      expect(remote).not.toContain("My model");
    }
  });
});

describe("shared microphone ranking", () => {
  it("promotes a backup, preserves the previous choice and clears all on system default", async () => {
    const [first, second, third] = await listAudioDevices();
    await updateSettings({ audioInputDeviceId: first.id, audioInputPriority: [second.id, third.id] });
    const promoted = await updateSettings({ audioInputDeviceId: second.id });
    expect(promoted.audioInputPriority).toEqual([first.id, third.id]);
    const edited = await updateSettings({ audioInputPriority: [third.id, second.id, third.id] });
    expect(edited.audioInputPriority).toEqual([third.id]);
    const cleared = await updateSettings({ audioInputDeviceId: null });
    expect(cleared.audioInputPriority).toEqual([]);
    expect(cleared.audioInputDeviceId).toBeNull();
  });

  it("shows an unplugged Python choice by name, including before discovery, and retains its selection", async () => {
    const [device] = await listAudioDevices();
    const id = JSON.stringify(["MME", "Desk & USB"]);
    const settings = { ...DEFAULT_SETTINGS, audioInputDeviceId: id, audioInputPriority: [device.id] };
    const before = renderToStaticMarkup(<QuickMicrophone settings={settings} disabled={false}
      update={vi.fn()} failed={vi.fn()} />);
    expect(before).toContain('selected="">Desk &amp; USB');
    expect(before).not.toContain("Not connected");
    const render = (connected: boolean) => renderToStaticMarkup(<select defaultValue={id}>
      <MicrophoneOptions settings={settings} devices={connected
        ? [device, { ...device, id, name: "2- Desk & USB" }] : [device]} />
    </select>);
    expect(render(false)).toContain('selected="">Desk &amp; USB · Not connected');
    expect(render(true)).toContain('selected="">2- Desk &amp; USB');
    expect(render(true)).not.toContain("Not connected");
    expect(render(true).match(/<option /g)).toHaveLength(3);
  });
});

describe("Quick Record language", () => {
  it("offers the engine default first without duplicating it or overwriting upload settings", async () => {
    const settings = await updateSettings({ selectedBackend: "nemotron", language: "fr" });
    const update = vi.fn(async () => {});
    const control = QuickLanguage({ settings, disabled: false, update });
    const markup = renderToStaticMarkup(control);
    expect(markup).toContain('<option value="fr" selected="">French</option>');
    expect(markup.match(/value="fr"/g)).toHaveLength(1);
    expect(markup).not.toContain("Auto-detect");
    control.props.onChange({ target: { value: "es" } });
    control.props.onChange({ target: { value: "fr" } });
    expect(update.mock.calls).toEqual([[{ activeLanguage: "es" }], [{ activeLanguage: "" }]]);
    expect((await updateSettings({ activeLanguage: "es" })).engineLanguage).toBe("fr");
    const restored = await updateSettings({ activeLanguage: "" });
    expect(restored.language).toBe("fr");
    expect(restored.dictationLanguages).toEqual(["fr", "es"]);
  });

  it("disables a single-language engine and lets users return to automatic detection or host language", () => {
    const render = (settings: typeof DEFAULT_SETTINGS) => renderToStaticMarkup(
      <QuickLanguage settings={settings} disabled={false} update={vi.fn()} />);
    expect(render(DEFAULT_SETTINGS)).toContain('disabled=""');
    const auto = { ...DEFAULT_SETTINGS, engineLanguage: "auto", languageOptions: ["en", "es"] };
    expect(render(auto)).toContain('value="auto" selected="">Auto-detect');
    expect(render({ ...auto, selectedBackend: "remote" })).toContain('value="auto" selected="">Host default');
    expect(render({ ...auto, engineLanguage: "en", activeLanguage: "en" }))
      .toContain('value="en" selected="">English');
  });
});
