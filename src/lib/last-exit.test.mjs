import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import test from "node:test";
import {
  countryChange,
  EXIT_CHANGE_MAX_NAMES,
  exitChangeNotice,
  exitMoment,
  isCurrentExit,
} from "./last-exit.ts";

const exits = (country, changedFrom = null) => ({
  last: {
    ip: "203.0.113.7",
    country,
    timezone: null,
    at: 100,
    proxy_id: "p",
    vpn_id: null,
  },
  previous: null,
  changed_from: changedFrom,
});
const profiles = ["a", "b", "c", "d", "e", "f", "g"].map((id) => ({
  id,
  name: `Shop ${id}`,
}));
const toPoland = { from: "DE", to: "PL" };

test("a change of country is there while it is marked", () => {
  assert.deepEqual(countryChange(exits("PL", "DE")), toPoland);
  assert.equal(countryChange(exits("PL")), null);
  assert.equal(countryChange(undefined), null);
  assert.equal(countryChange(exits(null, "DE")), null);
});

test("an exit is the current one of a running browser it was measured for", () => {
  const { last } = exits("PL");
  assert.equal(isCurrentExit(last, true, 100), true);
  assert.equal(isCurrentExit(last, true, undefined), true);
  assert.equal(isCurrentExit(last, false, 100), false);
  // The exit of the launch at 101 is not known yet.
  assert.equal(isCurrentExit(last, true, 101), false);
});

test("one profile is told by its name with both countries", () => {
  assert.deepEqual(exitChangeNotice(new Map([["a", toPoland]]), profiles), {
    kind: "one",
    ids: ["a"],
    name: "Shop a",
    ...toPoland,
  });
});

test("profiles that move together share one notice with their common change", () => {
  const changes = new Map(profiles.map(({ id }) => [id, toPoland]));
  const notice = exitChangeNotice(changes, profiles);
  assert.equal(notice.kind, "many");
  assert.equal(notice.ids.length, 7);
  assert.equal(EXIT_CHANGE_MAX_NAMES, 5);
  assert.deepEqual(
    notice.names,
    ["a", "b", "c", "d", "e"].map((id) => `Shop ${id}`),
  );
  assert.equal(notice.more, 2);
  assert.deepEqual(notice.change, toPoland);
});

test("profiles that moved differently share a notice without countries", () => {
  const changes = new Map([
    ["a", toPoland],
    ["b", { from: "FR", to: "PL" }],
  ]);
  const notice = exitChangeNotice(changes, profiles);
  assert.equal(notice.change, null);
  assert.equal(notice.more, 0);
});

test("a deleted profile is left out, and none left means no notice", () => {
  const changes = new Map([
    ["a", toPoland],
    ["gone", toPoland],
  ]);
  assert.equal(exitChangeNotice(changes, profiles).kind, "one");
  assert.equal(exitChangeNotice(new Map([["gone", toPoland]]), profiles), null);
  assert.equal(exitChangeNotice(new Map(), profiles), null);
});

const seconds = (...parts) => new Date(...parts).getTime() / 1000;

test("a moment is today, yesterday or a date, by the calendar", () => {
  const now = seconds(2026, 11, 23, 0, 30);
  const day = (at) => exitMoment(at, now, "en-GB").day;
  assert.equal(day(seconds(2026, 11, 23, 0, 10)), "today");
  assert.equal(day(seconds(2026, 11, 22, 23, 50)), "yesterday");
  assert.equal(day(seconds(2026, 11, 16, 14, 20)), "16 Dec");
  assert.match(day(seconds(2025, 11, 16, 14, 20)), /2025/);
  assert.equal(
    exitMoment(seconds(2026, 11, 22, 14, 20), now, "ru").day,
    "вчера",
  );
  assert.equal(
    exitMoment(seconds(2026, 11, 22, 14, 20), now, "ru").time,
    "14:20",
  );
});

const LOCALES = new URL("../i18n/locales/", import.meta.url);

test("every language names both countries, the day and the time", () => {
  const placeholders = {
    toastOne: ["name", "from", "to"],
    changed: ["from", "to"],
    moment: ["day", "time"],
    now: ["place", "ip", "moment"],
    last: ["place", "ip", "moment"],
    before: ["place", "ip", "moment"],
  };
  for (const file of readdirSync(LOCALES)) {
    const { lastExit } = JSON.parse(
      readFileSync(new URL(file, LOCALES), "utf8"),
    );
    for (const [key, names] of Object.entries(placeholders)) {
      for (const name of names) {
        assert.ok(lastExit[key].includes(`{{${name}}}`), `${file} ${key}`);
      }
    }
  }
});
