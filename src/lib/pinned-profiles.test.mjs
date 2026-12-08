import assert from "node:assert/strict";
import test from "node:test";
import { parsePinned } from "./pinned-profiles.ts";

test("a stored value that is not a list of ids reads as nothing pinned", () => {
  assert.equal(parsePinned(null).size, 0);
  assert.equal(parsePinned("not json").size, 0);
  assert.equal(parsePinned('{"a":1}').size, 0);
  assert.deepEqual([...parsePinned('["a",3,"b"]')], ["a", "b"]);
});
