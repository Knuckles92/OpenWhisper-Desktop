/// <reference types="vite/client" />
import { describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

import { openFullEditionDownload, openTailscaleDownload, getRemoteTailnetStatus, acceptRemoteInvite, changePlugin, moveRemoteJob, moveRemoteRoutes, renameRemoteComputer, cancelRemotePairCode, windowClose } from "../lib/ipc";
import ipcSource from "../lib/ipc.ts?raw";
import desktopSource from "../../../src-tauri/src/lib.rs?raw";

describe("desktop commands", () => {
  it("keeps Close and Quit distinct and propagates IPC failures without a fallback exit", async () => {
    const close = vi.fn();
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {}, close });
    try {
      invokeMock.mockClear().mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error("offline"));
      await windowClose();
      await expect(windowClose(true)).rejects.toThrow("offline");
      expect(invokeMock.mock.calls).toEqual([
        ["window_close", { force: false }],
        ["window_close", { force: true }],
      ]);
      expect(close).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("only calls commands the desktop app registers", () => {
    const called = [...ipcSource.matchAll(/invoke(?:<[^(]*>)?\(\s*"([a-z0-9_]+)"/g)];
    const handlers = desktopSource.match(/tauri::generate_handler!\[([\s\S]*?)\]/)?.[1] ?? "";
    const registered = new Set(
      [...handlers.matchAll(/::([a-z0-9_]+)\s*,/g)].map((m) => m[1])
    );
    expect(called.length).toBeGreaterThan(150);
    expect(called.map((m) => m[1]).filter((name) => !registered.has(name))).toEqual([]);
  });

  it("names arguments the way the desktop app reads them", async () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    invokeMock.mockResolvedValue({});
    await moveRemoteJob("text_cleanup", true, "AB");
    expect(invokeMock).toHaveBeenLastCalledWith("move_remote_job", {
      job: "text_cleanup",
      toHost: true,
      fingerprint: "AB",
    });
    const change = {fingerprint: "AB", dictation: true, meetings: true, toHost: true, ai: ["meeting_ai" as const]};
    await moveRemoteRoutes(change);
    expect(invokeMock).toHaveBeenLastCalledWith("move_remote_routes", { change });
    await renameRemoteComputer(null, "Office");
    expect(invokeMock).toHaveBeenLastCalledWith("rename_remote_computer", {clientId: null, name: "Office"});
    await openTailscaleDownload();
    expect(invokeMock).toHaveBeenLastCalledWith("open_tailscale_download");
    await openFullEditionDownload();
    expect(invokeMock).toHaveBeenLastCalledWith("open_full_edition_download");
    await getRemoteTailnetStatus();
    expect(invokeMock).toHaveBeenLastCalledWith("get_remote_tailnet_status");
    await cancelRemotePairCode();
    expect(invokeMock).toHaveBeenLastCalledWith("cancel_remote_pair_code");
    await acceptRemoteInvite("openwhisper://pair", false);
    expect(invokeMock).toHaveBeenLastCalledWith("accept_remote_invite", {
      text: "openwhisper://pair",
      replace: false,
    });
    await changePlugin({ id: "a.b", digest: "00" }, { kind: "turn_on" });
    expect(invokeMock).toHaveBeenLastCalledWith("change_plugin", {
      id: "a.b",
      digest: "00",
      change: { kind: "turn_on" },
    });
    vi.unstubAllGlobals();
  });
});
