import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import i18next from "i18next";

// The module imports its neighbours the way the bundler resolves them,
// without an extension; node needs the `.ts` spelled out.
registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.startsWith("./") && !/\.[cm]?[jt]s$/.test(specifier)) {
      try {
        return nextResolve(`${specifier}.ts`, context);
      } catch {
        return nextResolve(specifier, context);
      }
    }
    return nextResolve(specifier, context);
  },
});

const {
  durationParts,
  restorePointDate,
  workspaceActivityCsv,
  workspaceActivityLine,
} = await import("./workspace-activity.ts");
const { mergePeople, peopleIn } = await import("./team-activity.ts");

const LOCALES = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
  "i18n",
  "locales",
);
const LANGUAGES = readdirSync(LOCALES)
  .filter((name) => name.endsWith(".json"))
  .map((name) => name.replace(/\.json$/, ""));

/** The app's own translator for `language`. A missing text fails the test. */
async function translator(language) {
  const file = path.join(LOCALES, `${language}.json`);
  const instance = i18next.createInstance();
  await instance.init({
    lng: language,
    resources: {
      [language]: { translation: JSON.parse(readFileSync(file, "utf8")) },
    },
    interpolation: { escapeValue: false },
    parseMissingKeyHandler: (key) => {
      throw new Error(`${language} has no text at ${key}`);
    },
  });
  return instance.t;
}

const NOWHERE = new Map();

function entry(action, detail = null, more = {}) {
  return {
    id: 1,
    at: "2026-12-20T10:00:00.000Z",
    actor: { userId: "m1", email: "Анна", kind: "member" },
    action,
    target: { type: action.split(".")[0], id: "x1", name: "Shop 1" },
    detail,
    source: "server",
    ...more,
  };
}

/** Every action the server writes down or takes from an app. */
const ENTRIES = [
  entry("profile.launch"),
  entry("profile.launch_failed"),
  entry("profile.stop", { seconds: 2400 }),
  entry("profile.stop", { seconds: 5 }),
  entry("profile.stop"),
  entry("profile.stop", { ended: "lapsed", seconds: 2400 }),
  entry("profile.stop", { ended: "lapsed" }),
  entry("profile.stop", { ended: "removed", seconds: 60 }),
  entry("profile.unlock", { holder: "Борис", seconds: 60 }),
  entry("profile.edit_data"),
  entry("profile.share"),
  entry("profile.unshare"),
  entry("profile.point_restore", { point: "20261222T101500Z-1a2b" }),
  entry("profile.point_restore"),
  entry("profile.point_delete", { point: "20261222T101500Z-1a2b" }),
  entry("profile.point_delete"),
  entry("profile.create"),
  entry("profile.rename"),
  entry("profile.update", { fields: ["proxy"] }),
  entry("profile.bulk_update"),
  entry("profile.delete"),
  entry("profile.restore"),
  entry("proxy.create"),
  entry("proxy.update"),
  entry("proxy.delete"),
  entry("group.create"),
  entry("group.update"),
  entry("group.delete"),
  entry("vpn.create"),
  entry("vpn.update"),
  entry("vpn.delete"),
  entry("extension.add"),
  entry("extension.update"),
  entry("extension.delete"),
  entry("extension.group_create"),
  entry("extension.group_update"),
  entry("extension.group_delete"),
  entry("template.create"),
  entry("template.update"),
  entry("template.delete"),
  entry("status.create"),
  entry("status.update"),
  entry("status.delete"),
  entry("member.invite"),
  entry("member.join"),
  entry("member.leave"),
  entry("member.remove"),
  entry("invitation.cancel"),
  entry("api_key.create", { scope: "full" }),
  entry("api_key.create", { scope: "read" }),
  entry("api_key.revoke"),
  entry("profile.update", { fields: ["proxy"], reason: "expired" }),
  entry("proxy.delete", { reason: "expired" }),
  entry("journal.missing", { count: 12 }),
];

test("a time is told by its two largest units", () => {
  assert.deepEqual(durationParts(59), []);
  assert.deepEqual(durationParts(40 * 60 + 30), [
    { unit: "minutes", count: 40 },
  ]);
  assert.deepEqual(durationParts(2 * 3600), [{ unit: "hours", count: 2 }]);
  assert.deepEqual(durationParts(2 * 3600 + 5 * 60), [
    { unit: "hours", count: 2 },
    { unit: "minutes", count: 5 },
  ]);
  assert.deepEqual(durationParts(26 * 3600 + 59 * 60), [
    { unit: "days", count: 1 },
    { unit: "hours", count: 2 },
  ]);
  assert.deepEqual(durationParts(24 * 3600 + 5 * 60), [
    { unit: "days", count: 1 },
  ]);
});

test("a restore point's name says when it was made", () => {
  assert.equal(
    restorePointDate("20261222T101500Z-1a2b")?.toISOString(),
    "2026-12-22T10:15:00.000Z",
  );
  assert.equal(restorePointDate("latest"), null);
  assert.equal(restorePointDate("20269999T999999Z-1a2b"), null);
  assert.equal(restorePointDate(undefined), null);
});

