import assert from "node:assert/strict";
import { test } from "node:test";
import {
  fieldKind,
  parsedValue,
  settingGroups,
  typedValue,
  UNEXPLAINED,
  wordsOf,
} from "./script-setting-fields.ts";

const parsed = (value: unknown, typed: string, original = value) =>
  parsedValue({ value, default: original }, typed)?.value;

test("a value keeps the type that the setting has", () => {
  assert.equal(parsed("5", "6"), "6");
  assert.equal(parsed(5, " 6 "), 6);
  assert.equal(parsed(0.5, "-0,25"), -0.25);
  assert.equal(parsed(0.5, "0,125"), 0.125);
  for (const typed of ["", "six", "1e3", "0x10", "1 2", "1,500"]) {
    assert.equal(parsedValue({ value: 5, default: 5 }, typed), null, typed);
  }
  assert.deepEqual(parsed(["a"], "b\n\n c d\n"), ["b", " c d"]);
  assert.deepEqual(parsed([1], "2\n3"), [2, 3]);
  // An empty list has the type of the one that the script comes with.
  assert.deepEqual(parsed([], "2", [1]), [2]);
  assert.equal(parsedValue({ value: [1], default: [1] }, "2\nx"), null);
});

test("what no field can hold is only shown", () => {
  for (const value of [null, { a: 1 }, [{ a: 1 }], ["a", 1], [true]]) {
    assert.equal(fieldKind({ value }), null, JSON.stringify(value));
    assert.equal(parsedValue({ value, default: value }, "x"), null);
  }
  assert.equal(typedValue([1, 2]), "1\n2");
});

test("settings are in the tables of their file", () => {
  const entry = (key: string, explanation: string | null = null) => ({
    key,
    value: 1,
    default: 1,
    explanation,
  });
  const file = settingGroups("file", [
    entry("/plants/redLichen/a~1b"),
    entry("/speed"),
  ]);
  assert.deepEqual(
    file.map(({ title, fields }) => [title, fields[0].name]),
    [
      ["", "speed"],
      ["Plants › Red lichen", "a/b"],
    ],
  );
  const constants = settingGroups("constants", [
    entry("menu"),
    entry("days", "How often"),
    entry("lib/menus.lua:color", "Of the frame"),
    entry("lib/menus.lua:id"),
  ]);
  assert.deepEqual(
    constants.map(({ title, fields }) => [title, fields.map((f) => f.name)]),
    [
      ["", ["days"]],
      ["lib/menus.lua", ["color"]],
      [UNEXPLAINED, ["menu", "id"]],
    ],
  );
});

test("a name in a program reads as words", () => {
  assert.equal(wordsOf("denyBankerDelete"), "Deny banker delete");
  assert.equal(wordsOf("cell_reset_time"), "Cell reset time");
  assert.equal(wordsOf("useGUI"), "Use GUI");
});
