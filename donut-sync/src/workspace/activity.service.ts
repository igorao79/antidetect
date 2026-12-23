import {
  HttpException,
  HttpStatus,
  Injectable,
  Logger,
  type OnModuleDestroy,
  type OnModuleInit,
} from "@nestjs/common";
import type { Request } from "express";
import type { UserContext } from "../auth/user-context.interface.js";
import type { ReportedEvent } from "./activity.requests.js";
import type {
  ActivityEvent,
  ActivityItem,
  ActivityQuery,
  Actor,
  OpenSession,
} from "./activity.table.js";
import { actorOf, userOf } from "./caller.js";
import { HourlyLimit } from "./hourly-limit.js";
import { WorkspaceService } from "./workspace.service.js";

type ProfileNameReader = (profileId: string) => Promise<string | null>;

const HOUR_MS = 60 * 60 * 1000;
/** What one member may report in an hour, and the profiles they share. Above
 * two imports of the longest table an app takes: 1000 profiles, each with its
 * proxy. */
export const MAX_REPORTED_PER_HOUR = 10_000;
/** How many times an hour the journal notes one member taking a profile. */
export const MAX_OPENED_PER_HOUR = 2000;
/** A profile closed and opened again within this was open all along. */
const SAME_SESSION_MS = 60 * 1000;
/** How far apart the server's own line about a removed profile and the app's
 * word that it was deleted may arrive. */
const SAME_REMOVAL_MS = 10 * 60 * 1000;

/** An opening the journal holds. */
export interface Opening {
  openedAt: string;
  /** The closing it took back, when the profile was open a moment before. */
  resumed?: ActivityItem;
}

export interface ActivityPage {
  items: ActivityItem[];
  nextCursor: string | null;
}

function isRecent(
  line: ActivityItem | null,
  action: string,
  member: Actor,
): line is ActivityItem {
  return (
    line?.action === action &&
    line.actor.userId === member.id &&
    Date.now() - Date.parse(line.at) < SAME_SESSION_MS
  );
}

/**
 * The journal of who did what on this server. Writing to it never fails the
 * request it belongs to: whatever goes wrong is one line in the log.
 */
@Injectable()
export class ActivityService implements OnModuleInit, OnModuleDestroy {
  private readonly logger = new Logger("Activity");
  private readonly reported = new HourlyLimit(MAX_REPORTED_PER_HOUR, (id) =>
    this.logger.warn(
      `Journal takes no more edits this hour member=${id} limit=${MAX_REPORTED_PER_HOUR}`,
    ),
  );
  private readonly opened = new HourlyLimit(MAX_OPENED_PER_HOUR, (id) =>
    this.logger.warn(
      `Journal leaves out more openings this hour member=${id} limit=${MAX_OPENED_PER_HOUR}`,
    ),
  );
  private readProfileName: ProfileNameReader = () => Promise.resolve(null);
  private prunedAt = 0;
  private stopped = false;

  constructor(private readonly workspace: WorkspaceService) {}

  onModuleInit(): void {
    this.prune();
  }

  onModuleDestroy(): void {
    this.stopped = true;
  }

  /** Where a profile's current name is read from: its synced record. */
  readNamesWith(reader: ProfileNameReader): void {
    this.readProfileName = reader;
  }

  record(event: ActivityEvent, source: "server" | "client" = "server"): void {
    this.attempt("written", ({ activity }) => activity.add(event, source));
    const { type, id, name } = event.target;
    if (type === "profile" && !name) void this.nameProfile(id);
    this.prune();
  }

  /** A profile came to the server for the first time. */
  shared(ctx: UserContext, profileId: string): void {
    const member = actorOf(ctx);
    if (!this.reported.take(member.id)) return;
    this.recordProfile(member, "profile.share", profileId);
  }

  /**
   * A profile left the server: deleted, or no longer shared. Only its app
   * knows which, and may have said so already. `reading` is its name, asked
   * for before its files went.
   */
  async unshared(
    ctx: UserContext,
    profileId: string,
    reading: Promise<string | null>,
  ): Promise<void> {
    const actor = actorOf(ctx);
    const known = this.attempt("read", ({ activity }) =>
      activity.recent(
        "profile.delete",
        profileId,
        actor.id,
        new Date(Date.now() - SAME_REMOVAL_MS),
      ),
    );
    if (known) return;
    const name =
      (await reading.catch(() => null)) ??
      this.attempt("read", ({ activity }) =>
        activity.lastProfileName(profileId),
      );
    this.record({
      actor,
      action: "profile.unshare",
      target: { type: "profile", id: profileId, name },
    });
    if (name) {
      this.attempt("named", ({ activity }) =>
        activity.nameProfile(profileId, name),
      );
    }
  }

  /** Something a request did with a restore point. */
  restorePoint(
    req: Request,
    action: "profile.point_restore" | "profile.point_delete",
    { profileRoot, id }: { profileRoot?: unknown; id?: unknown },
  ): void {
    const ctx = userOf(req);
    if (ctx.mode !== "self-hosted") return;
    const [, profileId] = String(profileRoot).split("/");
    this.recordProfile(actorOf(ctx), action, profileId, { point: id });
  }

  recordProfile(
    actor: Actor,
    action: string,
    profileId: string,
    detail?: Record<string, unknown>,
  ): void {
    this.record({
      actor,
      action,
      target: { type: "profile", id: profileId },
      detail,
    });
  }

