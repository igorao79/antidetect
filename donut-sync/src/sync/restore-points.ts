import type { S3Client } from "@aws-sdk/client-s3";
import {
  BadRequestException,
  ConflictException,
  HttpException,
  Logger,
  NotFoundException,
  ServiceUnavailableException,
  UnprocessableEntityException,
} from "@nestjs/common";
import type { DiskObjectStore } from "../storage/disk-object-store.js";
import { Turns } from "../storage/turns.js";
import {
  isOtherPassword,
  MANIFEST,
  ProfileCopies,
  type ProfileCopy,
  restoreNamedIn,
} from "./profile-copy.js";
import { type Restore, RestoreNotes } from "./restore-notes.js";
import {
  begunAt,
  isPointId,
  newPointId,
  type OfferedPoint,
  offered,
  type PointRecord,
  PointsKept,
  type RestorePointKind,
} from "./restore-point-record.js";
import { StoredObjects } from "./stored-objects.js";

/** A point without its record by then is not being made any more. */
const UNFINISHED_MS = 24 * 60 * 60 * 1000;
const RECORD = "snapshot.json";

/** The profile's live folder a key is in, with its namespace. */
function liveRootOf(key: string): string | undefined {
  return /^((?:users|teams)\/[^/]+\/)?profiles\/[^/]+\//.exec(key)?.[0];
}

/** Whether a restore replaces what is under this key. */
export function isRestored(key: string): boolean {
  const live = liveRootOf(key);
  const name = live && key.slice(live.length);
  return Boolean(name && (name === MANIFEST || name.startsWith("files/")));
}

/** Answers an upload or a removal by a sync that began before the profile's
 * last restore. The app begins that sync again from what is there now. */
export function restoredSince(): ConflictException {
  return new ConflictException({ code: "PROFILE_RESTORED" });
}

/**
 * A point's manifest as the newest copy of the profile, or null when it is
 * sealed and only the app can write it. `restoredAt` tells every device that
 * this copy replaces its own, also one it has changed.
 */
function asNewest(manifest: string, restoredAt: number): string | null {
  try {
    return JSON.stringify({
      ...JSON.parse(manifest),
      updatedAt: new Date(restoredAt).toISOString(),
      restoredAt,
    });
  } catch {
    return null;
  }
}

/** What the log calls a restore. */
function described({ root, id }: Restore): string {
  return `profile=${root.split("/")[1]} point=${id}`;
}

/** The point a key under `folder` belongs to. */
function idIn(folder: string, key: string): string {
  return key.slice(folder.length).split("/", 1)[0];
}

export interface PutBack {
  restored: number;
  removed: number;
  published: boolean;
}

/** Who asks for a point to be made or brought back. */
export interface Asker {
  /** Their member id, on a server with members. */
  by?: string;
  /** Refuses when a restore would take the password off, or bring an earlier
   * one back, for everyone and this is not for them to do. */
  mayChangePassword?: () => Promise<void>;
}

/** A point with its files, and a manifest to put back with them. */
interface Version {
  point: PointRecord;
  version: ProfileCopy & { manifest: string };
}

/**
 * Restore points of profiles, in the protocol of upstream's server: the app
 * asks for one a day and on demand (`sync/restore_points.rs`). They live under
 * `snapshots/profiles/<id>/<point>/`; no byte travels through a computer.
 */
export class RestorePoints {
  private readonly logger = new Logger("Restore");
  /** What changes a profile's copies, one after another by its live folder. */
  private readonly turns = new Turns();
  /** The restore that is putting files into a profile's live folder. */
  private readonly restoring = new Map<string, Promise<unknown>>();
  /** The live folders with a restore that cannot be finished, once logged. */
  private readonly blocked = new Set<string>();
  private readonly objects: StoredObjects;
  private readonly copies: ProfileCopies;
  private readonly notes: RestoreNotes;

  /** `disk` when the objects are on this server's own. Points of those who
   * are no members any more count together. */
  constructor(
    s3: S3Client,
    bucket: string,
    private readonly disk?: DiskObjectStore,
    private readonly isMember: (id: string) => boolean = () => true,
  ) {
    this.objects = new StoredObjects(s3, bucket);
    this.copies = new ProfileCopies(this.objects, disk);
    this.notes = new RestoreNotes(this.objects);
  }

