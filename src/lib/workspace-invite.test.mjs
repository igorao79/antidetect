import assert from "node:assert/strict";
import { test } from "node:test";
import { canCopyCookiesFrom, canCopyCookiesInto } from "./cookie-copy.ts";
import { inviteServer } from "./workspace-invite.ts";

const invite = (server) =>
  inviteServer(`owl://join?server=${encodeURIComponent(server)}&code=abc`);

test("names the server an invite leads to", () => {
  assert.deepEqual(invite("https://owl.example.com/"), {
    address: "owl.example.com",
    exposed: false,
  });
  assert.equal(
    inviteServer("  owl://join?code=x&server=http://192.168.1.5:12342 ")
      ?.address,
    "192.168.1.5:12342",
  );
});

test("warns about plain http only beyond the local network", () => {
  for (const host of [
    "localhost:12342",
    "10.0.0.4",
    "172.20.1.1",
    "192.168.0.7",
    "100.101.102.103",
    "office-mac.local",
    "nas",
    "[::1]:12342",
    "[fd12::1]",
  ])
    assert.equal(invite(`http://${host}`).exposed, false, host);
  for (const host of [
    "owl.example.com",
    "203.0.113.7:12342",
    "172.32.0.1",
    "100.128.0.1",
    "10.example.com",
    "fd.example.com",
    "[2001:db8::1]",
  ])
    assert.equal(invite(`http://${host}`).exposed, true, host);
  assert.equal(invite("https://203.0.113.7").exposed, false);
});

test("says nothing about a link that is not whole", () => {
  for (const link of [
    "",
    "owl://join",
    "owl://join?code=x",
    "owl://join?server=ftp://a&code=x",
    "owl://other?server=https://a&code=x",
    "https://owl.example.com",
  ])
    assert.equal(inviteServer(link), null, link);
});

test("copies cookies between the engines Owl offers", () => {
  for (const browser of ["camoufox", "fury"]) {
    assert.equal(canCopyCookiesFrom({ browser }), true);
    assert.equal(canCopyCookiesInto({ browser }), true);
  }
  assert.equal(canCopyCookiesInto({ browser: "cloakbrowser" }), false);
});

test("never writes cookies into a sealed or temporary profile", () => {
  const browser = "camoufox";
  assert.equal(
    canCopyCookiesInto({ browser, password_protected: true }),
    false,
  );
  assert.equal(canCopyCookiesInto({ browser, ephemeral: true }), false);
});
