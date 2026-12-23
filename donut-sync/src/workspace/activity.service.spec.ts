import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { UserContext } from "../auth/user-context.interface.js";
import type { ReportedEvent } from "./activity.requests.js";
import { ActivityService, MAX_REPORTED_PER_HOUR } from "./activity.service.js";
import type { HourlyLimit } from "./hourly-limit.js";
import type { WorkspaceService } from "./workspace.service.js";
import { WorkspaceStore } from "./workspace.store.js";

const anna: UserContext = {
  mode: "self-hosted",
  prefix: "",
  profileLimit: 0,
  sub: "m1",
  role: "member",
  name: "Anna",
};
const deleted: ReportedEvent = {
  action: "profile.delete",
  targetType: "profile",
  targetId: "p1",
  targetName: "Shop",
  detail: null,
};

describe("ActivityService", () => {
  let dir: string;
  let store: WorkspaceStore;
  let activity: ActivityService;

  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), "owl-journal-"));
    store = new WorkspaceStore(dir);
    activity = new ActivityService({ store } as unknown as WorkspaceService);
  });

  afterEach(() => {
    store.close();
    rmSync(dir, { recursive: true, force: true });
  });

  const lines = async () =>
    (await activity.page({ limit: 50 })).items.map(({ action, target }) => [
      action,
      target.name,
    ]);

  it("names a profile once its record can be read", async () => {
    let name: string | null = null;
    activity.readNamesWith(() => Promise.resolve(name));
    activity.shared(anna, "p1");
    expect(await lines()).toEqual([["profile.share", null]]);
    name = "Shop";
    expect(await lines()).toEqual([["profile.share", "Shop"]]);
  });

  it("pages through the journal", async () => {
    for (const id of ["a", "b", "c"]) activity.shared(anna, id);
    const first = await activity.page({ limit: 2 });
    expect(first.items.map(({ target }) => target.id)).toEqual(["c", "b"]);
    const next = await activity.page({
      limit: 2,
      cursor: Number(first.nextCursor),
    });
    expect(next.items.map(({ target }) => target.id)).toEqual(["a"]);
    expect(next.nextCursor).toBeNull();
  });

  it("writes one line for a deletion, whoever tells first", async () => {
    await activity.unshared(anna, "p1", Promise.resolve("Shop"));
    expect(await lines()).toEqual([["profile.unshare", "Shop"]]);
    activity.report(anna, [deleted]);
    expect(await lines()).toEqual([["profile.delete", "Shop"]]);

    activity.report(anna, [{ ...deleted, targetId: "p2" }]);
    await activity.unshared(anna, "p2", Promise.resolve("Shop"));
    expect(await lines()).toEqual([
      ["profile.delete", "Shop"],
      ["profile.delete", "Shop"],
    ]);
  });

  it("falls back on the last name of a profile whose record is sealed", async () => {
    activity.report(anna, [{ ...deleted, action: "profile.rename" }]);
    await activity.unshared(anna, "p1", Promise.reject(new Error("sealed")));
    expect((await lines())[0]).toEqual(["profile.unshare", "Shop"]);
  });

  it("takes only so many reports from one member an hour", () => {
    const event = { ...deleted, action: "profile.update" };
    const batch = Array.from({ length: 50 }, () => event);
    for (let sent = 0; sent < MAX_REPORTED_PER_HOUR; sent += batch.length) {
      expect(activity.report(anna, batch)).toBe(50);
    }
    expect(() => activity.report(anna, [event])).toThrow("Too many events");
    expect(activity.report({ ...anna, sub: "m2" }, [event])).toBe(1);
  });

  it("has room for two imports of the longest table within the hour", () => {
    // 1000 profiles, each shared, with its proxy, and put into a group.
    expect(MAX_REPORTED_PER_HOUR).toBeGreaterThanOrEqual(2 * 1000 * 4);
  });

  it("does not call what the app did by itself the member's act", () => {
    const expired: ReportedEvent = {
      action: "proxy.delete",
      targetType: "proxy",
      targetId: "x1",
      targetName: "Germany",
      detail: { reason: "expired" },
    };
    activity.report(anna, [
      expired,
      { ...expired, targetId: "x2", detail: null },
    ]);
    const [byHand, byItself] = store.activity.list({ limit: 10 });
    expect(byHand.actor.kind).toBe("member");
    expect(byItself).toMatchObject({
      actor: { userId: "m1", email: "Anna", kind: "server" },
      detail: { reason: "expired" },
    });
  });

  it("counts shared profiles in what one member may report in an hour", async () => {
    const warn = jest
      .spyOn(
        (activity as unknown as { logger: { warn: () => void } }).logger,
        "warn",
      )
      .mockImplementation(() => {});
    const limits = activity as unknown as { reported: HourlyLimit };
    limits.reported.take("m1", MAX_REPORTED_PER_HOUR - 1);
    for (const id of ["a", "b", "c"]) activity.shared(anna, id);
    activity.shared({ ...anna, sub: "m2" }, "d");
    const { items } = await activity.page({ limit: 50 });
    expect(items.map(({ target }) => target.id)).toEqual(["d", "a"]);
    expect(warn).toHaveBeenCalledTimes(1);
    expect(() => activity.report(anna, [deleted])).toThrow("Too many events");
  });

  it("never fails what it writes about", () => {
    const warn = jest
      .spyOn(
        (activity as unknown as { logger: { warn: () => void } }).logger,
        "warn",
      )
      .mockImplementation(() => {});
    store.close();
    expect(() => activity.shared(anna, "p1")).not.toThrow();
    expect(warn).toHaveBeenCalled();
    store = new WorkspaceStore(dir);
  });

  it("writes nothing more once the server stops", async () => {
    activity.onModuleDestroy();
    activity.shared(anna, "p1");
    expect(store.activity.list({ limit: 10 })).toEqual([]);
  });
});
