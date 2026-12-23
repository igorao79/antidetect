import { isPointId, profileRootOf } from "./restore-point-record.js";
import type { StoredObjects } from "./stored-objects.js";

/** What a restore puts in place, noted for one that breaks off. */
export interface Restore {
  /** The caller's namespace. */
  scope: string;
  root: string;
  id: string;
  /** Null when it is sealed and only the app can write it. */
  manifest: string | null;
  /** The point with the files that were there. */
  before?: string;
  /** The manifest that was there, in base64: a sealed one is no text. The one
   * in `before` can be older, when a point had the same files already. */
  replaced?: string;
}

/** The restores that have begun and not ended, one note per profile. */
const RESTORING = "snapshots/restoring/";
/** When each profile was last restored. */
const RESTORED = "snapshots/restored/";

function noteOf(text: string | null): Restore | null {
  try {
    const { scope, root, id, manifest, before, replaced } = JSON.parse(
      text ?? "",
    );
    if (!/^((users|teams)\/[^/]+\/)?$/.test(scope) || !isPointId(id)) {
      return null;
    }
    return {
      scope,
      root: profileRootOf(root),
      id,
      manifest: typeof manifest === "string" ? manifest : null,
      before: isPointId(before) ? before : undefined,
      replaced: typeof replaced === "string" ? replaced : undefined,
    };
  } catch {
    return null;
  }
}

interface Known {
  /** In milliseconds, each later than the one before; 0 for never. */
  last: number;
  unfinished: Restore | null;
}

/**
 * What the server remembers of the restores of each profile, by its live
 * folder: the time of the last one, which upload links are held against, and
 * the one that broke off. In memory once it was asked for, and in the storage
 * for the next start.
 */
export class RestoreNotes {
  private readonly known = new Map<string, Known>();

  constructor(private readonly objects: StoredObjects) {}

  private keyOf(folder: string, live: string): string {
    return `${folder}${encodeURIComponent(live)}`;
  }

  get(live: string): Known | undefined {
    return this.known.get(live);
  }

  async load(live: string): Promise<Known> {
    const [last, note] = await Promise.all([
      this.objects.text(this.keyOf(RESTORED, live)),
      this.objects.text(this.keyOf(RESTORING, live)),
    ]);
    // A restore that began meanwhile knows better.
    const known = this.known.get(live) ?? {
      last: Number(last) || 0,
      unfinished: noteOf(note),
    };
    this.known.set(live, known);
    return known;
  }

  /** The time of a restore that begins now. From here on every upload link
   * given out before is an old one. */
  async raise(live: string, floor: number): Promise<number> {
    const { last } = await this.load(live);
    const at = Math.max(Date.now(), last + 1, floor + 1);
    this.known.set(live, { last: at, unfinished: null });
    await this.objects.write(this.keyOf(RESTORED, live), String(at));
    return at;
  }

  async begin(live: string, restore: Restore): Promise<void> {
    await this.objects.write(
      this.keyOf(RESTORING, live),
      JSON.stringify(restore),
    );
    this.setUnfinished(live, restore);
  }

  async end(live: string): Promise<void> {
    await this.objects.delete([this.keyOf(RESTORING, live)]);
    this.setUnfinished(live, null);
  }

  private setUnfinished(live: string, unfinished: Restore | null): void {
    const last = this.known.get(live)?.last ?? 0;
    this.known.set(live, { last, unfinished });
  }

  /** The live folders with a note. One that says nothing is removed. */
  async unfinished(): Promise<string[]> {
    const found: string[] = [];
    for (const { key } of await this.objects.list(RESTORING)) {
      const note = noteOf(await this.objects.text(key));
      if (note) found.push(`${note.scope}${note.root}`);
      else await this.objects.delete([key]);
    }
    return found;
  }

  /** The profile left the server. */
  async forget(live: string): Promise<void> {
    await this.objects.delete([
      this.keyOf(RESTORING, live),
      this.keyOf(RESTORED, live),
    ]);
    this.known.set(live, { last: 0, unfinished: null });
  }
}
