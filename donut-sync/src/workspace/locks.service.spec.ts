import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { SyncService } from "../sync/sync.service.js";
import { ActivityService, MAX_OPENED_PER_HOUR } from "./activity.service.js";
import { LOCK_TTL_MS, LocksService } from "./locks.service.js";
import type { WorkspaceService } from "./workspace.service.js";
import { WorkspaceStore } from "./workspace.store.js";

describe("LocksService", () => {
  const announced: string[] = [];
  const sync = {
    emitChange: (event: { key?: string }) => announced.push(event.key ?? ""),
  } as unknown as SyncService;
  let dir: string;
  let store: WorkspaceStore;
  let activity: ActivityService;
  const newLocks = () => new LocksService(sync, activity);
  /** The journal, oldest first: who, what, which profile, and the detail. */
  const journal = () =>
    store.activity
      .list({ limit: 200 })
      .reverse()
      .map(({ actor, action, target, detail }) => [
        `${actor.email}/${actor.kind}`,
        action,
        target.id,
        ...(detail ? [detail] : []),
      ]);
  const ivan = { id: "m1", name: "Ivan" };
  const olga = { id: "m2", name: "Olga" };

  beforeEach(() => {
    announced.length = 0;
    dir = mkdtempSync(join(tmpdir(), "owl-locks-"));
    store = new WorkspaceStore(dir);
    activity = new ActivityService({ store } as unknown as WorkspaceService);
    for (const id of ["p1", "again", "gone", "taken"]) {
      store.recordProfileOwner(id, "m1");
    }
    jest.useFakeTimers();
  });

  afterEach(() => {
    jest.useRealTimers();
    store.close();
    rmSync(dir, { recursive: true, force: true });
  });

  it("gives a profile to one member at a time", () => {
    const locks = newLocks();
    expect(locks.acquire("p1", "m1", "Ivan")).toEqual({ success: true });
    expect(locks.acquire("p1", "m2", "Olga")).toEqual({
      success: false,
      lockedBy: "m1",
      lockedByEmail: "Ivan",
    });
    // The holder taking it again only renews it.
    expect(locks.acquire("p1", "m1", "Ivan")).toEqual({ success: true });
    expect(announced).toEqual(["profile-locks/p1"]);
  });

  it("is renewed and released only by its holder", () => {
    const locks = newLocks();
    locks.acquire("p1", "m1", "Ivan");
    expect(locks.heartbeat("p1", "m2")).toBe(false);
    expect(locks.heartbeat("p1", "m1")).toBe(true);
    expect(locks.release("p1", "m2")).toBe(false);
    expect(locks.release("p1", "m1")).toBe(true);
    expect(locks.list()).toEqual([]);
  });

  it("lapses when its app stops renewing it", () => {
    const locks = newLocks();
    locks.acquire("p1", "m1", "Ivan");
    jest.advanceTimersByTime(LOCK_TTL_MS + 1);
    expect(locks.list()).toEqual([]);
    expect(locks.acquire("p1", "m2", "Olga")).toEqual({ success: true });
  });

  it("drops what a removed member held", () => {
    const locks = newLocks();
    locks.acquire("p1", "m1", "Ivan");
    locks.acquire("p2", "m2", "Olga");
    locks.releaseAllOf("m1");
    expect(locks.list().map((lock) => lock.profileId)).toEqual(["p2"]);
  });

  it("lets the owner or the holder force a lock free, nobody else", () => {
    const locks = newLocks();
    locks.acquire("p1", "m1", "Ivan");
    expect(locks.forceRelease("p1", olga, false)).toBe(false);
    expect(locks.list()).toHaveLength(1);
    expect(locks.forceRelease("p1", olga, true)).toBe(true);
    expect(locks.list()).toEqual([]);
    expect(announced).toEqual(["profile-locks/p1", "profile-locks/p1"]);

    locks.acquire("p1", "m1", "Ivan");
    expect(locks.forceRelease("p1", ivan, false)).toBe(true);
    expect(locks.forceRelease("p1", ivan, true)).toBeNull();
  });

  describe("in the journal", () => {
    it("says who opened a profile and for how long, renewals left out", () => {
      const locks = newLocks();
      locks.acquire("p1", "m1", "Ivan");
      jest.advanceTimersByTime(60_000);
      locks.heartbeat("p1", "m1");
      locks.acquire("p1", "m1", "Ivan");
      locks.acquire("p1", "m2", "Olga");
      jest.advanceTimersByTime(30_000);
      locks.release("p1", "m1");
      expect(journal()).toEqual([
        ["Ivan/member", "profile.launch", "p1"],
        ["Ivan/member", "profile.stop", "p1", { seconds: 90 }],
      ]);
    });

    it("leaves out profiles the server does not have, which lock all the same", () => {
      const locks = newLocks();
      expect(locks.acquire("made-up", "m1", "Ivan")).toEqual({ success: true });
      expect(locks.acquire("made-up", "m2", "Olga").success).toBe(false);
      expect(locks.release("made-up", "m1")).toBe(true);
      locks.acquire("made-up", "m1", "Ivan", "edit");
      locks.forceRelease("made-up", olga, true);
      expect(journal()).toEqual([]);
    });

    it("takes one member's openings again and again for one session", () => {
      const locks = newLocks();
      for (let turn = 0; turn < 5; turn++) {
        locks.acquire("p1", "m1", "Ivan");
        jest.advanceTimersByTime(10_000);
        locks.release("p1", "m1");
        jest.advanceTimersByTime(50_000);
      }
      expect(journal()).toEqual([
        ["Ivan/member", "profile.launch", "p1"],
        ["Ivan/member", "profile.stop", "p1", { seconds: 250 }],
      ]);

      jest.advanceTimersByTime(10_000);
      locks.acquire("p1", "m1", "Ivan");
      locks.release("p1", "m1");
      locks.acquire("p1", "m2", "Olga");
      locks.release("p1", "m2");
      locks.acquire("p1", "m1", "Ivan");
      expect(journal().slice(2)).toEqual([
        ["Ivan/member", "profile.launch", "p1"],
        ["Ivan/member", "profile.stop", "p1", { seconds: 0 }],
        ["Olga/member", "profile.launch", "p1"],
        ["Olga/member", "profile.stop", "p1", { seconds: 0 }],
        ["Ivan/member", "profile.launch", "p1"],
      ]);
    });

    it("notes so many openings of one member an hour, and locks the rest", () => {
      const warn = jest
        .spyOn(
          (activity as unknown as { logger: { warn: () => void } }).logger,
          "warn",
        )
        .mockImplementation(() => {});
      const locks = newLocks();
      for (let n = 0; n < MAX_OPENED_PER_HOUR + 5; n++) {
        store.recordProfileOwner(`bulk-${n}`, "m1");
        expect(locks.acquire(`bulk-${n}`, "m1", "Ivan").success).toBe(true);
      }
      locks.acquire("p1", "m2", "Olga");
      const opened = (actor: string) =>
        store.activity.list({ limit: 5_000, actor }).length;
      expect([opened("m1"), opened("m2")]).toEqual([MAX_OPENED_PER_HOUR, 1]);
      expect(warn).toHaveBeenCalledTimes(1);
      // The end of an opening that was left out is left out too.
      locks.release(`bulk-${MAX_OPENED_PER_HOUR}`, "m1");
      expect(opened("m1")).toBe(MAX_OPENED_PER_HOUR);

      jest.advanceTimersByTime(60 * 60 * 1000);
      locks.acquire("again", "m1", "Ivan");
      expect(journal().at(-1)).toEqual([
        "Ivan/member",
        "profile.launch",
        "again",
      ]);
    });

    it("counts a lapsed session up to the last sign of its app", () => {
      const locks = newLocks();
      locks.onModuleInit();
      locks.acquire("p1", "m1", "Ivan");
      jest.advanceTimersByTime(60_000);
      locks.heartbeat("p1", "m1");
      // Noticed without anybody asking for the locks.
      jest.advanceTimersByTime(LOCK_TTL_MS + 60_000);
      expect(journal().slice(1)).toEqual([
        ["Ivan/server", "profile.stop", "p1", { ended: "lapsed", seconds: 60 }],
      ]);
      locks.onModuleDestroy();
    });

    it("names whose lock the owner took off", () => {
      const locks = newLocks();
      locks.acquire("p1", "m1", "Ivan");
      jest.advanceTimersByTime(5_000);
      locks.forceRelease("p1", olga, true);
      locks.acquire("p1", "m1", "Ivan");
      locks.forceRelease("p1", ivan, false);
      expect(journal().slice(1)).toEqual([
        ["Olga/member", "profile.unlock", "p1", { holder: "Ivan", seconds: 5 }],
        ["Ivan/member", "profile.launch", "p1"],
        ["Ivan/member", "profile.stop", "p1", { seconds: 0 }],
      ]);
    });

    it("ends what a removed member had open", () => {
      const locks = newLocks();
      locks.acquire("p1", "m1", "Ivan");
      locks.releaseAllOf("m1");
      expect(journal().slice(1)).toEqual([
        ["Ivan/server", "profile.stop", "p1", { ended: "removed", seconds: 0 }],
      ]);
    });

    it("tells an opening from a browser that did not start", () => {
      const locks = newLocks();
      const fail = () => {
        locks.acquire("p1", "m1", "Ivan");
        jest.advanceTimersByTime(5_000);
        locks.release("p1", "m1", false);
      };
      fail();
      fail();
      expect(journal()).toEqual([
        ["Ivan/member", "profile.launch_failed", "p1"],
      ]);

      locks.acquire("p1", "m1", "Ivan");
      jest.advanceTimersByTime(90_000);
      locks.release("p1", "m1");
      const opened = [
        ["Ivan/member", "profile.launch_failed", "p1"],
        ["Ivan/member", "profile.launch", "p1"],
        ["Ivan/member", "profile.stop", "p1", { seconds: 90 }],
      ];
      expect(journal()).toEqual(opened);
      // The session before a failed try stays as it was.
      fail();
      expect(journal()).toEqual([
        ...opened,
        ["Ivan/member", "profile.launch_failed", "p1"],
      ]);
    });

    it("does not call an import into a stopped profile an opening", () => {
      const locks = newLocks();
      for (let turn = 0; turn < 3; turn++) {
        locks.acquire("p1", "m1", "Ivan", "edit");
        locks.release("p1", "m1");
      }
      expect(journal()).toEqual([["Ivan/member", "profile.edit_data", "p1"]]);
    });

    it("leaves an earlier version brought back to the restore itself", () => {
      const locks = newLocks();
      locks.acquire("p1", "m1", "Ivan", "restore");
      expect(locks.acquire("p1", "m2", "Olga")).toMatchObject({
        success: false,
      });
      locks.release("p1", "m1");
      expect(journal()).toEqual([]);
      // A launch pressed while it still holds the lock is one.
      locks.acquire("p1", "m1", "Ivan", "restore");
      locks.acquire("p1", "m1", "Ivan");
      expect(journal()).toEqual([["Ivan/member", "profile.launch", "p1"]]);
    });

    it("notes a launch by the member whose import still holds the lock", () => {
      const locks = newLocks();
      locks.acquire("p1", "m1", "Ivan", "edit");
      jest.advanceTimersByTime(30_000);
      locks.acquire("p1", "m1", "Ivan");
      jest.advanceTimersByTime(20_000);
      // An import into the open profile is no event of its own.
      locks.acquire("p1", "m1", "Ivan", "edit");
      locks.release("p1", "m1");
      expect(journal()).toEqual([
        ["Ivan/member", "profile.edit_data", "p1"],
        ["Ivan/member", "profile.launch", "p1"],
        ["Ivan/member", "profile.stop", "p1", { seconds: 20 }],
      ]);
    });

    it("goes on with the sessions open before a restart", () => {
      const before = newLocks();
      for (const id of ["again", "gone", "taken"]) {
        before.acquire(id, "m1", "Ivan");
      }
      jest.advanceTimersByTime(600_000);
      const locks = newLocks();
      locks.onModuleInit();

      locks.acquire("again", "m1", "Ivan");
      locks.release("again", "m1");
      locks.acquire("taken", "m2", "Olga");
      locks.release("taken", "m2");
      expect(journal().slice(3)).toEqual([
        ["Ivan/member", "profile.stop", "again", { seconds: 600 }],
        ["Ivan/server", "profile.stop", "taken", { ended: "lapsed" }],
        ["Olga/member", "profile.launch", "taken"],
        ["Olga/member", "profile.stop", "taken", { seconds: 0 }],
      ]);

      jest.advanceTimersByTime(LOCK_TTL_MS);
      expect(journal().slice(7)).toEqual([
        ["Ivan/server", "profile.stop", "gone", { ended: "lapsed" }],
      ]);
      locks.onModuleDestroy();
    });
  });
});
