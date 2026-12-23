import { randomBytes } from "node:crypto";
import { BadRequestException } from "@nestjs/common";
import { isOtherPassword, type Seal } from "./profile-copy.js";

/** `before` is what a profile had right before a restore. */
export type RestorePointKind = "auto" | "manual" | "before";

/** A copy of a profile's files kept beside the live ones. */
export interface RestorePoint {
  id: string;
  createdAt: string;
  kind: RestorePointKind;
  files: number;
  bytes: number;
  /** The live files were not those of one moment when it was made. */
  incomplete?: boolean;
}

/** What the list says about one, for the live copy there is now. */
export interface OfferedPoint extends RestorePoint {
  /** Absent when the server cannot tell. */
  needsPassword?: boolean;
  otherPassword?: boolean;
}

/** What lies beside its files. Earlier servers wrote the first part only. */
export interface PointRecord extends RestorePoint {
  /** The member who made it. */
  by?: string;
  content?: string;
  seal?: Seal | null;
  /** When a restore last brought it back, or replaced what is in it. */
  heldSince?: string;
}

/** How many of each kind a profile offers. */
const OFFERED_PER_KIND = 3;
/**
 * One more stays, unlisted: earlier apps keep what is there before a restore
 * as a `manual` point, and that must not push out the one being restored.
 */
const KEPT_PER_KIND = OFFERED_PER_KIND + 1;
/** What a restore replaced or brought back stays this long whatever is made
 * after it: the newest so many of a kind, and the first of that time, which is
 * what the profile had before all the others. */
const HELD_MS = 7 * 24 * 60 * 60 * 1000;
const HELD_PER_KIND = 10;
const PROFILE_ROOT = /^profiles\/[\w-]{1,128}\/$/;
/** Its UTC time, then a short random part, so ids sort by age. */
const POINT_ID = /^\d{8}T\d{6}Z-[0-9a-f]{4}$/;

export function profileRootOf(value: unknown): string {
  if (typeof value !== "string" || !PROFILE_ROOT.test(value)) {
    throw new BadRequestException({ code: "SNAPSHOT_INVALID" });
  }
  return value;
}

export function isPointId(value: unknown): value is string {
  return typeof value === "string" && POINT_ID.test(value);
}

export function pointIdOf(value: unknown): string {
  if (!isPointId(value)) {
    throw new BadRequestException({ code: "SNAPSHOT_INVALID" });
  }
  return value;
}

/** A kind this server does not know is one somebody asked for. */
export function kindOf(value: unknown): RestorePointKind {
  return value === "auto" || value === "before" ? value : "manual";
}

export function newPointId(at: Date): string {
  const stamp = at.toISOString().replace(/[-:]|\.\d+/g, "");
  return `${stamp}-${randomBytes(2).toString("hex")}`;
}

/** When a point was begun, as its id says. */
export function begunAt(id: string): number {
  return Date.parse(
    id.replace(
      /^(\d{4})(\d\d)(\d\d)T(\d\d)(\d\d)(\d\d)Z.*$/,
      "$1-$2-$3T$4:$5:$6Z",
    ),
  );
}

export function offered(
  point: PointRecord,
  live: Seal | null | undefined,
): OfferedPoint {
  const { id, createdAt, kind, files, bytes, incomplete, seal } = point;
  return {
    id,
    createdAt,
    kind,
    files,
    bytes,
    incomplete,
    needsPassword: seal === undefined ? undefined : seal !== null,
    otherPassword: isOtherPassword(seal, live) || undefined,
  };
}

function heldSince(point: PointRecord): string | undefined {
  return (
    point.heldSince ?? (point.kind === "before" ? point.createdAt : undefined)
  );
}

/** Newest first, by what `time` says; those it says nothing of are left out. */
function newestBy(
  points: PointRecord[],
  time: (point: PointRecord) => string | undefined,
): PointRecord[] {
  return points
    .filter((point) => time(point) !== undefined)
    .toSorted((a, b) => Date.parse(time(b) ?? "") - Date.parse(time(a) ?? ""));
}

/** Which of a profile's points stay, and which of them the list shows. */
export class PointsKept {
  /** `makerOf` is the member a point counts for, undefined for nobody's. */
  constructor(
    private readonly points: PointRecord[],
    private readonly makerOf: (point: PointRecord) => string | undefined,
  ) {}

  isOffered(point: PointRecord): boolean {
    return this.isAmongNewest(point, OFFERED_PER_KIND);
  }

  isKept(point: PointRecord): boolean {
    return this.isAmongNewest(
      point,
      point.kind === "before" ? OFFERED_PER_KIND : KEPT_PER_KIND,
    );
  }

  private isAmongNewest(point: PointRecord, count: number): boolean {
    return this.isHeld(point) || this.rank(point) < count;
  }

  private isHeld(point: PointRecord): boolean {
    const held = this.points.filter((other) => {
      const since = other.kind === point.kind && heldSince(other);
      return since && Date.now() - Date.parse(since) <= HELD_MS;
    });
    const first = newestBy(held, ({ createdAt }) => createdAt).at(-1);
    const newest = newestBy(held, heldSince).slice(0, HELD_PER_KIND);
    return point === first || newest.includes(point);
  }

  /** How many newer ones there are. What a restore replaced is the profile's,
   * the rest counts for whoever made it: nobody pushes out another's. */
  private rank(point: PointRecord): number {
    const sameKind = this.points.filter(({ kind }) => kind === point.kind);
    if (point.kind === "before") {
      return newestBy(sameKind, heldSince).indexOf(point);
    }
    const maker = this.makerOf(point);
    return newestBy(
      sameKind.filter((other) => this.makerOf(other) === maker),
      ({ createdAt }) => createdAt,
    ).indexOf(point);
  }
}
