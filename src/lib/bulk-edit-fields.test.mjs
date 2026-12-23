import assert from "node:assert/strict";
import test from "node:test";
import { engineFields, webrtcModes } from "./bulk-edit-fields.ts";

test("a setting is offered when one of the selected engines takes it", () => {
  assert.deepEqual(
    [...engineFields(["fury"])],
    ["saveTraffic", "blockImages", "newDevice"],
  );
  assert.equal(engineFields(["camoufox"]).has("blockImages"), true);
  assert.equal(engineFields(["fury", "camoufox"]).has("webrtc"), true);
});

test("traffic is saved on Camoufox and Fury, not on Wayfern", () => {
  assert.equal(engineFields(["camoufox"]).has("saveTraffic"), true);
  assert.equal(engineFields(["wayfern"]).has("saveTraffic"), false);
});

test("a removed engine and an empty selection offer none", () => {
  assert.equal(engineFields(["cloakbrowser"]).size, 0);
  assert.equal(engineFields([]).size, 0);
});

test("TCP-only WebRTC is offered for Wayfern alone", () => {
  assert.deepEqual(webrtcModes(["camoufox"]), ["auto", "block"]);
  assert.deepEqual(webrtcModes(["camoufox", "wayfern"]), [
    "auto",
    "tcp_only",
    "block",
  ]);
});
