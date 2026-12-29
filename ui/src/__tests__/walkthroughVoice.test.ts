import { expect, it } from "vitest";
import { WalkthroughVoice } from "../lib/walkthroughVoice";

const a = { id: "first", timestampSec: 5 };
const b = { id: "second", timestampSec: 7 };
const c = { id: "third", timestampSec: 12 };

it("uses one peak per interval with the same room threshold and height range as Qt", () => {
  const v = new WalkthroughVoice();
  v.hear(0.139);
  expect(v.tick()).toBe(false);
  v.hear(0.14);
  v.tick();
  v.hear(1);
  v.hear(0.2);
  v.tick();
  expect(v.tick()).toBe(false);
  expect(v.open[0].ticks).toEqual([3, 12]);
});

it("keeps words with the original shot after reorder and joins them after remove", () => {
  const v = new WalkthroughVoice();
  v.hear(1);
  v.sync([a]);
  v.hear(0.14);
  v.sync([a,b]);
  v.sync([a,b,c]);
  v.hear(1);
  v.tick();
  v.sync([b,a,c]);
  expect(v.forShot(b.id)?.[0].ticks).toEqual([3]);
  expect(v.forShot(a.id)?.[0].ticks).toEqual([12]);
  expect(v.forShot(c.id)).toEqual([]);
  v.sync([a,c]);
  expect(v.forShot(b.id)).toBeUndefined();
  expect(v.forShot(a.id)?.[0].ticks).toEqual([3,12]);
  v.sync([]);
  v.hear(0.14);
  v.tick();
  expect(v.open[0].ticks).toEqual([3,12,12,3]);
});

it("splits a held note at a screenshot and keeps both pieces separate from narration", () => {
  const v = new WalkthroughVoice();
  v.hear(0.14);
  v.hold(true, 3);
  v.hear(1);
  v.sync([a]);
  expect(v.holding).toBe(true);
  v.hear(1);
  v.hold(false, 6.5);
  v.hear(0.14);
  v.sync([a,b]);
  v.sync([b]);
  expect(v.forShot(b.id)).toEqual([
    { ticks:[3], note:false, duration:0 },
    { ticks:[12], note:true, duration:2 },
    { ticks:[12], note:true, duration:1.5 },
    { ticks:[3], note:false, duration:0 },
  ]);
});

it("omits silent notes and handles duplicate board updates and reused shot IDs", () => {
  const v = new WalkthroughVoice();
  v.hold(true, 1);
  v.hear(0.01);
  v.hold(false, 2);
  v.sync([a]);
  expect(v.forShot(a.id)).toEqual([]);
  v.hear(1);
  expect(v.sync([a])).toBe(false);
  v.sync([]);
  v.sync([a]);
  expect(v.forShot(a.id)?.[0].ticks).toEqual([12]);
  expect(v.open).toHaveLength(0);
});
