import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import test from "node:test";
import {
  noticesAfterSharing,
  parseTold,
  shareCommand,
  tellOnce,
  withheldMessageKey,
} from "./withheld-companions.ts";

const proxy = { folder: "proxies", id: "x1" };
const group = { folder: "groups", id: "g1" };
const sent = (...records) => ({
  profile_id: "p1",
  profile_name: "Shop",
  records,
});

test("a profile's person is told once of a record, and of another one anew", () => {
  const first = tellOnce({}, sent(proxy));
  assert.equal(first.isNew, true);
  const again = tellOnce(first.told, sent(proxy));
  assert.equal(again.isNew, false);
  const more = tellOnce(again.told, sent(proxy, group));
  assert.equal(more.isNew, true);
  assert.deepEqual(more.told, { p1: ["x1", "g1"] });
});

test("what a profile no longer uses is forgotten, the other profiles' is not", () => {
  const { told, isNew } = tellOnce({ p1: ["x1"], p2: ["x1"] }, sent());
  assert.equal(isNew, false);
  assert.deepEqual(told, { p2: ["x1"] });
  assert.equal(tellOnce(told, sent(proxy)).isNew, true);
});

test("a stored value that is not a list of ids by profile reads as nothing told", () => {
  for (const raw of [null, "", "not json", "3", "null", '{"p1":"x1"}']) {
    assert.deepEqual(parseTold(raw), {});
  }
  assert.deepEqual(parseTold('{"p1":["x1"],"p2":[3]}'), { p1: ["x1"] });
});

test("sharing a record settles every open notice that names it", () => {
  const open = new Map([
    ["first", sent(proxy)],
    ["second", sent(proxy)],
    ["with more", sent(proxy, group)],
    ["without it", sent(group)],
    ["another kind", sent({ folder: "vpns", id: proxy.id })],
  ]);
  assert.deepEqual(noticesAfterSharing(open, proxy), [
    ["first", sent()],
    ["second", sent()],
    ["with more", sent(group)],
  ]);
  assert.deepEqual(open.get("first"), sent(proxy));
});

test("one kind of record has its own sentence, several share one", () => {
  const extensions = [
    { folder: "extension_groups", id: "s1" },
    { folder: "extensions", id: "e1" },
  ];
  assert.equal(withheldMessageKey([proxy]), "workspace.withheld.proxy");
  assert.equal(withheldMessageKey(extensions), "workspace.withheld.extensions");
  assert.equal(
    withheldMessageKey([proxy, group]),
    "workspace.withheld.several",
  );
});

test("every kind has a registered command, and every sentence names the profile", () => {
  const folders = [
    "proxies",
    "vpns",
    "groups",
    "extensions",
    "extension_groups",
  ];
  const backend = readFileSync(
    new URL("../../src-tauri/src/sync/engine.rs", import.meta.url),
    "utf8",
  );
  for (const folder of folders) {
    const [command, { enabled, ...ids }] = shareCommand({ folder, id: "r1" });
    const [[argument, id]] = Object.entries(ids);
    const parameter = argument.replace(/[A-Z]/g, (c) => `_${c.toLowerCase()}`);
    const [, signature] = backend.split(`pub async fn ${command}(`);
    assert.ok(
      signature.split(")")[0].includes(`${parameter}: String`),
      command,
    );
    assert.deepEqual([id, enabled], ["r1", true]);
  }
  const locales = new URL("../i18n/locales/", import.meta.url);
  for (const file of readdirSync(locales)) {
    const { workspace } = JSON.parse(readFileSync(new URL(file, locales)));
    for (const kind of ["proxy", "vpn", "group", "extensions", "several"]) {
      assert.match(
        workspace.withheld[kind],
        /\{\{profile\}\}/,
        `${file} ${kind}`,
      );
    }
  }
});
