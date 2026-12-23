const HOUR_MS = 60 * 60 * 1000;

interface Seen {
  since: number;
  count: number;
  full: boolean;
}

/** How much each person may do in an hour, kept in memory. */
export class HourlyLimit {
  private readonly seen = new Map<string, Seen>();

  /** `onFull` hears of the first refusal of each hour. */
  constructor(
    private readonly max: number,
    private readonly onFull: (id: string) => void = () => {},
  ) {}

  /** Count `count` more for `id`. False, with nothing counted, above the limit. */
  take(id: string, count = 1): boolean {
    const now = Date.now();
    const before = this.seen.get(id);
    const current =
      before && now - before.since < HOUR_MS
        ? before
        : { since: now, count: 0, full: false };
    const fits = current.count + count <= this.max;
    this.seen.set(id, {
      since: current.since,
      count: fits ? current.count + count : current.count,
      full: current.full || !fits,
    });
    if (!fits && !current.full) this.onFull(id);
    return fits;
  }
}
