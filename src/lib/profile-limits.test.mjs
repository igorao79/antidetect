import assert from "node:assert/strict";
import test from "node:test";
import { measureLimit, monthOf } from "./profile-limits.ts";

test("traffic notice fires once per local month and ignores previous usage", () => {
  const start = monthOf(new Date(2026, 11, 31));
  const next = monthOf(new Date(2027, 0, 1));
  const limit = {
    mb: 1,
    baseline: 3000000,
    last: 3000000,
    notified: false,
    month: start,
  };
  const below = measureLimit(limit, 3100000, start);
  assert.equal(below.notify, false);
  const hit = measureLimit(below.next, 4100000, start);
  assert.equal(hit.notify, true);
  assert.equal(measureLimit(hit.next, 4200000, start).notify, false);
  const reset = measureLimit(hit.next, 4100030, next);
  assert.equal(reset.used, 30);
  assert.equal(reset.notify, false);
  assert.equal(measureLimit(reset.next, 5300000, next).notify, true);
  assert.equal(measureLimit(reset.next, 123, next).used, 123);
});
