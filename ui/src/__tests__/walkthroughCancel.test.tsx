import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createWalkthroughCancel } from "../components/useWalkthroughCancel";
import { WalkthroughCancelActions } from "../components/WalkthroughColumn";

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

it("shows Keep and Discard only after Cancel, including in the settings column", () => {
  const actions = { request: vi.fn(), keep: vi.fn(), discard: vi.fn() };
  for (const wide of [false, true]) {
    const render = (confirming: boolean) => renderToStaticMarkup(
      <WalkthroughCancelActions cancel={{ ...actions, confirming }} wide={wide} />
    );
    expect(render(false)).toContain(">Cancel</button>");
    expect(render(false)).not.toContain("Discard");
    expect(render(true)).toContain(">Keep</button>");
    expect(render(true)).toContain("Discard</button>");
  }
});

it("allows a single explicit discard in the five-second window", () => {
  const show = vi.fn();
  const discard = vi.fn();
  const guard = createWalkthroughCancel(show);
  guard.discard("guide", discard);
  guard.request("guide");
  expect(show).toHaveBeenLastCalledWith("guide");
  vi.advanceTimersByTime(4999);
  expect(discard).not.toHaveBeenCalled();
  guard.discard("guide", discard);
  guard.discard("guide", discard);
  expect(discard).toHaveBeenCalledTimes(1);
  expect(show).toHaveBeenLastCalledWith(null);
  expect(vi.getTimerCount()).toBe(0);
});

it("keeps the recording after Keep, a timeout, a new session or unmount", () => {
  const show = vi.fn();
  const discard = vi.fn();
  const guard = createWalkthroughCancel(show);
  guard.request("guide");
  guard.keep();
  guard.discard("guide", discard);
  guard.request("guide");
  vi.advanceTimersByTime(5000);
  expect(show).toHaveBeenLastCalledWith(null);
  guard.discard("guide", discard);
  guard.request("guide");
  guard.discard("next", discard);
  guard.request("guide");
  guard.clear();
  expect(vi.getTimerCount()).toBe(0);
  guard.discard("guide", discard);
  expect(discard).not.toHaveBeenCalled();
});

it("rejects a late Discard even if the webview has not run the timeout yet", () => {
  const discard = vi.fn();
  const guard = createWalkthroughCancel(vi.fn());
  const clock = vi.spyOn(performance, "now").mockReturnValue(10);
  guard.request("guide");
  clock.mockReturnValue(5010);
  guard.discard("guide", discard);
  expect(discard).not.toHaveBeenCalled();
});

it("repeated Cancel requests only renew the prompt", () => {
  const show = vi.fn();
  const guard = createWalkthroughCancel(show);
  guard.request("guide");
  vi.advanceTimersByTime(3000);
  guard.request("guide");
  vi.advanceTimersByTime(2000);
  expect(show).toHaveBeenLastCalledWith("guide");
  expect(vi.getTimerCount()).toBe(1);
  vi.advanceTimersByTime(3000);
  expect(show).toHaveBeenLastCalledWith(null);
});
