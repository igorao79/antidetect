import type {
  CookieFile,
  CookieFileItem,
  CookieFileMatch,
  CookieWriteMode,
} from "@/types";

const MEGABYTE = 1024 * 1024;

/** The same limits `cookie_files.rs` holds, checked before a file is read. */
export const COOKIE_FILE_LIMITS = {
  files: 500,
  fileBytes: 8 * MEGABYTE,
  totalBytes: 64 * MEGABYTE,
} as const;

/** What a file chooser offers; the content decides what a file is. */
export const COOKIE_FILE_ACCEPT = ".txt,.json,.cookies";

export type CookieFileRefusal = "tooLarge" | "tooMany" | "totalTooLarge";

export interface LoadedCookieFile extends CookieFile {
  id: string;
  bytes: number;
}

/** One line of the matching table. */
export interface CookieFileRow {
  id: string;
  fileId: string;
  match: CookieFileMatch;
  /** Content to import: the file's, or what the match gives in its place. */
  content: string;
}

/** Profiles the person picked themselves; `null` is "skip this file". */
export type CookieFileChoices = Readonly<Record<string, string | null>>;

/** Why nothing, or not quite what the table shows, will be imported. */
export type CookieFileProblem =
  | "noCookies"
  | "noSite"
  | "allExpired"
  | "blocked"
  | "noMatch"
  | "severalProfiles"
  | "severalFiles"
  | "notSelected"
  | "similarName"
  | "sharedProfile"
  | "filledProfile"
  | "filledProfileReplace"
  | "clearsOnClose";

/** Problems that need a look rather than keep the profile from its cookies. */
const WARNINGS: ReadonlySet<CookieFileProblem> = new Set([
  "similarName",
  "sharedProfile",
  "filledProfile",
  "filledProfileReplace",
  "clearsOnClose",
]);

export interface RowSurroundings {
  choices: CookieFileChoices;
  includeExpired: boolean;
  mode: CookieWriteMode;
  /** How many rows go to each profile. */
  filesPerProfile: ReadonlyMap<string, number>;
  /** Profiles that got cookies from files imported before these. */
  filledProfiles: ReadonlySet<string>;
  /** Whether the profile takes no cookies right now. */
  isBlocked: (profileId: string) => boolean;
  clearsOnClose: (profileId: string) => boolean;
}

/** Why a file cannot join the ones already loaded, or null when it can. */
export function refusalFor(
  bytes: number,
  loaded: { count: number; bytes: number },
): CookieFileRefusal | null {
  if (bytes > COOKIE_FILE_LIMITS.fileBytes) return "tooLarge";
  if (loaded.count >= COOKIE_FILE_LIMITS.files) return "tooMany";
  if (loaded.bytes + bytes > COOKIE_FILE_LIMITS.totalBytes) {
    return "totalTooLarge";
  }
  return null;
}

/** The files to add, without those already in the list word for word. */
export function withoutRepeats<T extends Pick<CookieFile, "name" | "content">>(
  loaded: readonly Pick<CookieFile, "name" | "content">[],
  incoming: readonly T[],
): T[] {
  const known = new Set(loaded.map((file) => `${file.name}\n${file.content}`));
  return incoming.filter((file) => {
    const key = `${file.name}\n${file.content}`;
    if (known.has(key)) return false;
    known.add(key);
    return true;
  });
}

export function toRows(
  files: readonly LoadedCookieFile[],
  matches: readonly CookieFileMatch[],
): CookieFileRow[] {
  return matches.flatMap((match) => {
    const file = files[match.file];
    if (!file) return [];
    return [
      {
        id: `${file.id}:${match.name}`,
        fileId: file.id,
        match,
        content: match.content ?? file.content,
      },
    ];
  });
}

/**
 * What is left once some rows are imported. A file goes with its last row; one
 * that stays remembers its imported rows, so they no longer count in a match.
 */
