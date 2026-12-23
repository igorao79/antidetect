import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  ACTIVITY_KEEP_MS,
  type ActivityEvent,
  type ActivityTable,
  type Actor,
} from "./activity.table.js";
import { WorkspaceStore } from "./workspace.store.js";

const ANNA: Actor = { id: "m1", name: "Anna", kind: "member" };
const BORIS: Actor = { id: "m2", name: "Boris", kind: "member" };

describe("ActivityTable", () => {
  let dir: string;
  let store: WorkspaceStore;
  let table: ActivityTable;

  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), "owl-activity-"));
    store = new WorkspaceStore(dir);
    table = store.activity;
  });

  afterEach(() => {
    store.close();
    rmSync(dir, { recursive: true, force: true });
  });

  const profile = (
    action: string,
    id: string,
    actor = ANNA,
    name: string | null = null,
  ): ActivityEvent => ({
    actor,
    action,
    target: { type: "profile", id, name },
  });
  const actions = (query = {}) =>
    table.list({ limit: 100, ...query }).map(({ action }) => action);

  it("gives back what happened, newest first, in the cloud's shape", () => {
    table.add(profile("profile.launch", "p1", ANNA, "Shop"));
    table.add(
      {
        actor: BORIS,
        action: "proxy.update",
        target: { type: "proxy", id: "x1" },
        detail: { fields: ["name"] },
      },
      "client",
    );
    expect(table.list({ limit: 10 })).toEqual([
      {
        id: 2,
        at: expect.any(String),
        actor: { userId: "m2", email: "Boris", kind: "member" },
        action: "proxy.update",
        target: { type: "proxy", id: "x1", name: null },
        detail: { fields: ["name"] },
        source: "client",
      },
      {
        id: 1,
        at: expect.any(String),
        actor: { userId: "m1", email: "Anna", kind: "member" },
        action: "profile.launch",
        target: { type: "profile", id: "p1", name: "Shop" },
        detail: null,
        source: "server",
      },
    ]);
  });

  it("narrows by person, kind, action and time, and pages by id", () => {
    const old = new Date(Date.now() - 60_000);
    table.add(profile("profile.launch", "p1"), "server", old);
    table.add(profile("profile.stop", "p1"));
    table.add(profile("profile.launch", "p2", BORIS));
    table.add({
      actor: ANNA,
      action: "group.create",
      target: { type: "group", id: "g1" },
    });

    expect(actions({ actor: "m2" })).toEqual(["profile.launch"]);
    expect(actions({ targetType: "group" })).toEqual(["group.create"]);
    expect(actions({ action: "profile.stop" })).toEqual(["profile.stop"]);
    expect(actions({ action: "profile.*" })).toHaveLength(3);
    expect(
      actions({ since: new Date(Date.now() - 30_000).toISOString() }),
    ).toHaveLength(3);
    expect(actions({ actor: "m1", targetType: "profile" })).toEqual([
      "profile.stop",
      "profile.launch",
    ]);
    expect(table.list({ limit: 2, cursor: 4 }).map(({ id }) => id)).toEqual([
      3, 2,
    ]);
  });

  it("keeps 90 days and no more rows than it may", () => {
    const now = new Date();
    const days = (count: number) =>
      new Date(now.getTime() - count * (ACTIVITY_KEEP_MS / 90));
    table.add(profile("profile.launch", "old"), "server", days(91));
    for (const id of ["a", "b", "c", "d"]) {
      table.add(profile("profile.launch", id), "server", days(89));
    }
    table.prune(now);
    expect(table.list({ limit: 10 }).map(({ target }) => target.id)).toEqual([
      "d",
      "c",
      "b",
      "a",
    ]);
    table.prune(now, 2);
    expect(table.list({ limit: 10 }).map(({ target }) => target.id)).toEqual([
      "d",
      "c",
    ]);
  });

  it("lets nobody push the others' lines out", () => {
    table.add(profile("profile.launch", "quiet", BORIS));
    table.add(profile("member.join", "guest", { ...BORIS, id: "m3" }));
    for (let n = 0; n < 20; n++) {
      table.add(profile("profile.launch", `loud-${n}`));
    }
    table.add(profile("profile.stop", "quiet", BORIS));
    table.prune(new Date(), 10);
    const kept = table.list({ limit: 100 });
    expect(kept).toHaveLength(10);
    expect(
      kept
        .filter(({ actor }) => actor.userId === "m1")
        .map(({ target }) => target.id),
    ).toEqual([19, 18, 17, 16, 15, 14, 13].map((n) => `loud-${n}`));
    table.prune(new Date(), 10);
    expect(table.list({ limit: 100 })).toEqual(kept);
  });

  it("names a profile's earlier lines without renaming those that had one", () => {
    table.add(profile("profile.share", "p1"));
    table.add(profile("profile.launch", "p1", ANNA, "Old name"));
    table.add(profile("profile.launch", "p2"));
    table.nameProfile("p1", "New name");
    expect(table.list({ limit: 10 }).map(({ target }) => target.name)).toEqual([
      null,
      "Old name",
      "New name",
    ]);
    expect(table.lastProfileName("p1")).toBe("Old name");
    expect(table.lastProfileName("p2")).toBeNull();
  });

  it("knows which profiles were opened and never closed", () => {
    table.add(profile("profile.launch", "closed"));
    table.add(profile("profile.stop", "closed"));
    table.add(profile("profile.launch", "freed"));
    table.add(profile("profile.unlock", "freed", BORIS));
    table.add(profile("profile.launch", "open"));
    table.add(profile("profile.rename", "open"));
    table.add(profile("profile.launch_failed", "failed"));
    expect(table.openSessions()).toEqual([
      {
        profileId: "open",
        openedAt: expect.any(String),
        actor: { id: "m1", name: "Anna", kind: "server" },
      },
    ]);
  });
});
