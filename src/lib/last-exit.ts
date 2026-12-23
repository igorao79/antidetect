/**
 * Where profiles came out last time (`profile/last_exit.rs`), and what a
 * notice says when one comes out in another country. Pure, so `node --test`
 * reads it directly.
 */

export interface LastExit {
  ip: string;
  /** ISO 3166 code in capitals; `null` when the address has no known place. */
  country: string | null;
  timezone: string | null;
  /** Unix seconds. */
  at: number;
  proxy_id: string | null;
  vpn_id: string | null;
}

export interface ProfileExits {
  last: LastExit;
  /** The exit before it, of the launch before or before an IP change. */
  previous: LastExit | null;
  /** The country of the exit before, while the change is marked. */
  changed_from: string | null;
}

/** By profile id. */
export type LastExits = Readonly<Record<string, ProfileExits>>;

export interface LastExitEvent {
  profile_id: string;
  exits: ProfileExits;
  /** The profile has just moved to another country: tell the person. */
  warn: boolean;
}

export interface CountryChange {
  from: string;
  to: string;
}

/** How long a notice waits for more profiles that move together. */
export const EXIT_CHANGE_GROUP_WINDOW_MS = 3000;
/** Names a grouped notice spells out before "and N more". */
export const EXIT_CHANGE_MAX_NAMES = 5;

/**
 * Whether a profile's browser is out at `exit` now. The exit of a launch may
 * become known a while after its browser is up, and until then the last one
 * is of an earlier launch.
 */
export function isCurrentExit(
  exit: LastExit,
  running: boolean,
  lastLaunch: number | null | undefined,
): boolean {
  return running && exit.at >= (lastLaunch ?? 0);
}

/** The marked change of country, until it is dismissed or undone. */
export function countryChange(
  exits: ProfileExits | undefined,
): CountryChange | null {
  if (!exits?.changed_from || !exits.last.country) return null;
  return { from: exits.changed_from, to: exits.last.country };
}

export type ExitChangeNotice =
  | ({ kind: "one"; ids: string[]; name: string } & CountryChange)
  | {
      kind: "many";
      ids: string[];
      names: string[];
      more: number;
      /** The change, when every profile made the same one. */
      change: CountryChange | null;
    };

/**
 * One notice for all `changes`. A profile deleted meanwhile is left out;
 * `null` when none is left.
 */
export function exitChangeNotice(
  changes: ReadonlyMap<string, CountryChange>,
  profiles: readonly { id: string; name: string }[],
): ExitChangeNotice | null {
  const moved = profiles.flatMap(({ id, name }) => {
    const change = changes.get(id);
    return change ? [{ id, name, change }] : [];
  });
  if (moved.length === 0) return null;
  const ids = moved.map(({ id }) => id);
  const [{ name, change }] = moved;
  if (moved.length === 1) return { kind: "one", ids, name, ...change };
  const same = moved.every(
    (other) =>
      other.change.from === change.from && other.change.to === change.to,
  );
  return {
    kind: "many",
    ids,
    names: moved.slice(0, EXIT_CHANGE_MAX_NAMES).map((other) => other.name),
    more: Math.max(0, moved.length - EXIT_CHANGE_MAX_NAMES),
    change: same ? change : null,
  };
}

function calendarDay(date: Date): number {
  return Date.UTC(date.getFullYear(), date.getMonth(), date.getDate());
}

/**
 * "yesterday" and "14:20", or "16 Dec" and "14:20" for an earlier day, in the
 * given language and this computer's time zone. Both times are Unix seconds.
 */
export function exitMoment(
  at: number,
  now: number,
  language: string,
): { day: string; time: string } {
  const then = new Date(at * 1000);
  const today = new Date(now * 1000);
  const daysAgo = Math.round(
    (calendarDay(today) - calendarDay(then)) / 86_400_000,
  );
  const time = new Intl.DateTimeFormat(language, {
    timeStyle: "short",
  }).format(then);
  if (daysAgo === 0 || daysAgo === 1) {
    const relative = new Intl.RelativeTimeFormat(language, { numeric: "auto" });
    return { day: relative.format(-daysAgo, "day"), time };
  }
  const day = new Intl.DateTimeFormat(language, {
    day: "numeric",
    month: "short",
    ...(then.getFullYear() === today.getFullYear() ? {} : { year: "numeric" }),
  }).format(then);
  return { day, time };
}
