import {
  Injectable,
  type OnModuleDestroy,
  type OnModuleInit,
} from "@nestjs/common";
import { SyncService } from "../sync/sync.service.js";
import { ActivityService, type Opening } from "./activity.service.js";
import type { Actor, OpenSession } from "./activity.table.js";

export interface ProfileLock {
  profileId: string;
  /** The member holding the lock. */
  lockedBy: string;
  /** The member's name. Named after the Donut cloud field the app reads. */
  lockedByEmail: string;
  lockedAt: string;
  expiresAt: string;
}

/** A lock not renewed for this long is released: its app went away. */
export const LOCK_TTL_MS = 120_000;
/** How often lapsed locks are looked for when nobody asks for any. */
const SWEEP_EVERY_MS = 30_000;

type Person = Pick<Actor, "id" | "name">;
/**
 * What an app takes a stopped profile's lock for, when not to open it: writing
 * into its files (a cookie import), or bringing an earlier version back, which
 * the journal hears of from the restore itself.
 */
export type LockPurpose = "edit" | "restore";
/** Why the server ended a session its app did not close. */
type Ended = "lapsed" | "removed";

function secondsOpen({ openedAt }: Opening, until = Date.now()): number {
  return Math.max(0, Math.round((until - Date.parse(openedAt)) / 1000));
}

/** A lock that was let go, and the opening its end belongs to. */
interface Session {
  holder: Person;
  opening: Opening;
}

/**
 * Which member has which shared profile open. Kept in memory: a lock lives
 * only as long as its app renews it, so a restart loses at most one renewal.
 * Every change is announced on the subscribe stream as a `lock` event, and
 * each opening and closing goes to the journal.
 */
@Injectable()
export class LocksService implements OnModuleInit, OnModuleDestroy {
  private readonly locks = new Map<string, ProfileLock>();
  /** What the journal holds of the locks. Nothing about one taken to write
   * into a stopped profile, or one the journal left out. */
  private readonly openings = new Map<string, Opening>();
  /** Sessions from before a restart, until their apps take the locks again. */
  private readonly unfinished = new Map<string, OpenSession>();
  private readonly timers: NodeJS.Timeout[] = [];

  constructor(
    private readonly sync: SyncService,
    private readonly activity: ActivityService,
  ) {}

  onModuleInit(): void {
    for (const session of this.activity.openSessions()) {
      this.unfinished.set(session.profileId, session);
    }
    this.timers.push(
      setInterval(() => this.sweep(), SWEEP_EVERY_MS).unref(),
      setTimeout(() => this.endUnfinished(), LOCK_TTL_MS).unref(),
    );
  }

  onModuleDestroy(): void {
    for (const timer of this.timers) clearTimeout(timer);
  }

  private endUnfinished(): void {
    for (const profileId of [...this.unfinished.keys()]) {
      this.endUnfinishedOf(profileId);
    }
  }

  private endUnfinishedOf(profileId: string): void {
    const session = this.unfinished.get(profileId);
    if (!session) return;
    this.unfinished.delete(profileId);
    this.recordEnd(profileId, session.actor, { ended: "lapsed" });
  }

  private sweep(now = Date.now()): void {
    for (const [profileId, lock] of this.locks) {
      const expiresAt = Date.parse(lock.expiresAt);
      if (expiresAt <= now) {
        this.end(profileId, "lapsed", expiresAt - LOCK_TTL_MS);
      }
    }
  }

  /** Drop a lock the server ends by itself. */
  private end(profileId: string, ended: Ended, until = Date.now()): void {
    const session = this.drop(profileId);
    if (!session) return;
    this.recordEnd(
      profileId,
      { ...session.holder, kind: "server" },
      { ended, seconds: secondsOpen(session.opening, until) },
    );
  }

  /** Forget a lock and say so. Null when the journal knows no opening. */
  private drop(profileId: string): Session | null {
    const lock = this.locks.get(profileId);
    const opening = this.openings.get(profileId);
    this.locks.delete(profileId);
    this.openings.delete(profileId);
    this.announce(profileId);
    if (!lock || !opening) return null;
    return { holder: { id: lock.lockedBy, name: lock.lockedByEmail }, opening };
  }

