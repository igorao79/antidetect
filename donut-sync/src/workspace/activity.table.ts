import type { DatabaseSync, SQLInputValue } from "node:sqlite";

/** Who did it: a person, a script with an API key, or nobody: the server
 * noticed something about that person's session, or their app acted by itself. */
export type ActorKind = "member" | "api" | "server";

export interface Actor {
  id: string;
  name: string;
  kind: ActorKind;
}

export interface ActivityEvent {
  actor: Actor;
  /** `<kind>.<verb>`, as in the app's `team-activity.ts`. */
  action: string;
  target: { type: string; id: string; name?: string | null };
  detail?: Record<string, unknown> | null;
}

/** One line of the journal, in the shape the app reads from Donut's cloud. */
export interface ActivityItem {
  id: number;
  at: string;
  /** `email` is the cloud's field for whom to show; here it is the name. */
  actor: { userId: string; email: string; kind: ActorKind };
  action: string;
  target: { type: string; id: string; name: string | null };
  detail: Record<string, unknown> | null;
  source: "server" | "client";
}

export interface ActivityQuery {
  /** Only entries older than this id. */
  cursor?: number;
  limit: number;
  actor?: string;
  targetType?: string;
  /** An action, or every action of a kind (`profile.*`). */
  action?: string;
  /** The oldest time to include, as `Date.toISOString` writes it. */
  since?: string;
}

/** A profile the journal says is open. */
export interface OpenSession {
  profileId: string;
  actor: Actor;
  openedAt: string;
}

export const ACTIVITY_KEEP_MS = 90 * 24 * 60 * 60 * 1000;
export const ACTIVITY_KEEP_ROWS = 100_000;

/** The actions that say whether a profile is open. */
const SESSION_ACTIONS =
  "'profile.launch', 'profile.launch_failed', 'profile.stop', 'profile.unlock'";

interface Row {
  id: number;
  at: string;
  actorId: string;
  actorName: string;
  actorKind: ActorKind;
  action: string;
  targetType: string;
  targetId: string;
  targetName: string | null;
  detail: string | null;
  source: "server" | "client";
}

const COLUMNS = `id, at, actor_id AS actorId, actor_name AS actorName,
  actor_kind AS actorKind, action, target_type AS targetType,
  target_id AS targetId, target_name AS targetName, detail, source`;

function itemOf(row: Row): ActivityItem {
  return {
    id: row.id,
    at: row.at,
    actor: { userId: row.actorId, email: row.actorName, kind: row.actorKind },
    action: row.action,
    target: { type: row.targetType, id: row.targetId, name: row.targetName },
    detail: row.detail
      ? (JSON.parse(row.detail) as Record<string, unknown>)
      : null,
    source: row.source,
  };
}

/** The most rows each may keep so that all of them fit into `total`. */
function rowsEach(counts: number[], total: number): number {
  const ascending = [...counts].sort((a, b) => a - b);
  let left = total;
  for (const [index, count] of ascending.entries()) {
    const share = Math.floor(left / (ascending.length - index));
    if (count > share) return share;
    left -= count;
  }
  return Number.POSITIVE_INFINITY;
}

/**
 * The team's journal: who did what, newest last. Names are kept as they were
 * when it happened, so a line still reads after a rename or a removal.
 */
export class ActivityTable {
  constructor(private readonly db: DatabaseSync) {}

