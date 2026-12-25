import assert from "node:assert/strict";
import { test } from "node:test";
import type { AdminScriptSet } from "@/types";
import { toGoBackTo } from "./earlier-scripts.ts";

const earlier = (
  set: number,
  more: Partial<AdminScriptSet> = {},
): AdminScriptSet => ({
  set,
  at: "2024-01-01T00:00:00Z",
  by: "ada",
  scripts: [],
  stoppedTheGame: false,
  ...more,
});

test("going back passes over what stopped the game or cannot be chosen", () => {
  const stopped = earlier(5, { stoppedTheGame: true });
  const withdrawn = earlier(4, { cannotGoBackBecause: "Not allowed." });
  const good = earlier(3, { cannotGoBackBecause: null });
  const all = [stopped, withdrawn, good, earlier(2)];
  assert.equal(toGoBackTo(all), good);
  assert.equal(toGoBackTo([stopped, withdrawn]), undefined);
});