  /**
   * Waits for a restore of the profile a key belongs to, and finishes one that
   * broke off: a device that read or wrote the live files in the middle would
   * get, or leave, a mix. Answers when the profile was last restored.
   */
  async settled(key: string): Promise<number> {
    const live = liveRootOf(key);
    if (!live) return 0;
    for (;;) {
      const known = this.notes.get(live);
      const work = this.restoring.get(live);
      if (work) await work.catch(() => undefined);
      else if (!known) await this.notes.load(live);
      else if (known.unfinished) await this.inTurn(live, async () => undefined);
      else return known.last;
    }
  }

  /** Work on a profile that is whole: a broken-off restore is finished first. */
  private inTurn<T>(live: string, work: () => Promise<T>): Promise<T> {
    return this.turns.take(live, async () => {
      const { unfinished } =
        this.notes.get(live) ?? (await this.notes.load(live));
      if (unfinished) await this.finish(live, unfinished);
      return work();
    });
  }

  /** Without it nobody gets at the profile, except to take it off the server
   * (`leave`). It is tried again each time somebody asks. */
  private async finish(live: string, restore: Restore): Promise<void> {
    try {
      await this.finishRestore(live, restore);
      this.blocked.delete(live);
    } catch (error) {
      if (!this.blocked.has(live)) {
        this.logger.error(
          `Restore cannot be finished or undone, the profile stays closed ${described(restore)} err="${error}"`,
        );
      }
      this.blocked.add(live);
      throw new ServiceUnavailableException({ code: "RESTORE_UNFINISHED" });
    }
  }

  /**
   * Refuses an upload that belongs to a sync from before the profile's last
   * restore: by `linkedAt`, the last restore when its link was given out, and
   * a manifest by the restore it names. An earlier app names none.
   */
  async admit(
    key: string,
    linkedAt: number,
    body: () => Promise<string>,
  ): Promise<void> {
    const live = liveRootOf(key);
    if (!live || !isRestored(key)) return;
    if (!this.notes.get(live)) await this.notes.load(live);
    if (this.notes.get(live)?.last !== linkedAt) throw restoredSince();
    if (key !== `${live}${MANIFEST}`) return;
    const goesBy = restoreNamedIn(await body());
    if (goesBy === undefined) return;
    const current = restoreNamedIn(await this.objects.text(key));
    if (current !== undefined && current !== goesBy) throw restoredSince();
  }

  /** `scope` is the caller's namespace, `root` the profile's folder in it. */
  async list(scope: string, root: string): Promise<OfferedPoint[]> {
    await this.settled(`${scope}${root}`);
    const { points } = await this.stored(scope, root);
    const kept = this.keptOf(points);
    const live = await this.copies.read(`${scope}${root}`);
    return Promise.all(
      points
        .filter((point) => kept.isOffered(point))
        .map(async (point) =>
          offered(await this.withSeal(scope, root, point), live.seal),
        ),
    );
  }

  /** One of an earlier server does not say whether it needs a password. */
  private async withSeal(
    scope: string,
    root: string,
    point: PointRecord,
  ): Promise<PointRecord> {
    if (point.content !== undefined) return point;
    const copy = await this.copies.read(
      `${scope}snapshots/${root}${point.id}/`,
    );
    return { ...point, seal: copy.seal };
  }

  private keptOf(points: PointRecord[]): PointsKept {
    return new PointsKept(points, ({ by }) =>
      by !== undefined && this.isMember(by) ? by : undefined,
    );
  }

  /** Every point, newest first, and the ids of those without a record. */
  private async stored(
    scope: string,
    root: string,
  ): Promise<{ points: PointRecord[]; unfinished: string[] }> {
    const folder = `${scope}snapshots/${root}`;
    const keys = (await this.objects.list(folder)).map(({ key }) => key);
    const records = keys.filter((key) => key.endsWith(`/${RECORD}`));
    const points = (await Promise.all(records.map((key) => this.record(key))))
      .filter((point) => point !== null)
      .sort((a, b) => (a.createdAt < b.createdAt ? 1 : -1));
    const recorded = new Set(records.map((key) => idIn(folder, key)));
    const ids = [...new Set(keys.map((key) => idIn(folder, key)))];
    const unfinished = ids.filter((id) => isPointId(id) && !recorded.has(id));
    return { points, unfinished };
  }

