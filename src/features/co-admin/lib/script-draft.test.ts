import type { AdminServerScript } from "@/types";
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  choicesOf,
  hasTaken,
  isEmpty,
  leaving,
  NO_CHANGES,
  onTopOf,
  withAdded,
  withKept,
  withRemoved,
  withSettings,
  withVersion,
  type AddedScript,
} from "./script-draft.ts";

const SOURCE = "https://example.org/scripts";

const script = (
  name: string,
  neededBy: string[] = [],
  addedUnasked = neededBy.length > 0,
): AdminServerScript => ({
  name,
  source: SOURCE,
  path: `${name}.lua`,
  commit: "1",
  date: "2024-01-01T00:00:00Z",
  tag: null,
  about: "",
  neededBy,
  addedUnasked,
  newer: 0,
  sourceApproved: true,
  settings: "none",
});

const version = (commit: string) => ({ commit, date: "", tag: null });

const added = (name: string, brings: string[] = []): AddedScript => ({
  name,
  source: SOURCE,
  path: `${name}.lua`,
  about: "",
  version: version("9"),
  brings,
});

const HOUSES = [
  script("furniture", ["housing"]),
  script("helper", ["furniture", "housing"]),
  script("housing"),
  script("bank"),
];

test("a script goes with those that need it and those only it needed", () => {
  const gone = (name: string) => [
    ...leaving(HOUSES, withRemoved(NO_CHANGES, name)),
  ];
  assert.deepEqual(gone("housing").sort(), ["furniture", "helper", "housing"]);
  assert.deepEqual(gone("helper").sort(), ["furniture", "helper", "housing"]);
  assert.deepEqual(gone("bank"), ["bank"]);
  const asked = [script("furniture", ["housing"], false), script("housing")];
  assert.deepEqual(
    [...leaving(asked, withRemoved(NO_CHANGES, "housing"))],
    ["housing"],
  );
});

test("what an added script needs is not taken out", () => {
  const removed = withRemoved(NO_CHANGES, "housing");
  const draft = withAdded(HOUSES, removed, added("castle", ["helper"]));
  assert.equal(leaving(HOUSES, draft).size, 0);
  // What is only not needed any more stays too, though nobody took that back.
  const lone = [script("helper", ["housing"]), script("housing")];
  const other = withRemoved(
    withAdded(lone, NO_CHANGES, added("castle", ["helper"])),
    "housing",
  );
  assert.deepEqual([...leaving(lone, other)], ["housing"]);
});

test("a script that is kept after all keeps what it needs", () => {
  const removed = withRemoved(withRemoved(NO_CHANGES, "helper"), "bank");
  const draft = withKept(HOUSES, removed, "housing");
  assert.deepEqual([...leaving(HOUSES, draft)], ["bank"]);
});

test("the host is sent the whole choice", () => {
  let draft = withRemoved(NO_CHANGES, "housing");
  draft = withVersion(HOUSES, draft, "bank", version("2"));
  draft = withSettings(draft, "bank", new Map([["__proto__", null]]));
  draft = withAdded(HOUSES, draft, added("revive"));
  assert.equal(
    JSON.stringify(choicesOf(HOUSES, draft)),
    JSON.stringify([
      {
        name: "bank",
        source: SOURCE,
        commit: "2",
        settings: JSON.parse('{"__proto__": null}'),
      },
      { name: "revive", source: SOURCE, commit: "9", settings: {} },
    ]),
  );
});

test("a change that is undone by hand is no change", () => {
  let draft = withVersion(HOUSES, NO_CHANGES, "bank", version("2"));
  draft = withVersion(HOUSES, draft, "bank", version("1"));
  assert.ok(isEmpty(withSettings(draft, "bank", new Map())));
});

test("somebody else's choice leaves the own one, and says what is lost", () => {
  let mine = withRemoved(NO_CHANGES, "housing");
  mine = withVersion(HOUSES, mine, "bank", version("2"));
  mine = withAdded(HOUSES, mine, added("revive"));
  mine = withAdded(HOUSES, mine, added("notes"));

  const same = onTopOf(HOUSES, mine);
  assert.deepEqual(same, { draft: mine, lost: [] });

  const now = [script("housing"), script("revive")];
  const { draft, lost } = onTopOf(now, mine);
  assert.deepEqual([...draft.added.keys()], ["notes"]);
  assert.deepEqual([...draft.removed], ["housing"]);
  assert.equal(draft.versions.size, 0);
  assert.equal(lost.length, 2);
  assert.match(lost.join(), /revive is there already.*bank is gone/);
});

test("a choice whose answer was lost is known by what the server has", () => {
  const sent = choicesOf(HOUSES, withRemoved(NO_CHANGES, "bank"));
  const now = [...HOUSES.slice(0, 3), script("extra", ["housing"])];
  assert.ok(hasTaken(now, sent));
  assert.ok(!hasTaken(HOUSES, sent));
  assert.ok(!hasTaken(now.slice(1), sent));
});

test("settings that were sent are not taken for granted", () => {
  // The host lists no settings, so this looks the same whoever changed what.
  const settings = new Map([["days", 3]]);
  const sent = choicesOf(HOUSES, withSettings(NO_CHANGES, "bank", settings));
  assert.ok(!hasTaken(HOUSES, sent));
});
