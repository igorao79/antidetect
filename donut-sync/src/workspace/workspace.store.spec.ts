import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { WorkspaceService } from "./workspace.service.js";
import { API_KEY_PREFIX, WorkspaceStore } from "./workspace.store.js";

describe("WorkspaceStore", () => {
  let dir: string;
  let store: WorkspaceStore;

  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), "owl-store-"));
    store = new WorkspaceStore(dir);
  });

  afterEach(() => {
    store.close();
    rmSync(dir, { recursive: true, force: true });
  });

  it("makes the first owner from the owner invite, once", () => {
    expect(store.hasOwner()).toBe(false);
    const invite = store.createInvite("owner", null);
    const joined = store.join(invite.code, "Ivan");
    expect(joined?.member).toMatchObject({ name: "Ivan", role: "owner" });
    expect(store.hasOwner()).toBe(true);
    expect(store.join(invite.code, "Someone")).toBeNull();
    // A second owner invite cannot make a second owner.
    const late = store.createInvite("owner", null);
    expect(store.join(late.code, "Mallory")).toBeNull();
  });

  it("keeps the owner link given out when the server starts again", () => {
    process.env.DATA_DIR = dir;
    const service = new WorkspaceService();
    try {
      const { code } = store.createInvite("owner", null);
      service.onModuleInit();
      expect(store.join(code, "Ivan")?.member.role).toBe("owner");
    } finally {
      service.onModuleDestroy();
      delete process.env.DATA_DIR;
    }
  });

  it("only the newest owner invite is valid", () => {
    const first = store.createInvite("owner", null);
    const second = store.createInvite("owner", null);
    expect(store.join(first.code, "Old link")).toBeNull();
    expect(store.join(second.code, "Ivan")?.member.role).toBe("owner");
  });

  it("knows a member by token until the member is removed", () => {
    const owner = store.join(store.createInvite("owner", null).code, "Ivan");
    const invite = store.createInvite("member", owner?.member.id ?? null);
    const member = store.join(invite.code, "Olga");
    expect(member).not.toBeNull();
    if (!member) return;
    expect(store.memberByToken(member.token)?.name).toBe("Olga");
    expect(store.memberByToken("not-a-token")).toBeNull();
    expect(store.listMembers().map((m) => m.name)).toEqual(["Ivan", "Olga"]);

    expect(store.removeMember(member.member.id)).toBe("removed");
    expect(store.memberByToken(member.token)).toBeNull();
    expect(store.removeMember(member.member.id)).toBe("not_found");
    expect(store.removeMember(owner?.member.id ?? "")).toBe("owner");
  });

  it("lists open member invites and revokes them", () => {
    const invite = store.createInvite("member", null);
    expect(store.listInvites().map((i) => i.id)).toEqual([invite.id]);
    expect(store.revokeInvite(invite.id)).toBe(true);
    expect(store.listInvites()).toEqual([]);
    expect(store.join(invite.code, "Late")).toBeNull();
  });

  it("keeps the first uploader of a profile as its sharer", () => {
    store.recordProfileOwner("p1", "m1");
    store.recordProfileOwner("p1", "m2");
    expect(store.profileOwner("p1")).toBe("m1");
    expect(store.profileOwner("p2")).toBeNull();
  });

  it("stores neither tokens nor codes in the clear", () => {
    const invite = store.createInvite("owner", null);
    const joined = store.join(invite.code, "Ivan");
    store.close();
    const { DatabaseSync } = require("node:sqlite");
    const db = new DatabaseSync(join(dir, "owl.db"));
    const dump = JSON.stringify([
      db.prepare("SELECT * FROM members").all(),
      db.prepare("SELECT * FROM invites").all(),
    ]);
    db.close();
    expect(dump).not.toContain(invite.code);
    expect(dump).not.toContain(joined?.token);
    store = new WorkspaceStore(dir);
  });

  it("knows an API key until it is revoked, and keeps only its hash", () => {
    const created = store.createApiKey("CRM sync", "m1");
    expect(created.key.startsWith(API_KEY_PREFIX)).toBe(true);
    expect(store.apiKeyByToken(created.key)).toMatchObject({
      id: created.id,
      name: "CRM sync",
      scope: "full",
    });
    expect(store.listApiKeys()).toEqual([
      expect.objectContaining({
        id: created.id,
        lastUsedAt: expect.any(String),
      }),
    ]);
    // A member token or a made-up key is not an API key.
    expect(store.apiKeyByToken("owlk_made-up")).toBeNull();
    expect(
      store.apiKeyByToken(created.key.slice(API_KEY_PREFIX.length)),
    ).toBeNull();

    const { DatabaseSync } = require("node:sqlite");
    const db = new DatabaseSync(join(dir, "owl.db"));
    const dump = JSON.stringify(db.prepare("SELECT * FROM api_keys").all());
    db.close();
    expect(dump).not.toContain(created.key);

    expect(store.revokeApiKey(created.id)).toBe(true);
    expect(store.revokeApiKey(created.id)).toBe(false);
    expect(store.apiKeyByToken(created.key)).toBeNull();
    expect(store.listApiKeys()).toEqual([]);
  });

  it("remembers which keys only read", () => {
    const created = store.createApiKey("Report", "m1", "read");
    expect(created.scope).toBe("read");
    expect(store.apiKeyByToken(created.key)?.scope).toBe("read");
    expect(store.listApiKeys().map((key) => key.scope)).toEqual(["read"]);
  });

  it("says whether a profile is on the server for the first time", () => {
    expect(store.recordProfileOwner("p1", "m1")).toBe(true);
    expect(store.recordProfileOwner("p1", "m2")).toBe(false);
    store.forgetProfileOwner("p1");
    expect(store.recordProfileOwner("p1", "m2")).toBe(true);
  });

  it("still names a member who was removed", () => {
    const joined = store.join(store.createInvite("member", null).code, "Olga");
    store.removeMember(joined?.member.id ?? "");
    expect(store.memberName(joined?.member.id ?? "")).toBe("Olga");
    expect(store.memberName("nobody")).toBeNull();
  });

  describe("opening the database", () => {
    const { DatabaseSync } = require("node:sqlite");
    const versionOf = (path: string) => {
      const db = new DatabaseSync(path);
      const { user_version } = db.prepare("PRAGMA user_version").get();
      db.close();
      return user_version;
    };
    /** Makes the closed database one of version `version`, 0 or 1. */
    const takeBackTo = (version: number) => {
      const db = new DatabaseSync(join(dir, "owl.db"));
      db.exec(
        `DROP TABLE activity; ALTER TABLE api_keys DROP COLUMN scope; PRAGMA user_version = ${version}`,
      );
      db.close();
    };

    it("adopts one from before versions, with its members", () => {
      const path = join(dir, "owl.db");
      store.join(store.createInvite("owner", null).code, "Ivan");
      store.close();
      takeBackTo(0);
      store = new WorkspaceStore(dir);
      expect(store.listMembers()).toHaveLength(1);
      expect(versionOf(path)).toBe(2);
    });

    it("adds the journal to a server from before it, keys keeping their rights", () => {
      const path = join(dir, "owl.db");
      const { key } = store.createApiKey("CRM", "m1");
      store.close();
      takeBackTo(1);
      store = new WorkspaceStore(dir);
      expect(store.apiKeyByToken(key)?.scope).toBe("full");
      expect(store.activity.list({ limit: 10 })).toEqual([]);
      expect(versionOf(path)).toBe(2);
    });

    it("shares the update with another process opening it", () => {
      store.close();
      takeBackTo(1);
      const run = DatabaseSync.prototype.exec;
      const exec = jest
        .spyOn(DatabaseSync.prototype, "exec")
        .mockImplementation(function (this: unknown, sql: unknown) {
          if (String(sql).startsWith("BEGIN")) {
            // The other one gets there first.
            exec.mockRestore();
            new WorkspaceStore(dir).close();
          }
          return run.call(this, sql);
        });
      store = new WorkspaceStore(dir);
      expect(store.activity.list({ limit: 10 })).toEqual([]);
      expect(versionOf(join(dir, "owl.db"))).toBe(2);
    });

    it("hides read-only keys from the server it had before", () => {
      const old = store.createApiKey("From before", "m1");
      store.close();
      takeBackTo(1);
      store = new WorkspaceStore(dir);
      const full = store.createApiKey("CRM", "m1");
      const limited = store.createApiKey("Report", "m1", "read");
      const db = new DatabaseSync(join(dir, "owl.db"));
      // How Owl 0.34.7 looks a key up. Whatever it finds has full access.
      const found = (key: string) =>
        db
          .prepare(
            "SELECT id, name, created_at AS createdAt, last_used_at AS lastUsedAt FROM api_keys WHERE key_hash = ? AND revoked_at IS NULL",
          )
          .get(createHash("sha256").update(key).digest("hex"))?.id;
      const known = [old, full, limited].map(({ key }) => found(key));
      db.close();
      expect(known).toEqual([old.id, full.id, undefined]);
    });

    it("refuses one from a newer server", () => {
      store.close();
      const db = new DatabaseSync(join(dir, "owl.db"));
      db.exec("PRAGMA user_version = 99");
      db.close();
      expect(() => new WorkspaceStore(dir)).toThrow("newer Owl server");
      rmSync(join(dir, "owl.db"));
      store = new WorkspaceStore(dir);
    });

    it("never starts empty beside profiles that are there, unless told to", () => {
      store.close();
      for (const suffix of ["", "-wal", "-shm"]) {
        rmSync(join(dir, `owl.db${suffix}`), { force: true });
      }
      mkdirSync(join(dir, "objects", "profiles", "p1"), { recursive: true });
      expect(() => new WorkspaceStore(dir)).toThrow("new-database");
      store = new WorkspaceStore(dir, { allowNew: true });
      expect(store.hasOwner()).toBe(false);
    });
  });
});
