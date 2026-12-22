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

/** How many of each kind a profile keeps. */
const KEPT_PER_KIND = 3;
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
    const records = (await this.objects(`${scope}snapshots/${root}`)).filter(
      ({ key }) => key.endsWith(`/${RECORD}`),
    );
    const points = await Promise.all(records.map(({ key }) => this.read(key)));
    return points
      .filter((point) => point !== null)
      .sort((a, b) => (a.id < b.id ? 1 : -1));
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
    await this.copy(
      objects.map(({ key }) => [key, `${target}${key.slice(live.length)}`]),
    );
    const point: RestorePoint = {
      id,
      createdAt: now.toISOString(),
      kind,
      files: objects.length - 1,
      bytes: objects.reduce((total, { size }) => total + size, 0),
    };
    // Written last: a copy cut short is never offered.
    await this.s3.send(
      new PutObjectCommand({
        Bucket: this.bucket,
        Key: `${target}${RECORD}`,
        Body: JSON.stringify(point),
        ContentType: "application/json",
      }),
    );
    const old = (await this.list(scope, root))
      .filter((existing) => existing.kind === kind)
      .slice(KEPT_PER_KIND);
    for (const { id: oldId } of old) await this.remove(scope, root, oldId);
    return point;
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
    if (!(await this.read(`${source}${RECORD}`))) {
      throw new NotFoundException({ code: "SNAPSHOT_NOT_FOUND" });
    }
    const kept = (await this.objects(`${source}files/`)).map(({ key }) =>
      key.slice(source.length),
    );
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
      await Promise.all(
        pairs.slice(at, at + COPY_CONCURRENCY).map(([from, to]) =>
          this.s3.send(
            new CopyObjectCommand({
              Bucket: this.bucket,
              CopySource: `${this.bucket}/${from
                .split("/")
                .map(encodeURIComponent)
                .join("/")}`,
              Key: to,
            }),
          ),
        ),
      );
    }
  }

  private async removeUnder(prefix: string): Promise<void> {
    await this.delete((await this.objects(prefix)).map(({ key }) => key));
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
