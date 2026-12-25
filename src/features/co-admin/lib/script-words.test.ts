import assert from "node:assert/strict";
import { test } from "node:test";
import { approveLine, codeAddress, webAddress } from "./script-words.ts";

const LINE = "lerevar-host scripts approve https://github.com/Atkana/scripts";

test("the owner gets the address of the repository", () => {
  for (const typed of [
    "https://github.com/Atkana/scripts",
    " github.com/Atkana/scripts/ ",
    "https://github.com/Atkana/scripts.git",
    "https://github.com/Atkana/scripts/tree/master/0.8?tab=readme#top",
  ]) {
    assert.equal(approveLine(typed), LINE, typed);
  }
});

test("the line for the owner has nothing that a shell would run", () => {
  for (const typed of [
    "",
    "bank",
    "http://github.com/a/b",
    "https://github.com/a",
    "https://github.com@example.org/a/b",
    "https://example.org/a;reboot",
    "https://example.org/$(reboot)",
    "https://example.org/a&reboot",
    "https://example.org/`reboot`",
    "https://example.org/a b",
    "https://example.org/a\nreboot",
    "https://example.org/a|b",
    "https://example.org/a'b",
  ]) {
    const line = approveLine(typed);
    assert.ok(!line || /^[\w ./:-]+$/.test(line), `${typed}: ${line}`);
  }
  assert.equal(approveLine("https://example.org/a;reboot"), null);
});

test("only a plain address of a web page is opened", () => {
  for (const sent of [
    "javascript:alert(1)",
    "file:///etc/passwd",
    "http://example.org/a",
    "https://github.com@example.org/a",
    "steam://run/1",
    "",
  ]) {
    assert.equal(webAddress(sent), null, sent);
    assert.equal(codeAddress(sent, "a".repeat(40), "a.lua"), null, sent);
  }
});

test("a script is read at the version that is in use", () => {
  const commit = "a".repeat(40);
  const at = (source: string) => codeAddress(source, commit, "0.8/my bank.lua");
  assert.equal(
    at("https://github.com/a/b"),
    `https://github.com/a/b/blob/${commit}/0.8/my%20bank.lua`,
  );
  assert.equal(at("https://example.org/a/b"), "https://example.org/a/b");
});
