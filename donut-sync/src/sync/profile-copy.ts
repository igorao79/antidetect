import { createHash } from "node:crypto";
import type { DiskObjectStore } from "../storage/disk-object-store.js";
import type { StoredObject, StoredObjects } from "./stored-objects.js";

export const MANIFEST = "manifest.json";
/** What the app writes beside a profile's files when a password seals them
 * (`profile/encryption.rs`, `profile/seal_salt.rs`). */
const PASSWORD_MARK = "profile/.donut-pw-verify";
const SALT = ".donut-pw-salt";

interface ManifestFile {
  path: string;
  size: number;
  hash: string;
}

/** The password a copy is sealed with, by the salt that belongs to it. */
export interface Seal {
  salt?: string;
  setAt?: number;
}

/** A profile's files in one folder: the live ones, or a restore point's. */
export interface ProfileCopy {
  folder: string;
  manifest: string | null;
  /** The manifest among the stored objects. */
  manifestObject?: StoredObject;
  files: StoredObject[];
  /** What the manifest names; null when only the app can read it. */
  named: ManifestFile[] | null;
  /** The same for the same files, wherever and whenever they were put. */
  content: string;
  /** Null without a password, undefined when the server cannot tell. */
  seal?: Seal | null;
}

function parsed(text: string | null): Record<string, unknown> | null {
  try {
    const value: unknown = JSON.parse(text ?? "");
    return value && typeof value === "object"
      ? (value as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

function filesNamedIn(manifest: string | null): ManifestFile[] | null {
  const files = parsed(manifest)?.files;
  return Array.isArray(files) ? (files as ManifestFile[]) : null;
}

/** The restore a manifest says its copy goes back to. */
export function restoreNamedIn(manifest: string | null): number | undefined {
  const at = parsed(manifest)?.restoredAt;
  return typeof at === "number" ? at : undefined;
}

function digest(entries: Array<[name: string, mark: unknown]>): string {
  const sorted = entries.toSorted(([a], [b]) => (a < b ? -1 : 1));
  return createHash("sha256").update(JSON.stringify(sorted)).digest("hex");
}

export function isOtherPassword(
  a: Seal | null | undefined,
  b: Seal | null | undefined,
): boolean {
  if (!a?.salt || !b?.salt) return false;
  // Two devices may write the salt file with its date and without.
  const otherTime = a.setAt && b.setAt && a.setAt !== b.setAt;
  return a.salt !== b.salt || Boolean(otherTime);
}

/** Reads copies of profiles, and tells whether they are what they say. */
export class ProfileCopies {
  constructor(
    private readonly objects: StoredObjects,
    private readonly disk?: DiskObjectStore,
  ) {}

  async read(folder: string): Promise<ProfileCopy> {
    const [manifest, listed] = await Promise.all([
      this.objects.text(`${folder}${MANIFEST}`),
      this.objects.list(folder),
    ]);
    const files = listed.filter(({ key }) => key.startsWith(`${folder}files/`));
    const named = filesNamedIn(manifest);
    return {
      folder,
      manifest,
      manifestObject: listed.find(({ key }) => key === `${folder}${MANIFEST}`),
      files,
      named,
      content: named
        ? digest(named.map(({ path, hash }) => [path, hash]))
        : await this.contentByStorage(folder, files),
      seal: named ? await this.sealOf(folder, named) : undefined,
    };
  }

  /** Without a manifest the server can read, the stored bytes tell. */
  private async contentByStorage(
    folder: string,
    files: StoredObject[],
  ): Promise<string> {
    const marks: Array<[string, unknown]> = [];
    for (const { key, etag } of files) {
      marks.push([
        key.slice(folder.length),
        etag ?? (await this.objects.etag(key)),
      ]);
    }
    return digest(marks);
  }

  private async sealOf(
    folder: string,
    named: ManifestFile[],
  ): Promise<Seal | null> {
    if (!named.some(({ path }) => path === PASSWORD_MARK)) return null;
    const kept = parsed(await this.objects.text(`${folder}files/${SALT}`));
    return {
      salt: typeof kept?.salt === "string" ? kept.salt : undefined,
      setAt: typeof kept?.set_at === "number" ? kept.set_at : undefined,
    };
  }

  /**
   * Whether every file is the one the manifest names. A device uploads the
   * manifest last, so between a broken upload and the next one they differ.
   * On S3, where the bytes are not read, nothing may be newer than it either.
   */
  async isWhole(copy: ProfileCopy): Promise<boolean> {
    const { manifestObject } = copy;
    if (!manifestObject) return false;
    return this.hasNamedFiles(copy, manifestObject.writtenAt);
  }

  /**
   * Whether the files the manifest names are all there: on disk with their
   * hash, on S3 with their size and written by then. True when the server
   * cannot read the manifest.
   */
  async hasNamedFiles(
    { folder, files, named }: ProfileCopy,
    writtenBy = Number.POSITIVE_INFINITY,
  ): Promise<boolean> {
    const stored = new Map(files.map((file) => [file.key, file]));
    for (const { path, size, hash } of named ?? []) {
      const key = `${folder}files/${path}`;
      const file = stored.get(key);
      if (!file) return false;
      const isIt = this.disk
        ? (await this.disk.contentHash(key)) === hash
        : file.size === size && file.writtenAt <= writtenBy;
      if (!isIt) return false;
    }
    return true;
  }

  /** Whether nothing was written to the folder since `copy` was read. */
  async isUnchanged(copy: ProfileCopy): Promise<boolean> {
    const marks = ({ manifestObject, files }: ProfileCopy) =>
      JSON.stringify([manifestObject, ...files]);
    return marks(copy) === marks(await this.read(copy.folder));
  }
}