  private async record(key: string): Promise<PointRecord | null> {
    try {
      const point = JSON.parse((await this.objects.text(key)) ?? "null");
      return isPointId(point?.id) ? point : null;
    } catch {
      return null;
    }
  }

  /** `spare` is a point that stays whatever its age: the one about to be
   * restored. */
  create(
    scope: string,
    root: string,
    kind: RestorePointKind,
    spare?: string,
    by?: string,
  ): Promise<OfferedPoint> {
    return this.inTurn(`${scope}${root}`, async () => {
      const live = await this.copies.read(`${scope}${root}`);
      const point = await this.keep(scope, root, kind, live, by);
      await this.prune(scope, root, spare);
      return offered(point, live.seal);
    });
  }

  /** What is there before a restore is copied only when no point has it: going
   * through the earlier versions one by one leaves them all in place. */
  private async keep(
    scope: string,
    root: string,
    kind: RestorePointKind,
    live: ProfileCopy,
    by?: string,
  ): Promise<PointRecord> {
    if (!live.manifestObject) {
      throw new BadRequestException({ code: "SNAPSHOT_NOTHING_TO_KEEP" });
    }
    const isWhole = await this.copies.isWhole(live);
    if (kind === "before" && isWhole) {
      const same = await this.sameAs(scope, root, live.content);
      if (same) return this.hold(scope, root, same);
    }
    const now = new Date();
    const id = newPointId(now);
    const target = `${scope}snapshots/${root}${id}/`;
    try {
      await this.objects.copy(
        // The manifest last, as a device writes it.
        [...live.files, live.manifestObject].map(({ key }) => [
          key,
          `${target}${key.slice(live.folder.length)}`,
        ]),
      );
      const copy = await this.copies.read(target);
      const objects = [...copy.files, live.manifestObject];
      const point: PointRecord = {
        id,
        createdAt: now.toISOString(),
        kind,
        files: copy.files.length,
        bytes: objects.reduce((total, { size }) => total + size, 0),
        by,
        content: copy.content,
        seal: copy.seal,
        incomplete: (await this.isTrueCopy(live, isWhole, copy))
          ? undefined
          : true,
      };
      // Written last: a copy cut short is never offered.
      await this.write(scope, root, point);
      return point;
    } catch (error) {
      // What stays when this fails too goes with a later point.
      await this.drop(scope, root, id).catch(() => undefined);
      throw error;
    }
  }

  /** On S3 the bytes are not read, so the live files must have been whole, and
   * the same from before the copying until after it. */
  private async isTrueCopy(
    live: ProfileCopy,
    wasWhole: boolean,
    copy: ProfileCopy,
  ): Promise<boolean> {
    if (this.disk) return this.copies.isWhole(copy);
    return wasWhole && (await this.copies.isUnchanged(live));
  }

  /** The point that holds the same files, whole. */
  private async sameAs(
    scope: string,
    root: string,
    content: string,
  ): Promise<PointRecord | null> {
    const { points } = await this.stored(scope, root);
    for (const point of points) {
      const differs = point.content !== undefined && point.content !== content;
      if (point.incomplete || differs) continue;
      const copy = await this.copies.read(
        `${scope}snapshots/${root}${point.id}/`,
      );
      if (
        copy.content === content &&
        copy.files.length === point.files &&
        (await this.copies.isWhole(copy))
      ) {
        return point;
      }
    }
    return null;
  }

  /** From now on a restore's: no later point pushes it out for a while. */
  private async hold(
    scope: string,
    root: string,
    point: PointRecord,
  ): Promise<PointRecord> {
    const held = { ...point, heldSince: new Date().toISOString() };
    await this.write(scope, root, held);
    return held;
  }

