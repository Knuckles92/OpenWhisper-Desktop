import { useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { formatLanguageLabel } from "../lib/dictationLanguages";
import { listAudioDevices, type AppSettings, type AudioDevice } from "../lib/ipc";

export function microphoneName(id: string, devices: readonly AudioDevice[] = []): string {
  const device = devices.find(d => d.id === id);
  if (device) return device.name;
  // Stable native choices carry [host API, name]. A saved mic can be shown
  // before the first enumeration and after unplugging it.
  if (id.startsWith("[")) {
    try {
      const key: unknown = JSON.parse(id);
      if (Array.isArray(key) && typeof key[1] === "string") return key[1];
    } catch { /* Older Rust builds also saved plain names. */ }
  }
  return id;
}

interface MicrophoneOptionsProps {
  settings: AppSettings;
  devices: AudioDevice[] | null;
  showHost?: boolean;
}

export function MicrophoneOptions({ settings, devices, showHost }: MicrophoneOptionsProps) {
  const keys = new Set((devices ?? []).map(d => d.id));
  const saved = [settings.audioInputDeviceId, ...settings.audioInputPriority];
  for (const key of saved) if (key) keys.add(key);
  return <>
    <option value="">System default</option>
    {Array.from(keys, id => {
      const device = devices?.find(d => d.id === id);
      return <option key={id} value={id}>
        {microphoneName(id, devices ?? [])}
        {showHost && device?.hostApi ? " (" + device.hostApi + ")" : ""}
        {devices && !device?.isConnected ? " · Not connected" : ""}
      </option>;
    })}
  </>;
}

interface InputProps {
  settings: AppSettings;
  disabled: boolean;
  update: (patch: Partial<AppSettings>) => Promise<void>;
}

export function QuickMicrophone({ settings, disabled, update, failed, home }: InputProps & {
  failed: (message: string) => void;
  home?: boolean;
}) {
  const [devices, setDevices] = useState<AudioDevice[] | null>(null);
  const pending = useRef(false);
  const picker = useRef<HTMLSelectElement>(null);
  const manual = useRef(true);
  const openAfterDiscovery = useRef(false);

  // Avoid driver queries at startup on WebViews with a native showPicker.
  // Other WebViews preload once and refresh on focus before native selection.
  const discover = async (open: boolean) => {
    if (open) openAfterDiscovery.current = true;
    if (pending.current) return;
    pending.current = true;
    try {
      const next = await listAudioDevices();
      if (!picker.current) return;
      flushSync(() => setDevices(next));
      const select = picker.current;
      if (openAfterDiscovery.current && select && !select.disabled && document.activeElement === select) {
        try { select.showPicker(); } catch {
          // User activation can expire during long driver queries. Let the
          // browser open the already refreshed menu on the next press.
          manual.current = false;
        }
      }
    } catch {
      if (picker.current) failed("Could not list microphones. Try again in Settings → Recording.");
    } finally {
      openAfterDiscovery.current = false;
      pending.current = false;
    }
  };

  useEffect(() => {
    manual.current = typeof picker.current?.showPicker === "function";
    if (!manual.current) void discover(false);
  }, []);

  return <select className={home ? "ow-select" : "ow-qr-select"} aria-label="Microphone device" ref={picker}
    style={home ? { width: "175px", minHeight: "34px", fontSize: "12.5px" } : undefined}
    title="Used for dictation and meetings. Manage backups in Settings."
    value={settings.audioInputDeviceId ?? ""} disabled={disabled}
    onPointerDown={event => {
      if (event.button !== 0 || disabled) return;
      if (manual.current) {
        event.preventDefault();
        event.currentTarget.focus();
      }
      void discover(manual.current);
    }}
    onFocus={event => {
      if (!disabled && (!manual.current || event.currentTarget.matches(":focus-visible"))) void discover(false);
    }}
    onKeyDown={event => {
      if (!manual.current || disabled || !(event.key === " " || event.key === "Enter"
        || event.key === "F4" || (event.altKey && event.key === "ArrowDown"))) return;
      event.preventDefault();
      void discover(true);
    }}
    onBlur={() => { openAfterDiscovery.current = false; }}
    onChange={event => void update({ audioInputDeviceId: event.target.value || null })}>
    <MicrophoneOptions settings={settings} devices={devices} />
  </select>;
}

export function QuickLanguage({ settings, disabled, update }: InputProps) {
  const { engineLanguage, activeLanguage, languageOptions } = settings;
  const choices = languageOptions.filter(code => code !== engineLanguage && code !== "auto");
  const defaultLabel = settings.selectedBackend === "remote" && engineLanguage === "auto"
    ? "Host default" : formatLanguageLabel(engineLanguage);
  return <select className="ow-qr-select" aria-label="Dictation language"
    title={choices.length ? "The first choice follows the engine. This setting only affects dictation."
      : "This engine uses one language."}
    value={choices.includes(activeLanguage) ? activeLanguage : engineLanguage}
    disabled={disabled || !choices.length}
    onChange={event => void update({ activeLanguage: event.target.value === engineLanguage ? "" : event.target.value })}>
    <option value={engineLanguage}>{defaultLabel}</option>
    {choices.map(code => <option key={code} value={code}>{formatLanguageLabel(code)}</option>)}
  </select>;
}
