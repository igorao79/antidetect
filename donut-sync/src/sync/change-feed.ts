import {
  HeadObjectCommand,
  ListObjectsV2Command,
  type S3Client,
} from "@aws-sdk/client-s3";
import type { Logger } from "@nestjs/common";
import {
  bufferTime,
  catchError,
  exhaustMap,
  filter,
  from,
  interval,
  map,
  mergeMap,
  Observable,
  of,
  startWith,
} from "rxjs";
import type {
  DiskChange,
  DiskObjectStore,
} from "../storage/disk-object-store.js";
import type { SubscribeEventDto } from "./dto/sync.dto.js";

/** An object whose ETag changes with every write to its scope. */
export const MANIFEST_KEY = ".donut-sync-manifest";

/** The folders an app acts on when something in them changes: the ones
 * `handle_event` in the app's `sync/subscription.rs` knows. */
export const WATCHED_FOLDERS = [
  "profiles/",
  "proxies/",
  "groups/",
  "vpns/",
  "extensions/",
  "extension_groups/",
  "statuses/",
  "templates/",
  "tombstones/",
] as const;

/**
 * With S3 the manifest changes when an upload's link is given out, and the
 * upload itself may land later. A change is looked for again after these.
 */
const LATE_UPLOAD_CHECKS_MS = [30_000, 120_000];

/** A key as the app names it, or null for one nobody is told about. */
function announcedKey(scopes: string[], key: string): string | null {
  const scope = scopes.find((candidate) => key.startsWith(candidate));
  if (scope === undefined) return null;
  const relative = key.slice(scope.length);
  return WATCHED_FOLDERS.some((folder) => relative.startsWith(folder))
    ? relative
    : null;
}

function toEvent(
  scopes: string[],
  change: DiskChange,
): SubscribeEventDto | null {
  const key = announcedKey(scopes, change.key);
  if (key === null) return null;
  return change.type === "delete"
    ? { type: "delete", key }
    : {
        type: "change",
        key,
        lastModified: change.lastModified.toISOString(),
        size: change.size,
      };
}

/** The last event of each key: an upload of a profile writes hundreds. */
function latestOfEach(events: SubscribeEventDto[]): SubscribeEventDto[] {
  return [...new Map(events.map((event) => [event.key, event])).values()];
}

/**
 * Changes on disk storage: everything there is once, then each write and
 * removal as the store makes it, gathered for `batchMs`. Nothing is read again.
 */
export function diskChanges(
  store: DiskObjectStore,
  scopes: string[],
  batchMs: number,
  logger: Logger,
): Observable<SubscribeEventDto> {
  const live = store.changes.pipe(
    map((change) => toEvent(scopes, change)),
    filter((event) => event !== null),
    bufferTime(batchMs),
    mergeMap((events) => from(latestOfEach(events))),
  );
  return new Observable<SubscribeEventDto>((subscriber) => {
    // What changes while the first listing is read is told after it.
    let waiting: SubscribeEventDto[] | null = [];
    const subscription = live.subscribe((event) => {
      if (waiting) waiting.push(event);
      else subscriber.next(event);
    });
    const listEverything = async () => {
      for (const scope of scopes) {
        for (const folder of WATCHED_FOLDERS) {
          for (const object of await store.listAll(`${scope}${folder}`)) {
            const event = toEvent(scopes, { type: "change", ...object });
            if (event) subscriber.next(event);
          }
        }
      }
      for (const event of waiting ?? []) subscriber.next(event);
      waiting = null;
    };
    listEverything().catch((error: unknown) => {
      // The app connects again and gets the listing then.
      logger.error(`Listing for a subscriber failed: ${String(error)}`);
      subscriber.complete();
    });
    return () => subscription.unsubscribe();
  });
}

export function isMissing(error: unknown): boolean {
  const { name, $metadata } = (error ?? {}) as {
    name?: string;
    $metadata?: { httpStatusCode?: number };
  };
  return (
    name === "NotFound" ||
    name === "NoSuchKey" ||
    $metadata?.httpStatusCode === 404
  );
}

/**
 * Changes on S3 storage, found by asking: one HEAD per scope each time, and a
 * full listing only when the scope's manifest changed. A failed poll is
 * forgotten whole, so the next one finds the same change again.
 */
export function polledChanges(
  s3: S3Client,
  bucket: string,
  scopes: string[],
  pollMs: number,
  logger: Logger,
): Observable<SubscribeEventDto> {
  let etags = new Map<string, string | undefined>();
  let known: Map<string, string> | null = null;
  let lateChecks: number[] = [];
  let failing = false;

  const manifestEtag = async (scope: string) => {
    try {
      const head = await s3.send(
        new HeadObjectCommand({
          Bucket: bucket,
          Key: `${scope}${MANIFEST_KEY}`,
        }),
      );
      return head.ETag;
    } catch (error) {
      if (isMissing(error)) return undefined;
      throw error;
    }
  };

  const listEverything = async () => {
    const found = new Map<string, SubscribeEventDto>();
    for (const scope of scopes) {
      let token: string | undefined;
      do {
        const page = await s3.send(
          new ListObjectsV2Command({
            Bucket: bucket,
            Prefix: scope,
            MaxKeys: 1000,
            ContinuationToken: token,
          }),
        );
        for (const object of page.Contents ?? []) {
          const key = object.Key && announcedKey(scopes, object.Key);
          if (!key) continue;
          found.set(key, {
            type: "change",
            key,
            lastModified: object.LastModified?.toISOString() ?? "",
            size: object.Size ?? 0,
          });
        }
        token = page.NextContinuationToken;
      } while (token);
    }
    return found;
  };

  const poll = async (): Promise<SubscribeEventDto[]> => {
    const now = Date.now();
    const current = new Map<string, string | undefined>();
    for (const scope of scopes) current.set(scope, await manifestEtag(scope));
    const changed = scopes.some((s) => current.get(s) !== etags.get(s));
    const due = lateChecks.some((at) => at <= now);
    if (known && !changed && !due) return [];

    const found = await listEverything();
    const before = known ?? new Map<string, string>();
    const events = [...found.values()].filter(
      (event) => before.get(event.key as string) !== event.lastModified,
    );
    for (const key of before.keys()) {
      if (!found.has(key)) events.push({ type: "delete", key });
    }
    known = new Map(
      [...found].map(([key, event]) => [key, event.lastModified ?? ""]),
    );
    etags = current;
    lateChecks = changed
      ? LATE_UPLOAD_CHECKS_MS.map((delay) => now + delay)
      : lateChecks.filter((at) => at > now);
    return events;
  };

  return interval(pollMs).pipe(
    startWith(0),
    // A listing slower than the interval is waited for, never dropped.
    exhaustMap(() =>
      from(poll()).pipe(
        map((events) => {
          failing = false;
          return events;
        }),
        catchError((error: unknown) => {
          if (!failing) logger.error(`Change poll failed: ${String(error)}`);
          failing = true;
          return of([] as SubscribeEventDto[]);
        }),
      ),
    ),
    mergeMap((events) => from(events)),
  );
}
