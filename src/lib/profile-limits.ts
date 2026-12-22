export interface TrafficLimit {
  mb: number;
  month: string;
  baseline: number;
  last: number;
  notified: boolean;
}

export function monthOf(date: Date) {
  return String(date.getFullYear() * 12 + date.getMonth() + 1);
}

export function measureLimit(
  previous: TrafficLimit,
  total: number,
  month: string,
) {
  const reset = month !== previous.month;
  // The worker's lifetime counter can fall after clearing traffic history.
  const baseline = reset
    ? Math.min(total, previous.last)
    : total < previous.last
      ? 0
      : previous.baseline;
  const used = Math.max(0, total - baseline);
  const notify =
    used >= previous.mb * 1024 * 1024 && (reset || !previous.notified);
  return {
    used,
    notify,
    next: {
      ...previous,
      baseline,
      month,
      last: total,
      notified: notify || (!reset && previous.notified),
    },
  };
}

const prefix = "owl.limit.";
export const autoKey = (id: string) => `owl.automaticBackup.${id}`;
export function readLimit(id: string): TrafficLimit | null {
  try {
    const item = JSON.parse(localStorage.getItem(prefix + id) ?? "null");
    return item?.mb > 0 &&
      Number.isFinite(item.baseline) &&
      Number.isFinite(item.last)
      ? item
      : null;
  } catch {
    return null;
  }
}
export function writeLimit(id: string, item: TrafficLimit | null) {
  if (item) localStorage.setItem(prefix + id, JSON.stringify(item));
  else localStorage.removeItem(prefix + id);
  window.dispatchEvent(new Event("owl-limits-updated"));
}