export function afterImport(
  files: readonly LoadedCookieFile[],
  rows: readonly CookieFileRow[],
  imported: ReadonlySet<string>,
): { files: LoadedCookieFile[]; rows: CookieFileRow[] } {
  const remaining = rows.filter((row) => !imported.has(row.id));
  const waiting = new Set(remaining.map((row) => row.fileId));
  return {
    rows: remaining,
    files: files
      .filter((file) => waiting.has(file.id))
      .map((file) => ({
        ...file,
        imported: [
          ...file.imported,
          ...rows
            .filter((row) => row.fileId === file.id && imported.has(row.id))
            .map((row) => row.match.name),
        ],
      })),
  };
}

/** The profile a row shows: the person's choice, or else the match. */
export function profileOf(
  row: CookieFileRow,
  choices: CookieFileChoices,
): string | null {
  const choice = choices[row.id];
  return choice === undefined ? row.match.profileId : choice;
}

/** Whether a row waits for a yes: its profile only has a similar name. */
export function isUnconfirmed(
  row: CookieFileRow,
  choices: CookieFileChoices,
): boolean {
  return (
    row.match.approximate &&
    row.match.cookies > 0 &&
    choices[row.id] === undefined
  );
}

/** The choices with every similar match agreed to. */
export function acceptSimilar(
  rows: readonly CookieFileRow[],
  choices: CookieFileChoices,
): CookieFileChoices {
  const accepted = rows
    .filter((row) => isUnconfirmed(row, choices))
    .map((row) => [row.id, row.match.profileId] as const);
  return { ...choices, ...Object.fromEntries(accepted) };
}

/**
 * The rows with those that wait for the person on top: a similar name first,
 * then no profile yet. The rest keep the order of the files, and so do files
 * of profiles outside the selection, which need nothing.
 */
export function undecidedFirst(
  rows: readonly CookieFileRow[],
  choices: CookieFileChoices,
): CookieFileRow[] {
  const rank = (row: CookieFileRow) => {
    if (isUnconfirmed(row, choices)) return 0;
    const isOpen =
      row.match.cookies > 0 &&
      row.match.unresolved !== null &&
      row.match.unresolved !== "notSelected" &&
      choices[row.id] === undefined;
    return isOpen ? 1 : 2;
  };
  return [...rows].sort((a, b) => rank(a) - rank(b));
}

/** Cookies of the row that would be written. */
export function cookiesToWrite(
  match: Pick<CookieFileMatch, "cookies" | "expired">,
  includeExpired: boolean,
): number {
  return includeExpired ? match.cookies : match.cookies - match.expired;
}

/** Whether a row has a profile the person agrees with and something to write. */
function isSettled(
  row: CookieFileRow,
  {
    choices,
    includeExpired,
  }: Pick<RowSurroundings, "choices" | "includeExpired">,
): boolean {
  return (
    profileOf(row, choices) !== null &&
    !isUnconfirmed(row, choices) &&
    cookiesToWrite(row.match, includeExpired) > 0
  );
}

export function filesPerProfile(
  rows: readonly CookieFileRow[],
  around: Pick<RowSurroundings, "choices" | "includeExpired">,
): Map<string, number> {
  const counts = new Map<string, number>();
  for (const row of rows) {
    const profileId = profileOf(row, around.choices);
    if (profileId !== null && isSettled(row, around)) {
      counts.set(profileId, (counts.get(profileId) ?? 0) + 1);
    }
  }
  return counts;
}

/** What to say about the profile a row goes to. */
function profileProblems(
  row: CookieFileRow,
  profileId: string,
  around: RowSurroundings,
): CookieFileProblem[] {
  const settled = isSettled(row, around);
  const shared = (around.filesPerProfile.get(profileId) ?? 0) > 1;
  const filled: CookieFileProblem =
    around.mode === "merge" ? "filledProfile" : "filledProfileReplace";
  const found: [CookieFileProblem, boolean][] = [
    ["blocked", around.isBlocked(profileId)],
    ["allExpired", cookiesToWrite(row.match, around.includeExpired) === 0],
    ["similarName", isUnconfirmed(row, around.choices)],
    ["sharedProfile", settled && shared],
    [filled, settled && around.filledProfiles.has(profileId)],
    ["clearsOnClose", around.clearsOnClose(profileId)],
  ];
  return found.filter(([, applies]) => applies).map(([problem]) => problem);
}

