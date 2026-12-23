import assert from "node:assert/strict";
import test from "node:test";
import {
  acceptSimilar,
  afterImport,
  COOKIE_FILE_LIMITS,
  cookiesToWrite,
  filesPerProfile,
  isUnconfirmed,
  isWarning,
  problemsOf,
  profileChoices,
  profilesOf,
  refusalFor,
  rowsToImport,
  sitesToWrite,
  stopRun,
  toItems,
  toRows,
  undecidedFirst,
  withoutRepeats,
} from "./cookie-files.ts";

const match = (over = {}) => ({
  file: 0,
  name: "Shop.txt",
  content: null,
  profileId: "p1",
  matchedBy: "name",
  approximate: false,
  unresolved: null,
  candidates: [],
  cookies: 3,
  expired: 0,
  sites: ["shop.com"],
  expiredSites: [],
  issues: [],
  blockedBy: null,
  ...over,
});

const row = (id, over) => ({
  id,
  fileId: id.split(":")[0],
  match: match(over),
  content: `cookies ${id}`,
});

const around = (rows, over = {}) => {
  const { choices = {}, includeExpired = false } = over;
  return {
    choices,
    includeExpired,
    mode: "merge",
    filesPerProfile: filesPerProfile(rows, { choices, includeExpired }),
    filledProfiles: new Set(),
    isBlocked: () => false,
    clearsOnClose: () => false,
    ...over,
  };
};

/** What the import button counts. */
const targets = (rows, surroundings) =>
  profilesOf(rowsToImport(rows, surroundings), surroundings.choices);

test("a file over a limit is refused with the limit it breaks", () => {
  const none = { count: 0, bytes: 0 };
  const { files, fileBytes, totalBytes } = COOKIE_FILE_LIMITS;
  assert.equal(refusalFor(10, none), null);
  assert.equal(refusalFor(fileBytes, none), null);
  assert.equal(refusalFor(fileBytes + 1, none), "tooLarge");
  assert.equal(refusalFor(10, { count: files, bytes: 0 }), "tooMany");
  assert.equal(
    refusalFor(10, { count: 9, bytes: totalBytes - 5 }),
    "totalTooLarge",
  );
});

test("a file leaves with its last row, a split one remembers what is imported", () => {
  const files = ["a", "b", "c"].map((id) => ({
    id,
    name: id,
    content: "",
    bytes: 0,
    imported: id === "b" ? ["b › Old"] : [],
  }));
  const rows = [
    row("a:a", { name: "a" }),
    row("b:b › Shop", { name: "b › Shop" }),
    row("b:b › Bank", { name: "b › Bank" }),
    row("c:c", { name: "c" }),
  ];
  const left = afterImport(files, rows, new Set(["a:a", "b:b › Shop"]));
  assert.deepEqual(
    left.rows.map((r) => r.id),
    ["b:b › Bank", "c:c"],
  );
  assert.deepEqual(
    left.files.map((file) => [file.id, file.imported]),
    [
      ["b", ["b › Old", "b › Shop"]],
      ["c", []],
    ],
  );
  const all = new Set(rows.map((r) => r.id));
  assert.deepEqual(afterImport(files, rows, all), { files: [], rows: [] });
});

test("the same file picked twice is added once", () => {
  const loaded = [{ name: "a.txt", content: "1" }];
  const incoming = [
    { name: "a.txt", content: "1" },
    { name: "a.txt", content: "2" },
    { name: "b.txt", content: "1" },
    { name: "b.txt", content: "1" },
  ];
  assert.deepEqual(withoutRepeats(loaded, incoming), [
    { name: "a.txt", content: "2" },
    { name: "b.txt", content: "1" },
  ]);
});

test("a part of a file is imported with its own cookies", () => {
  const files = [
    { id: "f1", name: "a.txt", content: "whole a", bytes: 7 },
    { id: "f2", name: "all.json", content: "whole b", bytes: 7 },
  ];
  const rows = toRows(files, [
    match({ file: 0, name: "a.txt" }),
    match({
      file: 1,
      name: "all.json › Shop",
      content: "part",
      profileId: "p2",
    }),
  ]);
  assert.deepEqual(toItems(rows, {}), [
    { name: "a.txt", content: "whole a", profileId: "p1" },
    { name: "all.json › Shop", content: "part", profileId: "p2" },
  ]);
  assert.equal(new Set(rows.map((r) => r.id)).size, 2);
});

