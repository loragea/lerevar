import type {
  AdminFoundScript,
  AdminScriptQuestion,
  AdminServerScript,
} from "@/types";
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  nextStep,
  othersIn,
  withAnswer,
  type KnownScript,
} from "./found-scripts.ts";
import { NO_CHANGES, withAdded, type ScriptDraft } from "./script-draft.ts";

const SOURCE = "https://example.org/scripts";

const recipeOf = (name: string, needs: string[] = [], source = SOURCE) => ({
  name,
  source,
  path: `${name}.lua`,
  place: `${name}.lua`,
  module: `custom.${name}`,
  needs,
  data: [],
  config: {},
  about: "",
});

const found = (
  name: string,
  needs: string[] = [],
  more: Partial<AdminFoundScript> = {},
): AdminFoundScript => ({
  name,
  file: `${name}.lua`,
  forVersion: null,
  recipe: recipeOf(name, needs),
  question: null,
  onlyForOthers: false,
  notes: [],
  ...more,
});

const open = (name: string, question: AdminScriptQuestion) =>
  found(name, [], { recipe: null, question });

const known = (name: string, more: Partial<KnownScript> = {}): KnownScript => ({
  recipe: recipeOf(name, [], "https://example.org/known"),
  brings: [],
  lacks: [],
  ...more,
});

const step = (
  script: AdminFoundScript,
  all: AdminFoundScript[] = [],
  offers: KnownScript[] = [],
  scripts: AdminServerScript[] = [],
  draft: ScriptDraft = NO_CHANGES,
) => nextStep(script, [script, ...all], offers, scripts, draft);

test("what a script needs comes along, however far down", () => {
  const shop = found("shop", ["menus", "bank", "Data"]);
  const menus = found("menus", ["texts"]);
  const texts = found("texts", ["shop"]);
  const bank = { name: "bank" } as AdminServerScript;
  const data = known("Data", { brings: ["Json"] });
  const next = step(shop, [menus, texts, found("other")], [data], [bank]);
  assert.deepEqual(next, {
    kind: "add",
    brings: ["menus", "bank", "Data", "Json", "texts"],
    along: [menus, texts],
  });
});

test("the open question of a needed script is asked too", () => {
  const menus = open("menus", { kind: "whichLine" });
  const shop = found("shop", ["menus"]);
  assert.deepEqual(step(shop, [menus]), { kind: "ask", script: menus });
  assert.deepEqual(step(menus), { kind: "ask", script: menus });
  // Its question was answered when somebody chose it.
  const chosen = withAdded([], NO_CHANGES, {
    name: "menus",
    source: SOURCE,
    path: "menus.lua",
    about: "",
    version: { commit: "1", date: "", tag: null },
    recipe: recipeOf("menus"),
    brings: [],
    along: [],
  });
  assert.equal(step(shop, [menus], [], [], chosen).kind, "add");
});

test("nobody is asked about what cannot be added anyway", () => {
  const menus = open("menus", { kind: "whichLine" });
  const never = open("never", { kind: "cannotBeLoaded", why: "No." });
  const shop = found("shop", ["menus", "never"]);
  const no = { kind: "never", script: never, why: "No." };
  assert.deepEqual(step(shop, [menus, never]), no);
  const lacks = { kind: "lacks", names: ["Json", "Nothing"] };
  const data = known("Data", { brings: ["Json"], lacks: ["Json"] });
  const two = found("shop", ["Data", "Nothing", "menus"]);
  assert.deepEqual(step(two, [menus], [data]), lacks);
});

test("of two with one name the one for the same version comes along", () => {
  const old = { forVersion: "0.7.0" };
  const menus = found("menus");
  const oldMenus = found("menus", [], { ...old, file: "old/menus.lua" });
  const next = step(found("shop", ["menus"], old), [menus, oldMenus]);
  assert.deepEqual(next, { kind: "add", brings: ["menus"], along: [oldMenus] });
});

test("a script that Lerevar knows is not shown again", () => {
  const bank = found("bank");
  const old = found("bank", [], { recipe: { ...recipeOf("bank"), path: "x" } });
  const offers = [known("bank", { recipe: recipeOf("bank") })];
  assert.deepEqual(othersIn([bank, old], offers), [old]);
  // The host has its recipe, so it is not sent.
  const next = step(found("shop", ["bank"]), [bank], offers);
  assert.deepEqual(next, { kind: "add", brings: ["bank"], along: [] });
});

test("an answer is about its file, and earlier answers stay", () => {
  const menus = open("menus", { kind: "whichLine" });
  const answered = found("menus");
  const all = withAnswer([found("shop"), menus], [answered]);
  assert.deepEqual(all, [found("shop"), answered]);
  // The host does not know what was answered before.
  const file = found("start", ["menus"]);
  assert.deepEqual(withAnswer(all, [file, menus, found("new")]), [
    ...all,
    file,
    found("new"),
  ]);
});