/**
 * Everything to say about a row, the most serious first. A file the person
 * chose to skip has nothing left to say.
 */
export function problemsOf(
  row: CookieFileRow,
  around: RowSurroundings,
): CookieFileProblem[] {
  const { match } = row;
  if (match.cookies === 0) {
    const noSite = match.issues.some((issue) => issue.code === "SITE_REQUIRED");
    return [noSite ? "noSite" : "noCookies"];
  }
  const profileId = profileOf(row, around.choices);
  if (profileId !== null) return profileProblems(row, profileId, around);
  const isSkipped = around.choices[row.id] === null;
  return isSkipped || match.unresolved === null ? [] : [match.unresolved];
}

export function isWarning(problem: CookieFileProblem): boolean {
  return WARNINGS.has(problem);
}

/** The rows an import takes, which leaves out every profile shown as blocked. */
export function rowsToImport(
  rows: readonly CookieFileRow[],
  around: Pick<RowSurroundings, "choices" | "includeExpired" | "isBlocked">,
): CookieFileRow[] {
  return rows.filter((row) => {
    const profileId = profileOf(row, around.choices);
    return (
      profileId !== null &&
      isSettled(row, around) &&
      !around.isBlocked(profileId)
    );
  });
}

/** How many profiles get cookies, which is what the import button says. */
export function profilesOf(
  rows: readonly CookieFileRow[],
  choices: CookieFileChoices,
): number {
  return new Set(rows.map((row) => profileOf(row, choices))).size;
}

/** How many sites these rows write cookies of, and a replace clears first. */
export function sitesToWrite(
  rows: readonly CookieFileRow[],
  includeExpired: boolean,
): number {
  const sites = rows.flatMap(({ match }) => {
    if (includeExpired) return match.sites;
    const expired = new Set(match.expiredSites);
    return match.sites.filter((site) => !expired.has(site));
  });
  return new Set(sites).size;
}

/**
 * Stop the import under way. One just started may still be handing its files
 * over, with nothing to stop yet, so ask until it stops or is over.
 */
export async function stopRun(
  cancel: () => Promise<boolean>,
  isRunning: () => boolean,
  pause: () => Promise<void>,
): Promise<void> {
  while (isRunning() && !(await cancel())) await pause();
}

export function toItems(
  rows: readonly CookieFileRow[],
  choices: CookieFileChoices,
): CookieFileItem[] {
  return rows.flatMap((row) => {
    const profileId = profileOf(row, choices);
    return profileId === null
      ? []
      : [{ name: row.match.name, content: row.content, profileId }];
  });
}

export interface ProfileChoices<T> {
  shown: T[];
  /** Profiles the search also finds and the list leaves out. */
  hidden: number;
}

/**
 * The profiles a picker lists: those the file may belong to first, the rest by
 * name, only as many as a list can show at once.
 */
export function profileChoices<T extends { id: string; name: string }>(
  profiles: readonly T[],
  candidates: readonly string[],
  query: string,
  limit: number,
): ProfileChoices<T> {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const rank = new Map(candidates.map((id, index) => [id, index]));
  const found = profiles
    .filter((profile) => {
      const name = profile.name.toLowerCase();
      return words.every((word) => name.includes(word));
    })
    .sort(
      (a, b) =>
        (rank.get(a.id) ?? candidates.length) -
          (rank.get(b.id) ?? candidates.length) ||
        a.name.localeCompare(b.name, undefined, {
          numeric: true,
          sensitivity: "base",
        }),
    );
  return {
    shown: found.slice(0, limit),
    hidden: Math.max(0, found.length - limit),
  };
}