  /**
   * A member opened a profile. Null when the journal leaves it out: the
   * profile is not on this server, or the member opened too many this hour.
   */
  open(member: Actor, profileId: string): Opening | null {
    const resumed = this.resume(member, profileId);
    if (resumed) return resumed;
    if (!this.notes(member, profileId)) return null;
    this.recordProfile(member, "profile.launch", profileId);
    return { openedAt: new Date().toISOString() };
  }

  /** Go on with the session this member ended a moment ago. */
  private resume(member: Actor, profileId: string): Opening | null {
    return this.attempt("written", ({ activity }) => {
      const closing = activity.lastSession(profileId);
      if (!isRecent(closing, "profile.stop", member)) return null;
      const opening = activity.lastSession(profileId, closing.id);
      if (
        opening?.action !== "profile.launch" ||
        opening.actor.userId !== member.id
      ) {
        return null;
      }
      activity.remove(closing.id);
      return { openedAt: opening.at, resumed: closing };
    });
  }

  /** The browser of an opening did not start. Trying again and again is one
   * line. */
  openFailed(member: Actor, profileId: string, { resumed }: Opening): void {
    const repeated = this.attempt("written", ({ activity }) => {
      const opening = activity.lastSession(profileId);
      if (resumed) activity.putBack(resumed);
      else if (opening?.action === "profile.launch") {
        activity.remove(opening.id);
      }
      const before = activity.lastSession(profileId);
      return isRecent(before, "profile.launch_failed", member);
    });
    if (!repeated) {
      this.recordProfile(member, "profile.launch_failed", profileId);
    }
  }

  /** A member's app wrote cookies or site data into a stopped profile. */
  edited(member: Actor, profileId: string): void {
    const repeated = this.attempt("read", ({ activity }) =>
      activity.recent(
        "profile.edit_data",
        profileId,
        member.id,
        new Date(Date.now() - SAME_SESSION_MS),
      ),
    );
    if (repeated || !this.notes(member, profileId)) return;
    this.recordProfile(member, "profile.edit_data", profileId);
  }

  /** Whether one more line about `member` taking the profile goes in. */
  private notes(member: Actor, profileId: string): boolean {
    const sharer = this.attempt("read", (store) =>
      store.profileOwner(profileId),
    );
    return sharer !== null && this.opened.take(member.id);
  }

  /** Edits a member's app tells about. Returns how many were taken. */
  report(ctx: UserContext, events: ReportedEvent[]): number {
    const member = actorOf(ctx);
    if (!this.reported.take(member.id, events.length)) {
      throw new HttpException("Too many events", HttpStatus.TOO_MANY_REQUESTS);
    }
    for (const event of events) {
      if (this.tellsDeletion(member, event)) continue;
      const actor: Actor = event.detail?.reason
        ? { ...member, kind: "server" }
        : member;
      this.record(
        {
          actor,
          action: event.action,
          target: {
            type: event.targetType,
            id: event.targetId,
            name: event.targetName,
          },
          detail: event.detail,
        },
        "client",
      );
    }
    return events.length;
  }

  /** Turns the server's line about a profile that left into a deletion. */
  private tellsDeletion(actor: Actor, event: ReportedEvent): boolean {
    if (event.action !== "profile.delete") return false;
    const told = this.attempt("written", ({ activity }) => {
      const id = activity.recent(
        "profile.unshare",
        event.targetId,
        actor.id,
        new Date(Date.now() - SAME_REMOVAL_MS),
      );
      if (id === null) return false;
      activity.changeAction(id, "profile.delete");
      if (event.targetName) {
        activity.nameProfile(event.targetId, event.targetName);
      }
      return true;
    });
    return told ?? false;
  }

  /** A page of the journal, newest first. */
  async page(query: ActivityQuery): Promise<ActivityPage> {
    const read = () =>
      this.workspace.store.activity.list({ ...query, limit: query.limit + 1 });
    let rows = read();
    // Sealed or not uploaded yet when the line was written.
    const unnamed = new Set(
      rows
        .filter(({ target }) => target.type === "profile" && !target.name)
        .map(({ target }) => target.id),
    );
    if (unnamed.size > 0) {
      await Promise.all([...unnamed].map((id) => this.nameProfile(id)));
      rows = read();
    }
    const items = rows.slice(0, query.limit);
    return {
      items,
      nextCursor:
        rows.length > query.limit ? String(items[items.length - 1].id) : null,
    };
  }

  /** The sessions still open in the journal when the server started. */
  openSessions(): OpenSession[] {
    return (
      this.attempt("read", ({ activity }) => activity.openSessions()) ?? []
    );
  }

  private async nameProfile(profileId: string): Promise<void> {
    const name = await this.readProfileName(profileId).catch(() => null);
    if (!name) return;
    this.attempt("named", ({ activity }) =>
      activity.nameProfile(profileId, name),
    );
  }

  private prune(): void {
    const now = Date.now();
    if (now - this.prunedAt < HOUR_MS) return;
    this.prunedAt = now;
    this.attempt("pruned", ({ activity }) => activity.prune(new Date(now)));
  }

  private attempt<T>(
    what: string,
    run: (store: WorkspaceService["store"]) => T,
  ): T | null {
    // The store opens again when it is asked for, so nothing may ask late.
    if (this.stopped) return null;
    try {
      return run(this.workspace.store);
    } catch (error) {
      this.logger.warn(
        `Journal not ${what} err="${error instanceof Error ? error.message : error}"`,
      );
      return null;
    }
  }
}
