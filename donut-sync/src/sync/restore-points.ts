import { randomBytes } from "node:crypto";
import {
  CopyObjectCommand,
  DeleteObjectsCommand,
  GetObjectCommand,
  ListObjectsV2Command,
  PutObjectCommand,
  type S3Client,
} from "@aws-sdk/client-s3";
import { BadRequestException, NotFoundException } from "@nestjs/common";

export type RestorePointKind = "auto" | "manual";

/** A copy of a profile's files kept beside the live ones. */
export interface RestorePoint {
  id: string;
  createdAt: string;
  kind: RestorePointKind;
  files: number;
  bytes: number;
}

/** How many of each kind a profile offers. */
const OFFERED_PER_KIND = 3;
/**
 * One more stays, unlisted: before a restore the app keeps what is there now
 * as a new point, and that must not push out the one being restored.
 */
const KEPT_PER_KIND = OFFERED_PER_KIND + 1;
/** A point without its record by then is not being made any more. */
const UNFINISHED_MS = 24 * 60 * 60 * 1000;
const COPY_CONCURRENCY = 32;
const DELETE_BATCH = 1000;
const RECORD = "snapshot.json";
const PROFILE_ROOT = /^profiles\/[\w-]{1,128}\/$/;
/** Its UTC time, then a short random part, so ids sort by age. */
const POINT_ID = /^\d{8}T\d{6}Z-[0-9a-f]{4}$/;

export function profileRootOf(value: unknown): string {
  if (typeof value !== "string" || !PROFILE_ROOT.test(value)) {
    throw new BadRequestException({ code: "SNAPSHOT_INVALID" });
  }
  return value;
}

export function pointIdOf(value: unknown): string {
  if (typeof value !== "string" || !POINT_ID.test(value)) {
    throw new BadRequestException({ code: "SNAPSHOT_INVALID" });
  }
  return value;
}

/** The point a key under `folder` belongs to. */
function idIn(folder: string, key: string): string {
  return key.slice(folder.length).split("/", 1)[0];
}

/** When a point was begun, as its id says. */
function begunAt(id: string): number {
  return Date.parse(
    id.replace(
      /^(\d{4})(\d\d)(\d\d)T(\d\d)(\d\d)(\d\d)Z.*$/,
      "$1-$2-$3T$4:$5:$6Z",
    ),
  );
}

/** How many points of its kind are newer. `points` come newest first. */
function rankOf(point: RestorePoint, points: RestorePoint[]): number {
  return points.filter(({ kind }) => kind === point.kind).indexOf(point);
}

/**
 * Restore points of profiles, in the protocol of upstream's server: the app
 * asks for one a day and on demand (`sync/restore_points.rs`). They live under
 * `snapshots/profiles/<id>/<point>/`; no byte travels through a computer.
 */
export class RestorePoints {
  constructor(
    private readonly s3: S3Client,
    private readonly bucket: string,
  ) {}

  /** `scope` is the caller's namespace, `root` the profile's folder in it. */
  async list(scope: string, root: string): Promise<RestorePoint[]> {
    const { points } = await this.stored(scope, root);
    return points.filter((point) => rankOf(point, points) < OFFERED_PER_KIND);
  }

  /** Every point, newest first, and the ids of those without a record. */
  private async stored(
    scope: string,
    root: string,
  ): Promise<{ points: RestorePoint[]; unfinished: string[] }> {
    const folder = `${scope}snapshots/${root}`;
    const keys = (await this.objects(folder)).map(({ key }) => key);
    const records = keys.filter((key) => key.endsWith(`/${RECORD}`));
    const points = (await Promise.all(records.map((key) => this.read(key))))
      .filter((point) => point !== null)
      .sort((a, b) => (a.createdAt < b.createdAt ? 1 : -1));
    const recorded = new Set(records.map((key) => idIn(folder, key)));
    const ids = [...new Set(keys.map((key) => idIn(folder, key)))];
    const unfinished = ids.filter(
      (id) => POINT_ID.test(id) && !recorded.has(id),
    );
    return { points, unfinished };
  }

  async create(
    scope: string,
    root: string,
    kind: RestorePointKind,
  ): Promise<RestorePoint> {
    const live = `${scope}${root}`;
    const objects = (await this.objects(live)).filter(({ key }) => {
      const relative = key.slice(live.length);
      return relative === "manifest.json" || relative.startsWith("files/");
    });
    if (!objects.some(({ key }) => key === `${live}manifest.json`)) {
      throw new BadRequestException({ code: "SNAPSHOT_NOTHING_TO_KEEP" });
    }
    const now = new Date();
    const stamp = now.toISOString().replace(/[-:]|\.\d+/g, "");
    const id = `${stamp}-${randomBytes(2).toString("hex")}`;
    const target = `${scope}snapshots/${root}${id}/`;
    const point: RestorePoint = {
      id,
      createdAt: now.toISOString(),
      kind,
      files: objects.length - 1,
      bytes: objects.reduce((total, { size }) => total + size, 0),
    };
    try {
      await this.copy(
        objects.map(({ key }) => [key, `${target}${key.slice(live.length)}`]),
      );
      // Written last: a copy cut short is never offered.
      await this.s3.send(
        new PutObjectCommand({
          Bucket: this.bucket,
          Key: `${target}${RECORD}`,
          Body: JSON.stringify(point),
          ContentType: "application/json",
        }),
      );
    } catch (error) {
      // What stays when this fails too goes with a later point.
      await this.remove(scope, root, id).catch(() => undefined);
      throw error;
    }
    await this.prune(scope, root);
    return point;
  }