test("a session reads as sentences with the time it was open", async () => {
  const t = await translator("ru");
  const text = (item) => workspaceActivityLine(item, t, NOWHERE, "ru").text;
  assert.equal(text(entry("profile.launch")), "открыл(а) профиль «Shop 1»");
  assert.equal(
    text(entry("profile.stop", { seconds: 40 * 60 })),
    "закрыл(а) профиль «Shop 1» через 40 минут",
  );
  assert.equal(
    text(entry("profile.stop", { seconds: 3600 + 60 })),
    "закрыл(а) профиль «Shop 1» через 1 час 1 минуту",
  );
  assert.equal(
    text(entry("profile.stop", { seconds: 3 * 3600 + 2 * 60 })),
    "закрыл(а) профиль «Shop 1» через 3 часа 2 минуты",
  );
  assert.equal(
    text(entry("profile.stop", { seconds: 20 })),
    "закрыл(а) профиль «Shop 1» меньше чем через минуту",
  );
  assert.equal(
    text(entry("profile.stop", { ended: "lapsed" })),
    "потерял(а) связь с сервером, профиль «Shop 1» отмечен закрытым",
  );
});

for (const language of LANGUAGES) {
  test(`every entry reads as words in ${language}`, async () => {
    const t = await translator(language);
    const texts = ENTRIES.map((item) => {
      const { text } = workspaceActivityLine(item, t, NOWHERE, language);
      assert.doesNotMatch(
        text,
        /\{\{|\}\}|undefined|_|workspaceActivity|teamActivity/,
        `${item.action}: ${text}`,
      );
      assert.ok(!text.includes(item.action), `${language} shows a code`);
      return text;
    });
    assert.equal(new Set(texts).size, texts.length, "two entries read alike");

    const unknown = workspaceActivityLine(
      entry("profile.teleport"),
      t,
      NOWHERE,
      language,
    );
    assert.ok(!unknown.text.includes("teleport"));
  });
}

test("a line names who acted, what changed and that a key did it", async () => {
  const t = await translator("en");
  const line = (item) => workspaceActivityLine(item, t, NOWHERE, "en");

  const edit = entry("profile.update", {
    fields: ["proxy", "bulk_locked", "secret"],
  });
  assert.deepEqual(line(edit).notes, [
    "Changed: Proxy, Protected from bulk actions",
  ]);

  const byKey = entry("member.remove", null, {
    actor: { userId: "api:k1", email: "CRM", kind: "api" },
  });
  assert.equal(line(byKey).who, "CRM");
  assert.deepEqual(line(byKey).notes, ["with an API key"]);

  const byToken = entry("member.invite", null, {
    actor: { userId: "sync-token", email: "Owner", kind: "member" },
  });
  assert.equal(line(byToken).who, "Owner (server token)");
});

test("what the app did by itself is not the person's act", async () => {
  const t = await translator("en");
  const actor = { userId: "m1", email: "Anna", kind: "server" };
  const line = (action, detail) =>
    workspaceActivityLine(entry(action, detail, { actor }), t, NOWHERE, "en");
  assert.deepEqual(line("proxy.delete", { reason: "expired" }), {
    who: "Owl",
    text: "removed the proxy “Shop 1”, its last day has passed",
    notes: ["on the computer of Anna"],
  });
  assert.equal(
    line("profile.update", { fields: ["proxy"], reason: "expired" }).text,
    "took the expired proxy out of the profile “Shop 1”",
  );
});

test("the journal says how many changes it misses", async () => {
  const t = await translator("ru");
  const text = (count) =>
    workspaceActivityLine(entry("journal.missing", { count }), t, NOWHERE, "ru")
      .text;
  assert.equal(text(1), "внёс(-ла) 1 изменение, оно не попало в журнал");
  assert.equal(text(3), "внёс(-ла) 3 изменения, они не попали в журнал");
  assert.equal(text(1200), "внёс(-ла) 1200 изменений, они не попали в журнал");
});

test("an item is called what it was called then, else what it is called here", async () => {
  const t = await translator("en");
  const names = new Map([["x1", "Shop today"]]);
  const text = (name) =>
    workspaceActivityLine(
      entry("profile.launch", null, {
        target: { type: "profile", id: "x1", name },
      }),
      t,
      names,
      "en",
    ).text;
  assert.equal(text("Shop then"), "opened the profile “Shop then”");
  assert.equal(text(null), "opened the profile “Shop today”");
});

test("the export has a header, a row per entry and no formulas", async () => {
  const t = await translator("en");
  const csv = workspaceActivityCsv(
    [
      entry("profile.launch"),
      entry(
        "profile.update",
        { fields: ["proxy", "tags"] },
        { actor: { userId: "m2", email: "=cmd()", kind: "member" } },
      ),
    ],
    t,
    NOWHERE,
    "en",
  );
  const [header, first, second, end] = csv.split("\r\n");
  assert.equal(header, "Time,Person,What happened,Details");
  assert.match(
    first,
    /^2026-12-\d\d \d\d:\d\d,Анна,opened the profile “Shop 1”,$/,
  );
  assert.match(second, /,'=cmd\(\),.*"Changed: Proxy, Tags"$/);
  assert.equal(end, "");
});

test("whoever left can still be picked from the entries", () => {
  const seen = peopleIn([
    entry("profile.launch"),
    entry("profile.stop"),
    entry("profile.launch", null, {
      actor: { userId: null, email: null, kind: "server" },
    }),
  ]);
  assert.deepEqual(seen, [{ id: "m1", name: "Анна" }]);
  assert.deepEqual(
    mergePeople(
      [
        { id: "m2", name: "Борис" },
        { id: "m1", name: "Анна К." },
      ],
      seen,
    ),
    [
      { id: "m2", name: "Борис" },
      { id: "m1", name: "Анна К." },
    ],
  );
});