  private recordEnd(
    profileId: string,
    actor: Actor,
    detail: { seconds?: number; ended?: Ended },
  ): void {
    this.activity.recordProfile(actor, "profile.stop", profileId, detail);
  }

  /**
   * Note who opens the profile. A session the journal already has open goes on
   * when the same member takes the lock back after a restart.
   */
  private noteOpening(profileId: string, member: Actor): void {
    const before = this.unfinished.get(profileId);
    if (before?.actor.id === member.id) {
      this.unfinished.delete(profileId);
      this.openings.set(profileId, { openedAt: before.openedAt });
      return;
    }
    this.endUnfinishedOf(profileId);
    const opening = this.activity.open(member, profileId);
    if (opening) this.openings.set(profileId, opening);
  }

  private noteEdit(profileId: string, member: Actor): void {
    this.endUnfinishedOf(profileId);
    this.activity.edited(member, profileId);
  }

  private announce(profileId: string): void {
    this.sync.emitChange({ type: "lock", key: `profile-locks/${profileId}` });
  }

  list(): ProfileLock[] {
    this.sweep();
    return [...this.locks.values()];
  }

  /** Take the lock, or renew it when this member already holds it. Without a
   * `purpose` the profile is being opened. */
  acquire(
    profileId: string,
    memberId: string,
    memberName: string,
    purpose?: LockPurpose,
  ):
    | { success: true }
    | { success: false; lockedBy: string; lockedByEmail: string } {
    this.sweep();
    const held = this.locks.get(profileId);
    if (held && held.lockedBy !== memberId) {
      return {
        success: false,
        lockedBy: held.lockedBy,
        lockedByEmail: held.lockedByEmail,
      };
    }
    this.locks.set(profileId, {
      profileId,
      lockedBy: memberId,
      lockedByEmail: memberName,
      lockedAt: held?.lockedAt ?? new Date().toISOString(),
      expiresAt: new Date(Date.now() + LOCK_TTL_MS).toISOString(),
    });
    const member: Actor = { id: memberId, name: memberName, kind: "member" };
    if (!purpose && !this.openings.has(profileId)) {
      this.noteOpening(profileId, member);
    } else if (purpose === "edit" && !held) {
      this.noteEdit(profileId, member);
    }
    if (!held) this.announce(profileId);
    return { success: true };
  }

  /** Renew a lock this member holds. False when it is gone or someone else's. */
  heartbeat(profileId: string, memberId: string): boolean {
    this.sweep();
    const held = this.locks.get(profileId);
    if (!held || held.lockedBy !== memberId) return false;
    held.expiresAt = new Date(Date.now() + LOCK_TTL_MS).toISOString();
    return true;
  }

  /** `started` is false when the browser the lock was taken for did not. */
  release(profileId: string, memberId: string, started = true): boolean {
    this.sweep();
    const held = this.locks.get(profileId);
    if (!held || held.lockedBy !== memberId) return false;
    this.close(profileId, started);
    return true;
  }

  /** The holder lets go. */
  private close(profileId: string, started = true): void {
    const session = this.drop(profileId);
    if (!session) return;
    const member: Actor = { ...session.holder, kind: "member" };
    if (started) {
      this.recordEnd(profileId, member, {
        seconds: secondsOpen(session.opening),
      });
    } else {
      this.activity.openFailed(member, profileId, session.opening);
    }
  }

  /**
   * Drop a lock on behalf of the server's owner or the member holding it, for
   * a session that went away without letting go. Null when no lock is held,
   * false when the caller may not, true when it was dropped.
   */
  forceRelease(
    profileId: string,
    by: Person,
    isOwner: boolean,
  ): boolean | null {
    this.sweep();
    const held = this.locks.get(profileId);
    if (!held) return null;
    if (held.lockedBy === by.id) {
      this.close(profileId);
      return true;
    }
    if (!isOwner) return false;
    const session = this.drop(profileId);
    if (session) {
      this.activity.recordProfile(
        { ...by, kind: "member" },
        "profile.unlock",
        profileId,
        { holder: session.holder.name, seconds: secondsOpen(session.opening) },
      );
    }
    return true;
  }

  /** Drop every lock a removed member held. */
  releaseAllOf(memberId: string): void {
    for (const [profileId, lock] of this.locks) {
      if (lock.lockedBy === memberId) this.end(profileId, "removed");
    }
  }
}
