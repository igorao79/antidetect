import {
  CopyObjectCommand,
  DeleteObjectsCommand,
  GetObjectCommand,
  HeadObjectCommand,
  ListObjectsV2Command,
  PutObjectCommand,
  type S3Client,
} from "@aws-sdk/client-s3";
import { isMissing } from "./change-feed.js";

export interface StoredObject {
  key: string;
  size: number;
  /** When it was written, in milliseconds. */
  writtenAt: number;
  /** Absent in a listing of the disk store. */
  etag?: string;
}

const COPY_CONCURRENCY = 32;
const DELETE_BATCH = 1000;

/** The storage commands restore points are made with, whole folders at a time. */
export class StoredObjects {
  constructor(
    private readonly s3: S3Client,
    private readonly bucket: string,
  ) {}

  async write(key: string, body: string | Uint8Array): Promise<void> {
    await this.s3.send(
      new PutObjectCommand({
        Bucket: this.bucket,
        Key: key,
        Body: body,
        ContentType: "application/json",
      }),
    );
  }

  /** What an object says, or null when it is not there. */
  async text(key: string): Promise<string | null> {
    return (await this.bytes(key))?.toString("utf8") ?? null;
  }

  async bytes(key: string): Promise<Buffer | null> {
    try {
      const { Body } = await this.s3.send(
        new GetObjectCommand({ Bucket: this.bucket, Key: key }),
      );
      const chunks: Uint8Array[] = [];
      for await (const chunk of Body as AsyncIterable<Uint8Array>) {
        chunks.push(chunk);
      }
      return Buffer.concat(chunks);
    } catch (error) {
      if (isMissing(error)) return null;
      throw error;
    }
  }

  async etag(key: string): Promise<string | undefined> {
    const { ETag } = await this.s3.send(
      new HeadObjectCommand({ Bucket: this.bucket, Key: key }),
    );
    return ETag;
  }

  async list(prefix: string): Promise<StoredObject[]> {
    const found: StoredObject[] = [];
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
      for (const { Key, Size, LastModified, ETag } of page.Contents ?? []) {
        if (!Key) continue;
        found.push({
          key: Key,
          size: Size ?? 0,
          writtenAt: LastModified?.getTime() ?? 0,
          etag: ETag,
        });
      }
      token = page.NextContinuationToken;
    } while (token);
    return found;
  }

  async copy(pairs: Array<[from: string, to: string]>): Promise<void> {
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

  async delete(keys: string[]): Promise<void> {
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