test("the person's choice replaces the match, and skipping is a choice", () => {
  const rows = [row("a"), row("b", { profileId: "p2" })];
  const choices = { a: "p9", b: null };
  assert.deepEqual(
    toItems(rows, choices).map((item) => item.profileId),
    ["p9"],
  );
  assert.deepEqual(problemsOf(rows[1], around(rows, { choices })), []);
  assert.equal(rowsToImport(rows, around(rows, { choices })).length, 1);
});

test("a file without a profile says why until one is chosen", () => {
  for (const unresolved of [
    "noMatch",
    "severalProfiles",
    "severalFiles",
    "notSelected",
  ]) {
    const rows = [row("a", { profileId: null, matchedBy: null, unresolved })];
    assert.deepEqual(problemsOf(rows[0], around(rows)), [unresolved]);
    assert.equal(targets(rows, around(rows)), 0);
    const chosen = around(rows, { choices: { a: "p1" } });
    assert.deepEqual(problemsOf(rows[0], chosen), []);
    assert.equal(targets(rows, chosen), 1);
  }
});

test("a file without cookies is never imported, and a missing site is named", () => {
  const empty = [row("a", { cookies: 0 })];
  assert.deepEqual(problemsOf(empty[0], around(empty)), ["noCookies"]);
  assert.deepEqual(rowsToImport(empty, around(empty)), []);

  const pairs = [
    row("a", { cookies: 0, issues: [{ code: "SITE_REQUIRED", count: 1 }] }),
  ];
  assert.deepEqual(problemsOf(pairs[0], around(pairs)), ["noSite"]);
});

test("expired cookies count only when they are asked for", () => {
  const rows = [row("a", { cookies: 4, expired: 4 })];
  assert.equal(cookiesToWrite(rows[0].match, false), 0);
  assert.deepEqual(problemsOf(rows[0], around(rows)), ["allExpired"]);
  assert.deepEqual(rowsToImport(rows, around(rows)), []);

  const all = around(rows, { includeExpired: true });
  assert.deepEqual(problemsOf(rows[0], all), []);
  assert.equal(rowsToImport(rows, all).length, 1);
});

test("a blocked profile gets nothing, and its row gives every reason", () => {
  const rows = [
    row("a", { approximate: true }),
    row("b", { profileId: "p2" }),
    row("c", { cookies: 2, expired: 2 }),
  ];
  const isBlocked = (id) => id === "p1";
  const blocked = around(rows, { isBlocked });
  assert.deepEqual(problemsOf(rows[0], blocked), ["blocked", "similarName"]);
  assert.deepEqual(problemsOf(rows[2], blocked), ["blocked", "allExpired"]);
  const accepted = around(rows, { isBlocked, choices: { a: "p1" } });
  assert.deepEqual(problemsOf(rows[0], accepted), ["blocked"]);
  assert.deepEqual(
    rowsToImport(rows, accepted).map((r) => r.id),
    ["b"],
  );
  assert.equal(targets(rows, accepted), 1);
});

test("two files for one profile are a warning and one profile", () => {
  const rows = [
    row("a"),
    row("b", { profileId: null }),
    row("c", { cookies: 0 }),
    row("d", { expired: 3 }),
    row("e", { approximate: true }),
  ];
  assert.deepEqual(
    problemsOf(rows[0], around(rows)),
    [],
    "only files that are imported count",
  );
  const chosen = around(rows, { choices: { b: "p1" } });
  assert.deepEqual(problemsOf(rows[0], chosen), ["sharedProfile"]);
  assert.deepEqual(problemsOf(rows[1], chosen), ["sharedProfile"]);
  assert.deepEqual(problemsOf(rows[4], chosen), ["similarName"]);
  assert.equal(targets(rows, chosen), 1);
});

