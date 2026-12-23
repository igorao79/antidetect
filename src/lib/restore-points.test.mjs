import assert from "node:assert/strict";
import test from "node:test";
import {
  changesTheirPassword,
  passwordChange,
  passwordsMatter,
} from "./restore-points.ts";

const version = (facts = {}) => ({
  id: "20261223T101500Z-abcd",
  createdAt: "2026-12-23T10:15:00.000Z",
  kind: "auto",
  files: 1,
  bytes: 1,
  ...facts,
});

test("says what going back does to the password of a protected profile", () => {
  const change = (facts) => passwordChange(true, version(facts));
  assert.equal(change({ needsPassword: false }), "off");
  assert.equal(change({ needsPassword: true, otherPassword: true }), "earlier");
  assert.equal(change({ needsPassword: true }), null, "the same password");
  assert.equal(change({}), "unknown");
});

test("says that a profile without a password gets the one of the version", () => {
  const change = (facts) => passwordChange(false, version(facts));
  assert.equal(change({ needsPassword: true }), "on");
  assert.equal(change({ needsPassword: true, otherPassword: true }), "on");
  assert.equal(change({ needsPassword: false }), null);
  assert.equal(change({}), null);
});

test("leaves a version that changes everybody's password to the sharer and the owner", () => {
  const change = (isProtected, facts) =>
    changesTheirPassword(isProtected, version(facts));
  assert.equal(change(true, { needsPassword: false }), true);
  const earlier = { needsPassword: true, otherPassword: true };
  assert.equal(change(true, earlier), true);
  assert.equal(change(true, { needsPassword: true }), false);
  assert.equal(change(false, { needsPassword: true }), false);
  // The server knows more, and refuses it itself.
  assert.equal(change(true, {}), false);
});

test("leaves passwords out where there never was one", () => {
  const open = version({ needsPassword: false });
  assert.equal(passwordsMatter(false, [open, version()]), false);
  assert.equal(passwordsMatter(true, [open]), true);
  assert.equal(
    passwordsMatter(false, [open, version({ needsPassword: true })]),
    true,
  );
});
