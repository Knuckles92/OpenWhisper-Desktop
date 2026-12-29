import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import { installChoice, UpdateInstaller } from "../components/UpdateInstaller";
import { appUpdateProgress, cancelAppUpdate, downloadAndApplyUpdate, updateReadyToQuit, type UpdateCheckResult } from "../lib/ipc";

const offer: UpdateCheckResult = {
  currentVersion: "1.0.0", latestVersion: "1.0.1", updateAvailable: true,
  channel: "stable", releaseNotes: "", checkedAt: "", stagedComponents: [],
  sourceConfigured: true, packageKind: "archive", downloadUrl: "https://example.invalid/archive.zip",
  sha256: "a".repeat(64),
};

it("shows notification only when the check does not offer a verified package", () => {
  for (const change of [{sha256: null}, {sha256: "invalid"}, {packageKind: null}, {downloadUrl: null}]) {
    const result = {...offer, ...change};
    expect(installChoice(result)).toBeUndefined();
    const html = renderToStaticMarkup(<UpdateInstaller result={result} checking={false} onBusy={() => {}} />);
    expect(html).toContain("No verified package");
    expect(html).not.toContain("Download and install");
  }
  expect(installChoice({...offer, updateAvailable: false})).toBeUndefined();
  expect(installChoice({...offer, sourceConfigured: false})).toBeUndefined();
  expect(installChoice(offer)?.label).toBe("Download and install");
  expect(installChoice({...offer, packageKind:"setup"})?.label).toContain("setup");
  expect(installChoice({...offer, packageKind:"disk_image"})?.label).toContain("disk image");
});

it("never lets an earlier cancellation or progress timer complete another download", async () => {
  vi.useFakeTimers();
  try {
    const start = () => downloadAndApplyUpdate(offer.downloadUrl!, offer.sha256!, offer.latestVersion);
    const first = await start();
    expect((await appUpdateProgress())?.status).toBe("downloading");
    expect(await cancelAppUpdate(first.transactionId!)).toBe(true);
    vi.advanceTimersByTime(600);
    const second = await start();
    expect(await cancelAppUpdate(first.transactionId!)).toBe(false);
    vi.advanceTimersByTime(1000);
    expect(await appUpdateProgress()).toMatchObject({ status:"downloading", percent:60, transactionId:second.transactionId });
    vi.advanceTimersByTime(500);
    expect(await appUpdateProgress()).toMatchObject({ status:"staged", percent:100 });
    expect(await cancelAppUpdate(second.transactionId!)).toBe(false);
  } finally { vi.useRealTimers(); }
});

it("requires the desktop's confirmed handoff before invoking the normal guarded Quit path", async () => {
  const event = { id: "app-update", transactionId: "current", status: "applying", percent:100, bytesDownloaded:12, totalBytes:12, message:"" };
  const snapshot = vi.fn(async () => event);
  for (const status of ["downloading","preparing","verifying","handoff","canceled","error","staged"]) {
    expect(await updateReadyToQuit({...event, status}, snapshot)).toBe(false);
  }
  expect(await updateReadyToQuit({...event, id:"speaker-model"},snapshot)).toBe(false);
  expect(snapshot).not.toHaveBeenCalled();
  expect(await updateReadyToQuit({...event, transactionId:"expired"},snapshot)).toBe(false);
  expect(await updateReadyToQuit({...event, status:"opened"},snapshot)).toBe(false);
  expect(await updateReadyToQuit(event,snapshot)).toBe(true);
  expect(await updateReadyToQuit({...event, status:"opened"},async () => ({...event, status:"opened"}))).toBe(true);
});