test("a profile filled by an earlier import stays a warning, by mode", () => {
  const rows = [row("a"), row("b", { profileId: "p2" })];
  const filledProfiles = new Set(["p1"]);
  const merging = around(rows, { filledProfiles });
  assert.deepEqual(problemsOf(rows[0], merging), ["filledProfile"]);
  assert.deepEqual(problemsOf(rows[1], merging), []);
  const replacing = around(rows, {
    filledProfiles,
    mode: "replaceMatchingSites",
  });
  assert.deepEqual(problemsOf(rows[0], replacing), ["filledProfileReplace"]);
  assert.ok(isWarning("filledProfile") && isWarning("filledProfileReplace"));
  assert.equal(targets(rows, replacing), 2);
});

test("a similar name is not imported until the person accepts it", () => {
  const rows = [
    row("a", { approximate: true }),
    row("b", { profileId: "p2" }),
    row("c", { approximate: true, profileId: "p3" }),
    row("d", { approximate: true, profileId: "p4", cookies: 0 }),
  ];
  assert.deepEqual(problemsOf(rows[0], around(rows)), ["similarName"]);
  assert.equal(targets(rows, around(rows)), 1);
  assert.equal(rows.filter((r) => isUnconfirmed(r, {})).length, 2);

  const one = around(rows, { choices: { a: "p1" } });
  assert.deepEqual(problemsOf(rows[0], one), []);
  assert.equal(targets(rows, one), 2);

  const choices = acceptSimilar(rows, { a: null });
  assert.deepEqual(choices, { a: null, c: "p3" }, "a skipped file stays so");
  assert.equal(targets(rows, around(rows, { choices })), 2);
});

test("rows that wait for the person come first, similar names on top", () => {
  const open = { profileId: null, unresolved: "noMatch" };
  const rows = [
    row("exact"),
    row("open", open),
    row("other", { profileId: null, unresolved: "notSelected" }),
    row("similar", { approximate: true }),
    row("empty", { ...open, cookies: 0 }),
    row("decided", open),
  ];
  const order = undecidedFirst(rows, { decided: "p9" }).map((r) => r.id);
  assert.deepEqual(order, [
    "similar",
    "open",
    "exact",
    "other",
    "empty",
    "decided",
  ]);
  assert.equal(rows[0].id, "exact", "the rows themselves stay as they were");
});

test("sites are counted once over all files, without those left out", () => {
  const rows = [
    row("a", { sites: ["shop.com", "old.com"], expiredSites: ["old.com"] }),
    row("b", { sites: ["shop.com", "bank.com"] }),
  ];
  assert.equal(sitesToWrite(rows, false), 2);
  assert.equal(sitesToWrite(rows, true), 3);
  assert.equal(sitesToWrite([], true), 0);
});

test("a stop that comes too early is asked again until it takes", async () => {
  const answers = [false, false, true, true];
  let pauses = 0;
  const pause = async () => {
    pauses += 1;
  };
  await stopRun(
    async () => answers.shift(),
    () => true,
    pause,
  );
  assert.deepEqual([answers.length, pauses], [1, 2]);

  let asked = 0;
  await stopRun(
    async () => {
      asked += 1;
      return false;
    },
    () => asked < 2,
    pause,
  );
  assert.equal(asked, 2, "it gives up once the import is over");
});

test("a profile that erases its data on close is a warning", () => {
  const rows = [row("a")];
  const erasing = around(rows, { clearsOnClose: () => true });
  assert.deepEqual(problemsOf(rows[0], erasing), ["clearsOnClose"]);
  assert.equal(targets(rows, erasing), 1);
});

test("the picker lists likely profiles first, then by name, up to a limit", () => {
  const profiles = [
    { id: "1", name: "Shop 10" },
    { id: "2", name: "Shop 2" },
    { id: "3", name: "bank" },
    { id: "4", name: "Shop 1" },
  ];
  const ids = (choices) => choices.shown.map((profile) => profile.id);
  assert.deepEqual(ids(profileChoices(profiles, ["1"], "", 9)), [
    "1",
    "3",
    "4",
    "2",
  ]);
  assert.deepEqual(ids(profileChoices(profiles, [], "sHop 1", 9)), ["4", "1"]);
  const few = profileChoices(profiles, [], "", 3);
  assert.equal(few.shown.length, 3);
  assert.equal(few.hidden, 1);
  assert.deepEqual(
    profiles.map((profile) => profile.id),
    ["1", "2", "3", "4"],
  );
});
