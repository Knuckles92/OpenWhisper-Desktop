import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, expect, it, vi } from "vitest";
import { WalkthroughReview } from "../components/WalkthroughReview";
import {
  getWalkthroughDetail, setWalkthroughReviewDirty, updateWalkthrough, windowClose, type WalkthroughDetail,
} from "../lib/ipc";
import { ReviewSession, spokenSnapshot } from "../lib/walkthroughReview";
import { splitWriteup } from "../lib/writeupRows";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));

afterEach(() => { vi.unstubAllGlobals(); });

function render(session: ReviewSession, detail: WalkthroughDetail) {
  return renderToStaticMarkup(<WalkthroughReview openDetail={detail} session={session} setOpenDetail={vi.fn()}
    writing={{ job: null, stopping: false, cancel: vi.fn() }} exportFormat="pdf" aiWriteupOn
    instructions="" styles={[]} onOpenLibrary={vi.fn()} onSaved={vi.fn()} onNotify={vi.fn()} onStatus={vi.fn()}/>);
}

it("restores unsaved spoken edits after another capture, a refresh or a tab remount", async () => {
  const detail = (await getWalkthroughDetail("wt-301"))!;
  const dirty = vi.fn();
  const session = new ReviewSession(dirty);
  const shots = [...detail.shots].reverse();
  shots[0] = { ...shots[0], narration: "Moved first", included: false };
  shots[1] = { ...shots[1], narration: "Moved second" };
  session.remember({ detail, shots, mode: "spoken", raw: false, tail: "Half written" });
  session.remember({ detail, shots, mode: "spoken", raw: false, tail: "Still editing" });
  const finished = { ...detail, id: "finished" };
  expect(session.resolve(finished)).toBe(detail);
  expect(session.resolve({ ...detail, trailingNarration: "A later save" })).toBe(detail);
  expect(session.restore(finished.id)).toBeUndefined();
  session.clear(finished.id);
  const html = render(session, session.resolve(null)!);
  expect(html).toMatch(/ow-wt-shot-row--excluded[\s\S]*Moved first[\s\S]*Moved second/);
  expect(html).toContain("Still editing");
  expect(html).toContain("Save changes");
  expect(dirty.mock.calls).toEqual([[true]]);
  session.clear(detail.id);
  expect(session.resolve(finished)).toBe(finished);
  expect(dirty.mock.calls).toEqual([[true], [false]]);
});

it("keeps the selected earlier write-up, its screenshot rows and literal Markdown", async () => {
  const original = (await getWalkthroughDetail("wt-301"))!;
  const versions = original.writeupVersions!;
  const detail = { ...original, activeWriteupVersion: 2,
    writeupVersions: [...versions, { ...versions[1], version: 3, markdown: "Latest" }] };
  const session = new ReviewSession(vi.fn());
  const markdown = "Pending words\n\n![A screenshot](<folder name.png>)";
  const writeup = { markdown, rows: splitWriteup(markdown) };
  for (const raw of [false, true]) {
    session.remember({ detail, shots: detail.shots, mode: "writeup", raw, writeup });
    const html = render(session, session.resolve(null)!);
    expect(html).toContain("Version 1 of 2");
    expect(html).toContain("Pending words");
    expect(html).toContain(raw ? "Write-up Markdown" : "Section 1 transcript");
    expect(html).not.toContain("Latest");
    expect(session.restore(detail.id)?.writeup).toEqual(writeup);
  }
});

it("rejects a stale spoken save in preview without changing the newer narration", async () => {
  const detail = (await getWalkthroughDetail("wt-301"))!;
  const expectedSpoken = spokenSnapshot(detail);
  expectedSpoken.shots[0].narration = "Outdated";
  await expect(updateWalkthrough(detail.id, { expectedSpoken, trailingNarration: "Draft" }))
    .rejects.toThrow(/changed/);
  expect(await getWalkthroughDetail(detail.id)).toEqual(detail);
});

it("sends only the dirty flag, in order, before desktop Quit", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  let release!: () => void;
  const waiting = new Promise<void>(resolve => { release = resolve; });
  invoke.mockImplementationOnce(() => waiting).mockResolvedValue(undefined);
  const first = setWalkthroughReviewDirty(true);
  const saved = setWalkthroughReviewDirty(false);
  const next = setWalkthroughReviewDirty(true);
  const quit = windowClose(true);
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
  release();
  await Promise.all([first, saved, next, quit]);
  expect(invoke.mock.calls).toEqual([
    ["set_walkthrough_review_dirty", { dirty: true }],
    ["set_walkthrough_review_dirty", { dirty: false }],
    ["set_walkthrough_review_dirty", { dirty: true }],
    ["window_close", { force: true }],
  ]);
});