  private write(scope: string, root: string, point: PointRecord) {
    return this.objects.write(
      `${scope}snapshots/${root}${point.id}/${RECORD}`,
      JSON.stringify(point),
    );
  }

  /** Drop the points past the kept ones, and what was never finished. */
  private async prune(
    scope: string,
    root: string,
    spare?: string,
  ): Promise<void> {
    const { points, unfinished } = await this.stored(scope, root);
    const kept = this.keptOf(points);
    const old = points
      .filter((point) => !kept.isKept(point) && point.id !== spare)
      .map(({ id }) => id);
    const abandoned = unfinished.filter(
      (id) => Date.now() - begunAt(id) > UNFINISHED_MS,
    );
    for (const id of [...old, ...abandoned]) await this.drop(scope, root, id);
  }

  /** Not while that point is being restored. */
  remove(scope: string, root: string, id: string): Promise<void> {
    return this.inTurn(`${scope}${root}`, () => this.drop(scope, root, id));
  }

  private async drop(scope: string, root: string, id: string): Promise<void> {
    await this.removeUnder(`${scope}snapshots/${root}${id}/`);
  }

  /**
   * The profile leaves the server: its restore points go, then what
   * `removeFiles` removes. In one turn, or a point being made meanwhile would
   * outlive its profile.
   */
  leave<T>(
    scope: string,
    root: string,
    removeFiles: () => Promise<T>,
  ): Promise<T> {
    const live = `${scope}${root}`;
    return this.turns.take(live, async () => {
      await this.removeUnder(`${scope}snapshots/${root}`);
      const removed = await removeFiles();
      await this.notes.forget(live);
      this.blocked.delete(live);
      return removed;
    });
  }

  /**
   * Put a point's files back in place of the live ones, and its manifest as
   * the newest, so every device takes them. What was there is kept first, in
   * the same turn, with every earlier upload link already refused: nothing
   * can come in between. `published` is false for a sealed manifest: the app
   * opens, stamps and uploads that one.
   */
  async restore(
    scope: string,
    root: string,
    id: string,
    asker: Asker = {},
  ): Promise<PutBack & { before: OfferedPoint | null }> {
    const live = `${scope}${root}`;
    const work = this.inTurn(live, () => this.replace(scope, root, id, asker));
    this.restoring.set(live, work);
    try {
      return await work;
    } finally {
      if (this.restoring.get(live) === work) this.restoring.delete(live);
    }
  }

  private async replace(
    scope: string,
    root: string,
    id: string,
    { by, mayChangePassword }: Asker,
  ): Promise<PutBack & { before: OfferedPoint | null }> {
    const live = `${scope}${root}`;
    const { point, version } = await this.wholeVersionOf(scope, root, id);
    const manifest = await this.objects.text(`${live}${MANIFEST}`);
    const at = await this.notes.raise(live, restoreNamedIn(manifest) ?? 0);
    await this.disk?.settled(live);

    const current = await this.copies.read(live);
    const replaced = await this.objects.bytes(`${live}${MANIFEST}`);
    const takesItOff = current.seal && version.seal === null;
    if (takesItOff || isOtherPassword(version.seal, current.seal)) {
      await mayChangePassword?.();
    }
    await this.hold(scope, root, point);
    const before = current.manifestObject
      ? await this.keep(scope, root, "before", current, by)
      : null;
    await this.prune(scope, root, id);
    const done = await this.putBack(
      {
        ...{ scope, root, id, before: before?.id },
        manifest: asNewest(version.manifest, at),
        replaced: replaced?.toString("base64"),
      },
      version,
    );
    return { ...done, before: before && offered(before, version.seal) };
  }

  /** A point whose files are all there: part of a profile in place of the
   * whole one would be worse than none. */
  private async versionOf(
    scope: string,
    root: string,
    id: string,
  ): Promise<Version> {
    const folder = `${scope}snapshots/${root}${id}/`;
    const point = await this.record(`${folder}${RECORD}`);
    const copy = await this.copies.read(folder);
    const { manifest } = copy;
    if (!point || manifest === null || copy.files.length !== point.files) {
      throw new NotFoundException({ code: "SNAPSHOT_NOT_FOUND" });
    }
    return { point, version: { ...copy, manifest } };
  }

