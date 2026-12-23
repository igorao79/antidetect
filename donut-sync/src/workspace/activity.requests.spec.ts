import { activityQuery, reportedEvents } from "./activity.requests.js";

const event = (over: Record<string, unknown> = {}) => ({
  action: "proxy.update",
  targetType: "proxy",
  targetId: "x1",
  targetName: "Germany",
  ...over,
});
const only = (value: unknown) => reportedEvents({ events: [value] })[0];

describe("what an app may report", () => {
  it("keeps the known fields of a known event", () => {
    expect(
      only(
        event({
          detail: { fields: ["note", "password", "name"], host: "1.2.3.4" },
          actor: "someone else",
        }),
      ),
    ).toEqual({
      action: "proxy.update",
      targetType: "proxy",
      targetId: "x1",
      targetName: "Germany",
      detail: { fields: ["name", "note"] },
    });
  });

  it("leaves out what it has no words for", () => {
    expect(
      reportedEvents({
        events: [
          event({ action: "proxy.explode" }),
          event({ action: "profile.launch", targetType: "profile" }),
          event({ action: "member.remove", targetType: "member" }),
          event({ targetType: "profile" }),
          event({ targetId: "" }),
          event({ targetId: 7 }),
          null,
          "proxy.update",
        ],
      }),
    ).toEqual([]);
  });

  it("tells what an app did by itself, only where it does", () => {
    const expired = { fields: ["proxy"], reason: "expired" };
    const detailOf = (over: object, detail: object) =>
      only(event({ ...over, detail }))?.detail;
    expect(detailOf({ action: "proxy.delete" }, expired)).toEqual(expired);
    const profile = { action: "profile.update", targetType: "profile" };
    expect(detailOf(profile, expired)).toEqual(expired);
    expect(detailOf(profile, { reason: "bored" })).toBeNull();
    const deleted = { action: "profile.delete", targetType: "profile" };
    expect(detailOf(deleted, { reason: "expired" })).toBeNull();
  });

  it("takes the number of edits that never arrived", () => {
    const missing = (count: unknown) =>
      only({
        action: "journal.missing",
        targetType: "journal",
        targetId: "missing",
        detail: { count, fields: ["name"] },
      });
    expect(missing(12)?.detail).toEqual({ count: 12 });
    expect(missing(1e12)?.detail).toEqual({ count: 1_000_000 });
    for (const count of [0, -1, 1.5, "12", null, undefined]) {
      expect(missing(count)).toBeUndefined();
    }
  });

  it("cuts long ids and names and drops control characters", () => {
    const long = "x".repeat(300);
    const taken = only(event({ targetId: long, targetName: `a\n${long}` }));
    expect(taken.targetId).toHaveLength(128);
    expect(taken.targetName).toHaveLength(200);
    expect(taken.targetName?.startsWith("ax")).toBe(true);
  });

  it.each([
    "10.1.2.3:8080",
    "10.1.2.3",
    "socks5://user:pass@gate.example.com:1080",
    "user:pass@gate",
    "gate.example.com:1080:user:pass",
    "gate.example.com",
    "gate:8080",
    "Berlin 10.1.2.3",
    "wg-185-12-3-4 (WireGuard)",
    "DE vpn.example.com (WireGuard)",
    "vpn.example.com_51820",
    "прокси пример.рф",
    "2001:db8::1",
    "office fe80::1",
  ])("never keeps an address as a proxy's or VPN's name: %s", (targetName) => {
    expect(only(event({ targetName })).targetName).toBeNull();
    const vpn = { action: "vpn.create", targetType: "vpn", targetName };
    expect(only(event(vpn)).targetName).toBeNull();
    const group = { action: "group.create", targetType: "group", targetName };
    expect(only(event(group)).targetName).toBe(targetName);
  });

  it.each([
    "Germany 10:30",
    "Anna, v2.1",
    "Shop #4",
    "wg0 (WireGuard)",
    "U.S. 2",
    "Прокси №5",
  ])("keeps an ordinary proxy name: %s", (targetName) => {
    expect(only(event({ targetName })).targetName).toBe(targetName);
  });

  it("refuses more than 50 events, or none at all", () => {
    expect(() =>
      reportedEvents({ events: Array.from({ length: 51 }, () => event()) }),
    ).toThrow("at most 50");
    expect(() => reportedEvents({})).toThrow("events must be an array");
    expect(() => reportedEvents(null)).toThrow("events must be an array");
  });
});

describe("what the journal may be asked", () => {
  it("reads every filter", () => {
    expect(
      activityQuery({
        cursor: "42",
        limit: "10",
        actor: "api:k-1",
        targetType: "api_key",
        action: "profile.*",
        since: "2026-12-01T12:00:00+02:00",
      }),
    ).toEqual({
      cursor: 42,
      limit: 10,
      actor: "api:k-1",
      targetType: "api_key",
      action: "profile.*",
      since: "2026-12-01T10:00:00.000Z",
    });
  });

  it("answers 50 lines unless asked, and never more than 200", () => {
    expect(activityQuery({}).limit).toBe(50);
    expect(activityQuery({ limit: "0" }).limit).toBe(1);
    expect(activityQuery({ limit: "5000" }).limit).toBe(200);
  });

  it.each([
    { cursor: "1;drop" },
    { limit: "-1" },
    { actor: "a b" },
    { actor: ["a", "b"] },
    { targetType: "planet" },
    { action: "profile" },
    { action: "Profile.delete" },
    { since: "yesterday" },
    { since: "2026-13-45" },
  ])("refuses %j", (query) => {
    expect(() => activityQuery(query)).toThrow("Invalid");
  });
});
