import { createHash, randomUUID } from "node:crypto";
import { createWriteStream } from "node:fs";
import {
  copyFile,
  link,
  mkdir,
  open,
  readdir,
  readFile,
  rename,
  rm,
  rmdir,
  stat,
  statfs,
  writeFile,
} from "node:fs/promises";
import { dirname, join } from "node:path";
import type { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { Subject } from "rxjs";
import { Blake3 } from "./blake3.js";
import { Turns } from "./turns.js";

/** What a stored object says about itself, as S3's HeadObject would. */
export interface DiskObjectHead {
  key: string;
  size: number;
  lastModified: Date;
  etag: string;
  contentType?: string;
  metadata?: Record<string, string>;
  blake3?: string;
}

interface Sidecar {
  etag: string;
  contentType?: string;
  metadata?: Record<string, string>;
  /** The object it was written for; absent in files of earlier versions. */
  size?: number;
  mtimeMs?: number;
  /** The BLAKE3 of the object, once somebody asked for it. */
  blake3?: string;
}

type About = Pick<Sidecar, "etag" | "contentType" | "metadata" | "blake3">;

/** An object written or removed, told as it happens. */
export type DiskChange =
  | { type: "change"; key: string; size: number; lastModified: Date }
  | { type: "delete"; key: string };

export interface DiskListResult {
  objects: Array<{ key: string; size: number; lastModified: Date }>;
  commonPrefixes: string[];
  isTruncated: boolean;
  nextToken?: string;
}

/** Thrown for a key that is not a plain relative path. */
export class InvalidKeyError extends Error {}

/** Thrown instead of filling the disk the database also lives on. */
export class DiskFullError extends Error {}

/** What stays free for the database and the logs. */
const MIN_FREE_BYTES = 200 * 1024 * 1024;
/** The longest file name Linux file systems take. */
const MAX_NAME_BYTES = 255;
const STAT_CONCURRENCY = 32;

function errorCode(error: unknown): string | undefined {
  return (error as NodeJS.ErrnoException | undefined)?.code;
}

/**
 * Whether a sidecar was written for the object now on disk. A crash or two
 * writers can leave one that describes another version. A copy made with tar
 * keeps whole seconds only.
 */
function describes(sidecar: Sidecar, size: number, mtimeMs: number): boolean {
  if (sidecar.mtimeMs === undefined) return true;
  if (sidecar.size !== size) return false;
  return (
    sidecar.mtimeMs === mtimeMs ||
    (mtimeMs % 1000 === 0 &&
      Math.floor(sidecar.mtimeMs / 1000) === mtimeMs / 1000)
  );
}

/**
 * Objects on the server's own disk, for a self-hosted server that runs without
 * an S3 service. `<root>/objects/<key>` holds the bytes and
 * `<root>/meta/<key>.json` the ETag, content type and user metadata.
 * Writes go to a temporary file first and are renamed into place, so a reader
 * never sees half an object.
 */
export class DiskObjectStore {
  private readonly objectsDir: string;
  private readonly metaDir: string;
  private readonly tmpDir: string;
  private readonly root: string;
  /** Each key's writes and removals, one after another. */
  private readonly turns = new Turns();
  readonly changes = new Subject<DiskChange>();

  constructor(
    root: string,
    private readonly minFreeBytes = MIN_FREE_BYTES,
  ) {
    this.root = root;
    this.objectsDir = join(root, "objects");
    this.metaDir = join(root, "meta");
    this.tmpDir = join(root, "tmp");
  }

  async ensureReady(): Promise<void> {
    await mkdir(this.objectsDir, { recursive: true });
    await mkdir(this.metaDir, { recursive: true });
    await mkdir(this.tmpDir, { recursive: true });
  }

  /** Drop what uploads cut off by a crash left behind. Called at start. */
  async clearUnfinished(): Promise<void> {
    await rm(this.tmpDir, { recursive: true, force: true });
    await mkdir(this.tmpDir, { recursive: true });
  }

  /** The key's segments, refusing anything that could leave the store. */
  static segments(key: string): string[] {
    if (
      typeof key !== "string" ||
      key.length === 0 ||
      key.length > 1024 ||
      key.includes("\0") ||
      key.includes("\\") ||
      key.startsWith("/")
    ) {
      throw new InvalidKeyError(`Invalid key: ${JSON.stringify(key)}`);
    }
    const parts = key.split("/");
    if (
      parts.some(
        (part) =>
          part === "" ||
          part === "." ||
          part === ".." ||
          Buffer.byteLength(part) > MAX_NAME_BYTES,
      )
    ) {
      throw new InvalidKeyError(`Invalid key: ${JSON.stringify(key)}`);
    }
    return parts;
  }

  private objectPath(key: string): string {
    return join(this.objectsDir, ...DiskObjectStore.segments(key));
  }

  private metaPath(key: string): string {
    const parts = DiskObjectStore.segments(key);
    const name = `${parts[parts.length - 1]}.json`;
    parts[parts.length - 1] =
      Buffer.byteLength(name) > MAX_NAME_BYTES
        ? `~${createHash("sha256").update(name).digest("hex")}.json`
        : name;
    return join(this.metaDir, ...parts);
  }

  /** Whether there is room to write, for uploads and the readiness check. */
  async hasRoom(): Promise<boolean> {
    const { bavail, bsize } = await statfs(this.root);
    return bavail * bsize >= this.minFreeBytes;
  }

  /** Throws when the store cannot take a file: no room, or read-only. */
  async assertWritable(): Promise<void> {
    if (!(await this.hasRoom())) throw new DiskFullError("The disk is full");
    const probe = join(this.tmpDir, randomUUID());
    await writeFile(probe, "ok");
    await rm(probe, { force: true });
  }

  /** Move a finished file into place. A removal may take the folder away
   * between the two steps, so it is made once more. */
  private async place(tmp: string, target: string): Promise<void> {
    await mkdir(dirname(target), { recursive: true });
    try {
      await rename(tmp, target);
    } catch (error) {
      if (errorCode(error) !== "ENOENT") throw error;
      await mkdir(dirname(target), { recursive: true });
      await rename(tmp, target);
    }
  }

  /** Put a finished temporary file and its description in place, unless
   * `admit` throws, which it is asked in the key's turn. */
  private async commit(
    key: string,
    tmp: string,
    about: About,
    admit?: (file: string) => Promise<void>,
  ): Promise<void> {
    const metaTmp = join(this.tmpDir, randomUUID());
    try {
      await this.turns.take(key, async () => {
        await admit?.(tmp);
        const { size, mtimeMs, mtime } = await stat(tmp);
        const sidecar: Sidecar = { ...about, size, mtimeMs };
        await writeFile(metaTmp, JSON.stringify(sidecar), { flush: true });
        await this.place(tmp, this.objectPath(key));
        await this.place(metaTmp, this.metaPath(key));
        this.changes.next({ type: "change", key, size, lastModified: mtime });
      });
    } finally {
      await rm(metaTmp, { force: true });
    }
  }

  /** Remove a file's folders that nothing is left in, up to `top`. */
  private async pruneFolders(path: string, top: string): Promise<void> {
    for (let dir = dirname(path); dir !== top; dir = dirname(dir)) {
      try {
        await rmdir(dir);
      } catch {
        return;
      }
    }
  }

  private async readSidecar(key: string): Promise<Sidecar | null> {
    try {
      return JSON.parse(await readFile(this.metaPath(key), "utf8")) as Sidecar;
    } catch {
      return null;
    }
  }

  /**
   * An upload, as a stream, leaves room for the database. What the server
   * itself notes down, such as a deletion mark, may use that room.
   */
  async put(
    key: string,
    body: Buffer | string | Readable,
    contentType?: string,
    metadata?: Record<string, string>,
    admit?: (file: string) => Promise<void>,
  ): Promise<string> {
    DiskObjectStore.segments(key);
    const inMemory = typeof body === "string" || Buffer.isBuffer(body);
    if (!inMemory && !(await this.hasRoom())) {
      throw new DiskFullError("The disk is full");
    }
    const tmp = join(this.tmpDir, randomUUID());
    const hash = createHash("md5");
    try {
      if (inMemory) {
        const bytes = typeof body === "string" ? Buffer.from(body) : body;
        hash.update(bytes);
        await writeFile(tmp, bytes, { flush: true });
      } else {
        body.on("data", (chunk: Buffer) => hash.update(chunk));
        await pipeline(body, createWriteStream(tmp, { flush: true }));
      }
      const etag = `"${hash.digest("hex")}"`;
      await this.commit(key, tmp, { etag, contentType, metadata }, admit);
      return etag;
    } catch (error) {
      if (errorCode(error) === "ENOSPC") {
        throw new DiskFullError("The disk is full");
      }
      throw error;
    } finally {
      await rm(tmp, { force: true });
    }
  }

  /**
   * The same bytes under another key. Objects are replaced whole and never
   * written into, so both keys can share one file on disk.
   */
  async copy(from: string, to: string): Promise<boolean> {
    const source = this.objectPath(from);
    const tmp = join(this.tmpDir, randomUUID());
    try {
      // The bytes and what is said of them are those of one moment.
      const head = await this.turns.take(from, async () => {
        const found = await this.head(from);
        if (found) await link(source, tmp).catch(() => copyFile(source, tmp));
        return found;
      });
      if (!head) return false;
      const { etag, contentType, metadata, blake3 } = head;
      await this.commit(to, tmp, { etag, contentType, metadata, blake3 });
      return true;
    } catch (error) {
      if (errorCode(error) === "ENOENT") return false;
      if (errorCode(error) === "ENOSPC") {
        throw new DiskFullError("The disk is full");
      }
      throw error;
    } finally {
      await rm(tmp, { force: true });
    }
  }

  private async describe(
    key: string,
    info: { size: number; mtimeMs: number; mtime: Date },
  ): Promise<DiskObjectHead> {
    const stored = await this.readSidecar(key);
    const sidecar =
      stored && describes(stored, info.size, info.mtimeMs) ? stored : null;
    return {
      key,
      size: info.size,
      lastModified: info.mtime,
      etag: sidecar?.etag ?? `"${info.size}-${info.mtimeMs}"`,
      // Without its date a client reads the one inside the object.
      contentType: stored?.contentType,
      metadata: sidecar?.metadata,
      blake3: sidecar?.blake3,
    };
  }

  /** Waits for the writes under `prefix` that were let in already. */
  settled(prefix: string): Promise<void> {
    return this.turns.begun(prefix);
  }

  /** The BLAKE3 of an object's bytes, or null when there is none. Counted once:
   * it is kept beside the object, and goes with its copies. */
  async contentHash(key: string): Promise<string | null> {
    const opened = await this.open(key);
    if (!opened) return null;
    const { head, stream } = opened;
    if (head.blake3) {
      stream.destroy();
      return head.blake3;
    }
    const hash = new Blake3();
    for await (const chunk of stream) hash.update(chunk as Buffer);
    const blake3 = hash.hex();
    await this.turns.take(key, () => this.remember({ ...head, blake3 }));
    return blake3;
  }

  private async remember(head: DiskObjectHead): Promise<void> {
    const { key, size, etag, contentType, metadata, blake3 } = head;
    const now = await stat(this.objectPath(key)).catch(() => null);
    const isSame =
      now?.size === size && now.mtime.getTime() === head.lastModified.getTime();
    if (!isSame) return;
    const sidecar: Sidecar = {
      ...{ etag, contentType, metadata, blake3 },
      size,
      mtimeMs: now.mtimeMs,
    };
    const tmp = join(this.tmpDir, randomUUID());
    try {
      await writeFile(tmp, JSON.stringify(sidecar), { flush: true });
      await this.place(tmp, this.metaPath(key));
    } finally {
      await rm(tmp, { force: true });
    }
  }

  async head(key: string): Promise<DiskObjectHead | null> {
    let info: Awaited<ReturnType<typeof stat>>;
    try {
      info = await stat(this.objectPath(key));
    } catch {
      return null;
    }
    return info.isFile() ? this.describe(key, info) : null;
  }

  /** The object's bytes as a stream, with its head; null when absent. The size
   * is that of the file being read, also when a new one replaces it. */
  async open(
    key: string,
  ): Promise<{ head: DiskObjectHead; stream: Readable } | null> {
    let file: Awaited<ReturnType<typeof open>>;
    try {
      file = await open(this.objectPath(key), "r");
    } catch (error) {
      if (error instanceof InvalidKeyError) throw error;
      return null;
    }
    try {
      const info = await file.stat();
      if (!info.isFile()) {
        await file.close();
        return null;
      }
      const head = await this.describe(key, info);
      return { head, stream: file.createReadStream() };
    } catch (error) {
      await file.close();
      throw error;
    }
  }

  async delete(key: string): Promise<boolean> {
    const target = this.objectPath(key);
    const metaTarget = this.metaPath(key);
    return this.turns.take(key, async () => {
      const found = (await this.head(key)) !== null;
      await rm(target, { force: true });
      await rm(metaTarget, { force: true });
      await this.pruneFolders(target, this.objectsDir);
      await this.pruneFolders(metaTarget, this.metaDir);
      if (found) this.changes.next({ type: "delete", key });
      return found;
    });
  }

  /**
   * Keys that start with `prefix` and come after `after`, in the order S3
   * lists them. A folder that cannot hold one is never opened.
   */
  private async *keysAfter(
    prefix: string,
    after: string,
    folder = "",
  ): AsyncGenerator<string> {
    let entries: import("node:fs").Dirent[];
    try {
      entries = await readdir(join(this.objectsDir, folder), {
        withFileTypes: true,
      });
    } catch (error) {
      if (errorCode(error) === "ENOENT") return;
      throw error;
    }
    const keys = entries
      .filter((entry) => entry.isDirectory() || entry.isFile())
      .map((entry) => `${folder}${entry.name}${entry.isDirectory() ? "/" : ""}`)
      .sort();
    for (const key of keys) {
      if (!key.endsWith("/")) {
        if (key.startsWith(prefix) && key > after) yield key;
        continue;
      }
      const mayMatch = key.startsWith(prefix) || prefix.startsWith(key);
      const listedAlready = key < after && !after.startsWith(key);
      if (mayMatch && !listedAlready) {
        yield* this.keysAfter(prefix, after, key);
      }
    }
  }

  /** Every object under `prefix`, in one walk. */
  async listAll(prefix: string): Promise<DiskListResult["objects"]> {
    const { objects } = await this.list(prefix, Number.POSITIVE_INFINITY);
    return objects;
  }

  async list(
    prefix: string,
    maxKeys = 1000,
    continuationToken?: string,
    delimiter?: string,
  ): Promise<DiskListResult> {
    const after = continuationToken
      ? Buffer.from(continuationToken, "base64url").toString("utf8")
      : "";
    const keys: string[] = [];
    const commonPrefixes = new Set<string>();
    let last: string | undefined;
    let isTruncated = false;
    for await (const key of this.keysAfter(prefix, after)) {
      const cut = delimiter ? key.indexOf(delimiter, prefix.length) : -1;
      const common =
        cut >= 0 ? key.slice(0, cut + (delimiter as string).length) : null;
      if (common === null || !commonPrefixes.has(common)) {
        if (keys.length + commonPrefixes.size >= maxKeys) {
          isTruncated = true;
          break;
        }
        if (common === null) keys.push(key);
        else commonPrefixes.add(common);
      }
      last = key;
    }
    return {
      objects: await this.statAll(keys),
      commonPrefixes: [...commonPrefixes],
      isTruncated,
      nextToken:
        isTruncated && last
          ? Buffer.from(last, "utf8").toString("base64url")
          : undefined,
    };
  }

  private async statAll(keys: string[]): Promise<DiskListResult["objects"]> {
    const objects: DiskListResult["objects"] = [];
    for (let at = 0; at < keys.length; at += STAT_CONCURRENCY) {
      const found = await Promise.all(
        keys.slice(at, at + STAT_CONCURRENCY).map(async (key) => {
          const info = await stat(this.objectPath(key)).catch(() => null);
          return info && { key, size: info.size, lastModified: info.mtime };
        }),
      );
      objects.push(...found.filter((object) => object !== null));
    }
    return objects;
  }
}