  add(
    { actor, action, target, detail }: ActivityEvent,
    source: "server" | "client" = "server",
    at = new Date(),
  ): void {
    this.db
      .prepare(
        `INSERT INTO activity (at, actor_id, actor_name, actor_kind, action,
           target_type, target_id, target_name, detail, source)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .run(
        at.toISOString(),
        actor.id,
        actor.name,
        actor.kind,
        action,
        target.type,
        target.id,
        target.name || null,
        detail ? JSON.stringify(detail) : null,
        source,
      );
  }

  /** Newest first. */
  list(query: ActivityQuery): ActivityItem[] {
    const filters: Array<[string, SQLInputValue | undefined]> = [
      ["id < ?", query.cursor],
      ["actor_id = ?", query.actor],
      ["target_type = ?", query.targetType],
      ["action GLOB ?", query.action],
      ["at >= ?", query.since],
    ];
    const used = filters.filter(
      (filter): filter is [string, SQLInputValue] => filter[1] !== undefined,
    );
    const where = used.length
      ? `WHERE ${used.map(([condition]) => condition).join(" AND ")}`
      : "";
    const rows = this.db
      .prepare(
        `SELECT ${COLUMNS} FROM activity ${where} ORDER BY id DESC LIMIT ?`,
      )
      .all(...used.map(([, value]) => value), query.limit);
    return (rows as unknown as Row[]).map(itemOf);
  }

  /** The name the journal last had for a profile. */
  lastProfileName(profileId: string): string | null {
    const row = this.db
      .prepare(
        `SELECT target_name AS name FROM activity
         WHERE target_id = ? AND target_type = 'profile' AND target_name IS NOT NULL
         ORDER BY id DESC LIMIT 1`,
      )
      .get(profileId) as { name: string } | undefined;
    return row?.name ?? null;
  }

  /** Give a profile's lines that were written before its name was known one. */
  nameProfile(profileId: string, name: string): void {
    this.db
      .prepare(
        `UPDATE activity SET target_name = ?
         WHERE target_id = ? AND target_type = 'profile' AND target_name IS NULL`,
      )
      .run(name, profileId);
  }

  /** The latest line saying `actorId` did `action` to a profile since `since`. */
  recent(
    action: string,
    profileId: string,
    actorId: string,
    since: Date,
  ): number | null {
    const row = this.db
      .prepare(
        `SELECT id FROM activity
         WHERE target_id = ? AND target_type = 'profile' AND actor_id = ?
           AND action = ? AND at >= ?
         ORDER BY id DESC LIMIT 1`,
      )
      .get(profileId, actorId, action, since.toISOString()) as
      | { id: number }
      | undefined;
    return row?.id ?? null;
  }

  changeAction(id: number, action: string): void {
    this.db
      .prepare("UPDATE activity SET action = ? WHERE id = ?")
      .run(action, id);
  }

  /** The latest line about a profile being open or closed, written before
   * the line `before` when that is given. */
  lastSession(
    profileId: string,
    before = Number.MAX_SAFE_INTEGER,
  ): ActivityItem | null {
    const row = this.db
      .prepare(
        `SELECT ${COLUMNS} FROM activity
         WHERE target_id = ? AND target_type = 'profile' AND id < ?
           AND action IN (${SESSION_ACTIONS})
         ORDER BY id DESC LIMIT 1`,
      )
      .get(profileId, before) as unknown as Row | undefined;
    return row ? itemOf(row) : null;
  }

  remove(id: number): void {
    this.db.prepare("DELETE FROM activity WHERE id = ?").run(id);
  }

  /** Write a removed line again, with the time it had. */
  putBack({ actor, action, target, detail, source, at }: ActivityItem): void {
    const { userId: id, email: name, kind } = actor;
    this.add(
      { actor: { id, name, kind }, action, target, detail },
      source,
      new Date(at),
    );
  }

  /** The profiles opened and never closed, as far as the journal knows. */
  openSessions(): OpenSession[] {
    const rows = this.db
      .prepare(
        `SELECT target_id AS profileId, actor_id AS actorId,
                actor_name AS actorName, at AS openedAt
         FROM activity AS opened
         WHERE action = 'profile.launch' AND NOT EXISTS (
           SELECT 1 FROM activity AS later
           WHERE later.target_id = opened.target_id AND later.id > opened.id
             AND later.action IN (${SESSION_ACTIONS})
         )`,
      )
      .all() as unknown as Array<{
      profileId: string;
      actorId: string;
      actorName: string;
      openedAt: string;
    }>;
    return rows.map(({ profileId, actorId, actorName, openedAt }) => ({
      profileId,
      openedAt,
      actor: { id: actorId, name: actorName, kind: "server" },
    }));
  }

  /**
   * Drop what is older than 90 days. Above the row limit, whoever wrote most
   * loses their oldest lines first, so nobody pushes the others' out.
   */
  prune(now = new Date(), keepRows = ACTIVITY_KEEP_ROWS): void {
    this.db
      .prepare("DELETE FROM activity WHERE at < ?")
      .run(new Date(now.getTime() - ACTIVITY_KEEP_MS).toISOString());
    const actors = this.db
      .prepare(
        "SELECT actor_id AS id, count(*) AS rows FROM activity GROUP BY actor_id",
      )
      .all() as unknown as Array<{ id: string; rows: number }>;
    const share = rowsEach(
      actors.map(({ rows }) => rows),
      keepRows,
    );
    const dropOldest = this.db.prepare(
      `DELETE FROM activity WHERE actor_id = ?1 AND id <= (
         SELECT id FROM activity WHERE actor_id = ?1
         ORDER BY id DESC LIMIT 1 OFFSET ?2
       )`,
    );
    for (const { id, rows } of actors) {
      if (rows > share) dropOldest.run(id, share);
    }
  }
}
