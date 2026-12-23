import {
  type PointRecord,
  PointsKept,
  type RestorePointKind,
} from "./restore-point-record.js";

const DAY = 24 * 60 * 60 * 1000;
const ago = (days: number) => new Date(Date.now() - days * DAY).toISOString();

function point(
  kind: RestorePointKind,
  daysOld: number,
  more: Partial<PointRecord> = {},
): PointRecord {
  return {
    id: `${kind}-${daysOld}`,
    createdAt: ago(daysOld),
    kind,
    files: 1,
    bytes: 1,
    ...more,
  };
}

function idsKept(points: PointRecord[]): string[] {
  const kept = new PointsKept(points, ({ by }) => by);
  return points.filter((one) => kept.isKept(one)).map(({ id }) => id);
}

describe("which restore points stay", () => {
  it("what a restore replaced, for a week: the newest ten and the first", () => {
    const days = Array.from({ length: 13 }, (_, n) => 1 + n / 10);
    const keptBefore = days.map((day) => point("before", day));
    const ids = keptBefore.map(({ id }) => id);
    expect(idsKept(keptBefore)).toEqual([...ids.slice(0, 10), ids[12]]);
    // What came before all of them stays the first when it is replaced again.
    const again = point("before", 6, { heldSince: ago(3) });
    expect(idsKept([...keptBefore, again])).toEqual([
      ...ids.slice(0, 10),
      again.id,
    ]);
    // Its week over, the next one is the first.
    expect(idsKept([...keptBefore, point("before", 8)])).toEqual([
      ...ids.slice(0, 10),
      ids[12],
    ]);
  });

  it("the newest three of those that are older", () => {
    const keptBefore = [8, 9, 10, 11].map((day) => point("before", day));
    expect(idsKept(keptBefore)).toEqual(["before-8", "before-9", "before-10"]);
    expect(idsKept([point("before", 6), ...keptBefore])).toEqual([
      "before-6",
      "before-8",
      "before-9",
    ]);
  });

  it("a saved version a restore replaced or brought back, for a week", () => {
    const newer = [1, 2, 3, 4].map((day) => point("auto", day));
    const held = (days: number) => point("auto", 30, { heldSince: ago(days) });
    expect(idsKept([...newer, held(6)])).toContain("auto-30");
    expect(idsKept([...newer, held(8)])).not.toContain("auto-30");
    // Holding one costs the others nothing.
    expect(idsKept([...newer, held(6)])).toHaveLength(5);
  });

  it("four saved versions of each kind and member, the fourth unlisted", () => {
    const byOlga = [1, 2, 3, 4, 5].map((day) =>
      point("manual", day, { by: "olga", id: `olga-${day}` }),
    );
    const byIvan = point("manual", 40, { by: "ivan", id: "ivan" });
    const points = [...byOlga, byIvan, point("auto", 50)];
    expect(idsKept(points)).toEqual([
      "olga-1",
      "olga-2",
      "olga-3",
      "olga-4",
      "ivan",
      "auto-50",
    ]);
    const kept = new PointsKept(points, ({ by }) => by);
    expect(kept.isOffered(byOlga[2])).toBe(true);
    expect(kept.isOffered(byOlga[3])).toBe(false);
  });
});