  /** Drop the points past the kept ones, and what was never finished. */
  private async prune(scope: string, root: string): Promise<void> {
    const { points, unfinished } = await this.stored(scope, root);
    const old = points
      .filter((point) => rankOf(point, points) >= KEPT_PER_KIND)
      .map(({ id }) => id);
    const abandoned = unfinished.filter(
      (id) => Date.now() - begunAt(id) > UNFINISHED_MS,
    );
    for (const id of [...old, ...abandoned]) await this.remove(scope, root, id);
  }

  async remove(scope: string, root: string, id: string): Promise<void> {
    await this.removeUnder(`${scope}snapshots/${root}${id}/`);
  }

  /** All of a profile's restore points, when the profile leaves the server. */
  async removeAll(scope: string, root: string): Promise<void> {
    await this.removeUnder(`${scope}snapshots/${root}`);
  }

  /**
   * Put a point's files back in place of the live ones. The manifest is the
   * app's to write: it may be sealed, and the app stamps it as the newest so
   * every device takes the restored files.
   */
  async restore(
    scope: string,
    root: string,
    id: string,
  ): Promise<{ restored: number; removed: number }> {
    const live = `${scope}${root}`;
    const source = `${scope}snapshots/${root}${id}/`;
    const point = await this.read(`${source}${RECORD}`);
    const kept = (await this.objects(`${source}files/`)).map(({ key }) =>
      key.slice(source.length),
    );
    // Part of a profile in place of the whole one would be worse than none.
    if (!point || kept.length !== point.files) {
      throw new NotFoundException({ code: "SNAPSHOT_NOT_FOUND" });
    }
    const keptKeys = new Set(kept);
    const stale = (await this.objects(`${live}files/`))
      .map(({ key }) => key)
      .filter((key) => !keptKeys.has(key.slice(live.length)));
    await this.copy(kept.map((file) => [`${source}${file}`, `${live}${file}`]));
    await this.delete(stale);
    return { restored: kept.length, removed: stale.length };
  }

  private async read(key: string): Promise<RestorePoint | null> {
    try {
      const { Body } = await this.s3.send(
        new GetObjectCommand({ Bucket: this.bucket, Key: key }),
      );
      const chunks: Uint8Array[] = [];
      for await (const chunk of Body as AsyncIterable<Uint8Array>) {
        chunks.push(chunk);
      }
      const point = JSON.parse(Buffer.concat(chunks).toString("utf8"));
      return POINT_ID.test(point?.id) ? point : null;
    } catch {
      return null;
    }
  }

  private async objects(
    prefix: string,
  ): Promise<Array<{ key: string; size: number }>> {
    const found: Array<{ key: string; size: number }> = [];
    let token: string | undefined;
    do {
      const page = await this.s3.send(
        new ListObjectsV2Command({
          Bucket: this.bucket,
          Prefix: prefix,
          MaxKeys: 1000,
          ContinuationToken: token,
        }),
      );
      for (const { Key, Size } of page.Contents ?? []) {
        if (Key) found.push({ key: Key, size: Size ?? 0 });
      }
      token = page.NextContinuationToken;
    } while (token);
    return found;
  }

  private async copy(pairs: Array<[from: string, to: string]>): Promise<void> {
    for (let at = 0; at < pairs.length; at += COPY_CONCURRENCY) {
      // Every copy begun is waited for: one that lands after a failure would
      // escape the clearing up.
      const copies = await Promise.allSettled(
        pairs
          .slice(at, at + COPY_CONCURRENCY)
          .map(([from, to]) => this.copyOne(from, to)),
      );
      const failed = copies.find(({ status }) => status === "rejected");
      if (failed) throw (failed as PromiseRejectedResult).reason;
    }
  }

  private async copyOne(from: string, to: string): Promise<void> {
    const source = from.split("/").map(encodeURIComponent).join("/");
    await this.s3.send(
      new CopyObjectCommand({
        Bucket: this.bucket,
        CopySource: `${this.bucket}/${source}`,
        Key: to,
      }),
    );
  }

  /** The records go first: a removal cut short leaves nothing on offer. */
  private async removeUnder(prefix: string): Promise<void> {
    const keys = (await this.objects(prefix)).map(({ key }) => key);
    const isRecord = (key: string) => key.endsWith(`/${RECORD}`);
    await this.delete(keys.filter(isRecord));
    await this.delete(keys.filter((key) => !isRecord(key)));
  }

  private async delete(keys: string[]): Promise<void> {
    for (let at = 0; at < keys.length; at += DELETE_BATCH) {
      await this.s3.send(
        new DeleteObjectsCommand({
          Bucket: this.bucket,
          Delete: {
            Objects: keys.slice(at, at + DELETE_BATCH).map((Key) => ({ Key })),
            Quiet: true,
          },
        }),
      );
    }
  }
}
