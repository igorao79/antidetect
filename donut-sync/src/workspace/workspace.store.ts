import { createHash, randomBytes, randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { ActivityTable } from "./activity.table.js";

export type MemberRole = "owner" | "member";

export interface Member {
  id: string;
  name: string;
  role: MemberRole;
  createdAt: string;
}

export interface Invite {
  id: string;
  role: MemberRole;
  createdAt: string;
  expiresAt: string;
}

/** A device's hold on a synced profile while its browser runs. */
export interface LeaseRecord {
  token: string;
  deviceId: string;
  deviceName: string | null;
  /** The member who took it; null for the server's own SYNC_TOKEN. */
  account: string | null;
  /** Milliseconds since the epoch. */
  expiresAt: number;
}

/** `full` stands in for the owner, `read` only looks. */
export const API_KEY_SCOPES = ["full", "read"] as const;
export type ApiKeyScope = (typeof API_KEY_SCOPES)[number];

/** A key scripts use for the server's API. The key itself is never stored. */
export interface ApiKey {
  id: string;
  name: string;
  scope: ApiKeyScope;
  createdAt: string;
  lastUsedAt: string | null;
}

/** An API key as it is created: the key exists only in this answer. */
export interface CreatedApiKey extends ApiKey {
  key: string;
}

/** API keys start with this, so a leaked one is easy to recognise. */
export const API_KEY_PREFIX = "owlk_";

/** An invite as it is created: the code exists only in this answer. */
export interface CreatedInvite extends Invite {
  code: string;
}

export const DATABASE_FILE = "owl.db";
export const INVITE_TTL_MS = 7 * 24 * 60 * 60 * 1000;
export const MAX_NAME_LENGTH = 64;

function hash(secret: string): string {
  return createHash("sha256").update(secret).digest("hex");
}

/** How a key is stored. A server from before read-only keys takes every key it
 * finds for a full one, so it must not find this one. */
function keyHash(key: string, scope: ApiKeyScope): string {
  return scope === "read" ? `read:${hash(key)}` : hash(key);
}

function secret(): string {
  return randomBytes(24).toString("base64url");
}

/** What each version of the database adds, in order. Append; never edit one
 * that shipped. The first also adopts databases from before versions. */
const MIGRATIONS = [
  `
  CREATE TABLE IF NOT EXISTS members (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    role TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    revoked_at TEXT
  );
  CREATE TABLE IF NOT EXISTS invites (
    id TEXT PRIMARY KEY,
    code_hash TEXT NOT NULL UNIQUE,
    role TEXT NOT NULL,
    created_by TEXT,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    used_by TEXT,
    revoked_at TEXT
  );
  CREATE TABLE IF NOT EXISTS profile_owners (
    profile_id TEXT PRIMARY KEY,
    member_id TEXT NOT NULL
  );
  CREATE TABLE IF NOT EXISTS leases (
    root TEXT PRIMARY KEY,
    token TEXT NOT NULL,
    device_id TEXT NOT NULL,
    device_name TEXT,
    account TEXT,
    expires_at INTEGER NOT NULL
  );
  CREATE TABLE IF NOT EXISTS api_keys (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    created_by TEXT,
    created_at TEXT NOT NULL,
    last_used_at TEXT,
    revoked_at TEXT
  );
  `,
  `
  CREATE TABLE activity (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    actor_name TEXT NOT NULL,
    actor_kind TEXT NOT NULL,
    action TEXT NOT NULL,
    target_type TEXT NOT NULL,
    target_id TEXT NOT NULL,
    target_name TEXT,
    detail TEXT,
    source TEXT NOT NULL
  );
  CREATE INDEX activity_at ON activity (at);
  CREATE INDEX activity_actor ON activity (actor_id, id);
  CREATE INDEX activity_target_type ON activity (target_type, id);
  CREATE INDEX activity_target ON activity (target_id, id);
  CREATE INDEX activity_action ON activity (action, id);
  ALTER TABLE api_keys ADD COLUMN scope TEXT NOT NULL DEFAULT 'full';
  `,
];

function hasContent(path: string): boolean {
  return existsSync(path) && statSync(path).size > 0;
}

function hasProfiles(directory: string): boolean {
  const profiles = join(directory, "objects", "profiles");
  return existsSync(profiles) && readdirSync(profiles).length > 0;
}

/**
 * Who belongs to this server: members with their personal tokens, the
 * invites that let someone join, which member first shared each profile, the
 * leases devices hold on profiles, the API keys scripts use, and the journal of
 * who did what. Tokens, invite codes and keys are stored only as SHA-256
 * hashes.
 */
export class WorkspaceStore {
  private readonly db: DatabaseSync;
  readonly activity: ActivityTable;

  constructor(
    directory: string,
    { allowNew = false }: { allowNew?: boolean } = {},
  ) {
    mkdirSync(directory, { recursive: true });
    const path = join(directory, DATABASE_FILE);
    if (!allowNew && !hasContent(path) && hasProfiles(directory)) {
      // A new database would let whoever reads the log first own them.
      throw new Error(
        `${path} is missing, but this server holds shared profiles. Restore the database from a backup, or start over with \`node dist/cli new-database\`.`,
      );
    }
    this.db = new DatabaseSync(path);
    this.db.exec("PRAGMA busy_timeout = 5000; PRAGMA journal_mode = WAL;");
    try {
      this.migrate();
    } catch (error) {
      this.db.close();
      throw error;
    }
    this.activity = new ActivityTable(this.db);
  }

  /** The version is read under the write lock: another process, a command of
   * `dist/cli`, may be opening the same database. */
  private migrate(): void {
    this.db.exec("BEGIN IMMEDIATE");
    try {
      const { user_version: version } = this.db
        .prepare("PRAGMA user_version")
        .get() as { user_version: number };
      if (version > MIGRATIONS.length) {
        throw new Error(
          "The members database comes from a newer Owl server. Update this server.",
        );
      }
      for (const migration of MIGRATIONS.slice(version)) {
        this.db.exec(migration);
      }
      this.db.exec(`PRAGMA user_version = ${MIGRATIONS.length}; COMMIT;`);
    } catch (error) {
      this.db.exec("ROLLBACK");
      throw error;
    }
  }

  /** Throws when the database cannot be read. */
  check(): void {
    this.db.prepare("SELECT count(*) FROM members").get();
    this.db.prepare("SELECT count(*) FROM leases").get();
  }

  /** A whole copy of the database, taken while the server runs. */
  copyTo(path: string): void {
    this.db.prepare("VACUUM INTO ?").run(path);
  }

  close(): void {
    this.db.close();
  }

  hasOwner(): boolean {
    const row = this.db
      .prepare(
        "SELECT 1 AS found FROM members WHERE role = 'owner' AND revoked_at IS NULL LIMIT 1",
      )
      .get();
    return Boolean(row);
  }

  /**
   * A fresh invite. An owner invite replaces any earlier unused one, so only
   * the link printed last can claim the server.
   */
  createInvite(role: MemberRole, createdBy: string | null): CreatedInvite {
    const now = new Date();
    if (role === "owner") {
      this.db
        .prepare(
          "UPDATE invites SET revoked_at = ? WHERE role = 'owner' AND used_by IS NULL AND revoked_at IS NULL",
        )
        .run(now.toISOString());
    }
    const code = secret();
    const invite: CreatedInvite = {
      id: randomUUID(),
      role,
      code,
      createdAt: now.toISOString(),
      expiresAt: new Date(now.getTime() + INVITE_TTL_MS).toISOString(),
    };
    this.db
      .prepare(
        "INSERT INTO invites (id, code_hash, role, created_by, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?)",
      )
      .run(
        invite.id,
        hash(code),
        role,
        createdBy,
        invite.createdAt,
        invite.expiresAt,
      );
    return invite;
  }

  /** Whether an owner link given out earlier still works. */
  hasOwnerInvite(): boolean {
    const row = this.db
      .prepare(
        `SELECT 1 AS found FROM invites WHERE role = 'owner' AND used_by IS NULL
         AND revoked_at IS NULL AND expires_at > ? LIMIT 1`,
      )
      .get(new Date().toISOString());
    return Boolean(row);
  }

  /** Invites that can still be used, newest first. Owner invites are not listed. */
  listInvites(): Invite[] {
    return this.db
      .prepare(
        `SELECT id, role, created_at AS createdAt, expires_at AS expiresAt FROM invites
         WHERE used_by IS NULL AND revoked_at IS NULL AND expires_at > ? AND role = 'member'
         ORDER BY created_at DESC`,
      )
      .all(new Date().toISOString()) as unknown as Invite[];
  }

  revokeInvite(id: string): boolean {
    const result = this.db
      .prepare(
        "UPDATE invites SET revoked_at = ? WHERE id = ? AND used_by IS NULL AND revoked_at IS NULL",
      )
      .run(new Date().toISOString(), id);
    return Number(result.changes) > 0;
  }

  /**
   * Turn an invite code into a member and that member's token. Null when the
   * code is unknown, used, revoked or expired, or names an owner the server
   * already has.
   */
  join(code: string, name: string): { member: Member; token: string } | null {
    const now = new Date().toISOString();
    this.db.exec("BEGIN IMMEDIATE");
    try {
      const invite = this.db
        .prepare(
          `SELECT id, role FROM invites WHERE code_hash = ? AND used_by IS NULL
           AND revoked_at IS NULL AND expires_at > ?`,
        )
        .get(hash(code), now) as { id: string; role: MemberRole } | undefined;
      if (!invite || (invite.role === "owner" && this.hasOwner())) {
        this.db.exec("ROLLBACK");
        return null;
      }
      const token = secret();
      const member: Member = {
        id: randomUUID(),
        name,
        role: invite.role,
        createdAt: now,
      };
      this.db
        .prepare(
          "INSERT INTO members (id, name, role, token_hash, created_at) VALUES (?, ?, ?, ?, ?)",
        )
        .run(member.id, member.name, member.role, hash(token), now);
      this.db
        .prepare("UPDATE invites SET used_by = ? WHERE id = ?")
        .run(member.id, invite.id);
      this.db.exec("COMMIT");
      return { member, token };
    } catch (error) {
      this.db.exec("ROLLBACK");
      throw error;
    }
  }

  /** The member a token belongs to, unless the member was removed. */
  memberByToken(token: string): Member | null {
    const row = this.db
      .prepare(
        "SELECT id, name, role, created_at AS createdAt FROM members WHERE token_hash = ? AND revoked_at IS NULL",
      )
      .get(hash(token));
    return (row as unknown as Member | undefined) ?? null;
  }

  isMember(id: string): boolean {
    return Boolean(
      this.db
        .prepare("SELECT 1 FROM members WHERE id = ? AND revoked_at IS NULL")
        .get(id),
    );
  }

  listMembers(): Member[] {
    return this.db
      .prepare(
        `SELECT id, name, role, created_at AS createdAt FROM members WHERE revoked_at IS NULL
         ORDER BY CASE role WHEN 'owner' THEN 0 ELSE 1 END, created_at`,
      )
      .all() as unknown as Member[];
  }

  /** A member's name, also after they were removed. */
  memberName(id: string): string | null {
    const row = this.db
      .prepare("SELECT name FROM members WHERE id = ?")
      .get(id) as { name: string } | undefined;
    return row?.name ?? null;
  }

  /** Remove a member. The owner cannot be removed. */
  removeMember(id: string): "removed" | "not_found" | "owner" {
    const row = this.db
      .prepare("SELECT role FROM members WHERE id = ? AND revoked_at IS NULL")
      .get(id) as { role: MemberRole } | undefined;
    if (!row) return "not_found";
    if (row.role === "owner") return "owner";
    this.db
      .prepare("UPDATE members SET revoked_at = ? WHERE id = ?")
      .run(new Date().toISOString(), id);
    this.db.prepare("DELETE FROM leases WHERE account = ?").run(id);
    return "removed";
  }

  lease(root: string): LeaseRecord | null {
    const row = this.db
      .prepare(
        `SELECT token, device_id AS deviceId, device_name AS deviceName,
                account, expires_at AS expiresAt
         FROM leases WHERE root = ?`,
      )
      .get(root);
    return (row as unknown as LeaseRecord | undefined) ?? null;
  }

  saveLease(root: string, lease: LeaseRecord): void {
    this.db
      .prepare(
        `INSERT OR REPLACE INTO leases
         (root, token, device_id, device_name, account, expires_at)
         VALUES (?, ?, ?, ?, ?, ?)`,
      )
      .run(
        root,
        lease.token,
        lease.deviceId,
        lease.deviceName,
        lease.account,
        lease.expiresAt,
      );
  }

  deleteLease(root: string): void {
    this.db.prepare("DELETE FROM leases WHERE root = ?").run(root);
  }

  createApiKey(
    name: string,
    createdBy: string | null,
    scope: ApiKeyScope = "full",
  ): CreatedApiKey {
    const key = `${API_KEY_PREFIX}${secret()}`;
    const created: CreatedApiKey = {
      id: randomUUID(),
      name,
      scope,
      key,
      createdAt: new Date().toISOString(),
      lastUsedAt: null,
    };
    this.db
      .prepare(
        "INSERT INTO api_keys (id, name, scope, key_hash, created_by, created_at) VALUES (?, ?, ?, ?, ?, ?)",
      )
      .run(
        created.id,
        name,
        scope,
        keyHash(key, scope),
        createdBy,
        created.createdAt,
      );
    return created;
  }

  listApiKeys(): ApiKey[] {
    return this.db
      .prepare(
        `SELECT id, name, scope, created_at AS createdAt, last_used_at AS lastUsedAt FROM api_keys
         WHERE revoked_at IS NULL ORDER BY created_at`,
      )
      .all() as unknown as ApiKey[];
  }

  /** Revoke a key, and the invites it made that nobody used yet. */
  revokeApiKey(id: string): boolean {
    const now = new Date().toISOString();
    const result = this.db
      .prepare(
        "UPDATE api_keys SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
      )
      .run(now, id);
    this.db
      .prepare(
        "UPDATE invites SET revoked_at = ? WHERE created_by = ? AND used_by IS NULL AND revoked_at IS NULL",
      )
      .run(now, `api:${id}`);
    return Number(result.changes) > 0;
  }

  /** The key a request carries, recording that it was used. */
  apiKeyByToken(token: string): ApiKey | null {
    if (!token.startsWith(API_KEY_PREFIX)) return null;
    const row = this.db
      .prepare(
        "SELECT id, name, scope, created_at AS createdAt, last_used_at AS lastUsedAt FROM api_keys WHERE key_hash IN (?, ?) AND revoked_at IS NULL",
      )
      .get(keyHash(token, "full"), keyHash(token, "read")) as unknown as
      | ApiKey
      | undefined;
    if (!row) return null;
    this.db
      .prepare("UPDATE api_keys SET last_used_at = ? WHERE id = ?")
      .run(new Date().toISOString(), row.id);
    return row;
  }

  /** Remember who first put a profile on the server: true the first time,
   * later uploads change nothing. */
  recordProfileOwner(profileId: string, memberId: string): boolean {
    const result = this.db
      .prepare(
        "INSERT OR IGNORE INTO profile_owners (profile_id, member_id) VALUES (?, ?)",
      )
      .run(profileId, memberId);
    return Number(result.changes) > 0;
  }

  profileOwner(profileId: string): string | null {
    const row = this.db
      .prepare("SELECT member_id FROM profile_owners WHERE profile_id = ?")
      .get(profileId) as { member_id: string } | undefined;
    return row?.member_id ?? null;
  }

  forgetProfileOwner(profileId: string): void {
    this.db
      .prepare("DELETE FROM profile_owners WHERE profile_id = ?")
      .run(profileId);
  }
}
