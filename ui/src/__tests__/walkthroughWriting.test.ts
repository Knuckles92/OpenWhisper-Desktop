import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  cancelWalkthroughWriteup, generateWalkthroughWriteup, getWalkthroughDetail, getWalkthroughWriting,
  subscribeEvent, type WalkthroughWriting,
} from "../lib/ipc";

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });

it("cancels only the matching retry and retains every saved version", async () => {
  const id = "wt-301";
  const before = await getWalkthroughDetail(id);
  const events: (WalkthroughWriting | null)[] = [];
  const off = await subscribeEvent("walkthrough:writing", state => events.push(state));
  try {
    const attempt = generateWalkthroughWriteup(id, "Bug report", undefined, "retry");
    const writing = { id, operation: "retry", automatic: false, stopping: false };
    expect(await getWalkthroughWriting()).toEqual(writing);
    expect(await cancelWalkthroughWriteup(id, "old")).toBe(false);
    expect(await cancelWalkthroughWriteup("other", "retry")).toBe(false);
    await expect(generateWalkthroughWriteup(id, "Other", undefined, "next")).rejects.toThrow(/already running/);
    const canceled = expect(attempt).rejects.toBe("canceled");
    expect(await cancelWalkthroughWriteup(id, "retry")).toBe(true);
    await canceled;
    await vi.runAllTimersAsync();
    expect(events).toEqual([writing, { ...writing, stopping: true }, null]);
    expect(await getWalkthroughWriting()).toBeNull();
    expect(await getWalkthroughDetail(id)).toEqual(before);
  } finally {
    off();
  }
});

it("a late stop cannot roll back a finished write-up", async () => {
  const id = "wt-301";
  const count = (await getWalkthroughDetail(id))!.writeupVersions!.length;
  const attempt = generateWalkthroughWriteup(id, "Guide", undefined, "finish");
  await vi.runAllTimersAsync();
  expect((await attempt)?.writeupVersions).toHaveLength(count + 1);
  expect(await cancelWalkthroughWriteup(id, "finish")).toBe(false);
  expect((await getWalkthroughDetail(id))?.writeupVersions).toHaveLength(count + 1);
});