  /** One whose files are also what they were when it was made: a restore that
   * cannot end must not begin. An incomplete one never had them, and an
   * earlier server did not say whether its points are. */
  private async wholeVersionOf(
    scope: string,
    root: string,
    id: string,
  ): Promise<Version> {
    const found = await this.versionOf(scope, root, id);
    const { incomplete, content } = found.point;
    const wasWhole = !incomplete && content !== undefined;
    if (wasWhole && !(await this.copies.hasNamedFiles(found.version))) {
      throw new UnprocessableEntityException({ code: "SNAPSHOT_DAMAGED" });
    }
    return found;
  }

  private async putBack(
    restore: Restore,
    version: ProfileCopy,
  ): Promise<PutBack> {
    const { scope, root, manifest } = restore;
    const live = `${scope}${root}`;
    await this.notes.begin(live, restore);
    const done = await this.putFiles(live, version);
    if (manifest !== null) {
      await this.objects.write(`${live}${MANIFEST}`, manifest);
    }
    await this.notes.end(live);
    return { ...done, published: manifest !== null };
  }

  /**
   * The live manifest goes first, and comes back after this. While it is away
   * no device takes the files for a whole copy.
   */
  private async putFiles(
    live: string,
    version: ProfileCopy,
  ): Promise<{ restored: number; removed: number }> {
    await this.objects.delete([`${live}${MANIFEST}`]);
    const files = version.files.map(({ key }) =>
      key.slice(version.folder.length),
    );
    const kept = new Set(files);
    const stale = (await this.objects.list(`${live}files/`))
      .map(({ key }) => key)
      .filter((key) => !kept.has(key.slice(live.length)));
    await this.objects.copy(
      files.map((file) => [`${version.folder}${file}`, `${live}${file}`]),
    );
    await this.objects.delete(stale);
    return { restored: files.length, removed: stale.length };
  }

  /** Finish the restores that broke off when the server stopped. One that
   * cannot be finished now is tried again when its profile is asked for. */
  async finishInterrupted(): Promise<void> {
    for (const live of await this.notes.unfinished()) {
      await this.settled(live).catch(() => undefined);
    }
  }

  /** With its manifest the profile was not touched yet, or went on since, and
   * stays as it is. */
  private async finishRestore(live: string, restore: Restore): Promise<void> {
    const { scope, root, id } = restore;
    if ((await this.objects.text(`${live}${MANIFEST}`)) !== null) {
      return this.notes.end(live);
    }
    try {
      const { version } = await this.wholeVersionOf(scope, root, id);
      await this.putBack(restore, version);
    } catch (error) {
      await this.undo(live, restore, error);
    }
  }

  /**
   * Gives the profile back what it had, as if nobody had begun: its manifest
   * comes back as it was. Where there was none, the next device to sync
   * uploads all it has, once the version can never be had.
   */
  private async undo(
    live: string,
    restore: Restore,
    cause: unknown,
  ): Promise<void> {
    const { scope, root, before, replaced } = restore;
    if (before) {
      const { version } = await this.wholeVersionOf(scope, root, before);
      await this.putFiles(live, version);
      const key = `${live}${MANIFEST}`;
      if (replaced !== undefined) {
        await this.objects.write(key, Buffer.from(replaced, "base64"));
      } else {
        // An earlier server did not note it.
        await this.objects.copy([[`${version.folder}${MANIFEST}`, key]]);
      }
    } else if (!(cause instanceof HttpException)) {
      throw cause;
    }
    await this.notes.end(live);
    this.logger.warn(
      `Restore undone, its version cannot be put back ${described(restore)} err="${cause}"`,
    );
  }

  /** The records go first: a removal cut short leaves nothing on offer. */
  private async removeUnder(prefix: string): Promise<void> {
    const keys = (await this.objects.list(prefix)).map(({ key }) => key);
    const isRecord = (key: string) => key.endsWith(`/${RECORD}`);
    await this.objects.delete(keys.filter(isRecord));
    await this.objects.delete(keys.filter((key) => !isRecord(key)));
  }
}
