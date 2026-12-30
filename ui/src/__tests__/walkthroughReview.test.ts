import { expect, it } from "vitest";
import { getWalkthroughDetail, updateWalkthrough } from "../lib/ipc";
import { spokenSnapshot } from "../lib/walkthroughReview";

it("rejects a stale spoken save without changing the newer narration", async () => {
  const detail = (await getWalkthroughDetail("wt-301"))!;
  const expectedSpoken = spokenSnapshot(detail);
  expectedSpoken.shots[0].narration = "Outdated";
  await expect(updateWalkthrough(detail.id, { expectedSpoken, trailingNarration: "Draft" }))
    .rejects.toThrow(/changed/);
  expect(await getWalkthroughDetail(detail.id)).toEqual(detail);
  const saved = await updateWalkthrough(detail.id, {
    expectedSpoken: spokenSnapshot(detail), trailingNarration: "Revised ending",
  });
  expect(saved?.trailingNarration).toBe("Revised ending");
  expect(saved).not.toHaveProperty("expectedSpoken");
});
