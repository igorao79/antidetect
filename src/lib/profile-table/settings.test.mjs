import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import test from "node:test";

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.startsWith(".") && !/\.[cm]?[jt]s$/.test(specifier)) {
      return nextResolve(`${specifier}.ts`, context);
    }
    return nextResolve(specifier, context);
  },
});

const {
  settingsFromTemplate,
  sharedSettings,
  toTemplateSettings,
  withCurrentTemplate,
  withoutDeleted,
} = await import("./settings.ts");

const CAMOUFOX = { os: "macos", geoip: true };
const template = (settings) => ({
  id: "t1",
  name: "Shops",
  settings,
  position: 0,
  updated_at: 0,
});

test("the settings start on Camoufox in the group the list shows", () => {
  assert.deepEqual(toTemplateSettings(sharedSettings("g1"), CAMOUFOX), {
    browser: "camoufox",
    camoufox_config: CAMOUFOX,
    wayfern_config: null,
    group_id: "g1",
    tags: [],
    proxy_id: null,
    proxy_ids: [],
    vpn_id: null,
  });
});

test("one proxy is the proxy, several are given out in turn", () => {
  const base = sharedSettings(null);
  const one = toTemplateSettings({ ...base, proxyIds: ["p1"] }, CAMOUFOX);
  assert.deepEqual([one.proxy_id, one.proxy_ids], ["p1", []]);
  const two = toTemplateSettings({ ...base, proxyIds: ["p1", "p2"] }, CAMOUFOX);
  assert.deepEqual([two.proxy_id, two.proxy_ids], ["p1", ["p1", "p2"]]);
});

test("a template fills the form and keeps what the form does not show", () => {
  const settings = settingsFromTemplate(
    sharedSettings("g1"),
    template({
      browser: "fury",
      group_id: "g2",
      tags: ["a", "b"],
      proxy_ids: ["p1", "p2"],
      dns_blocklist: "pro",
    }),
    ["camoufox", "fury"],
  );
  assert.equal(settings.engine, "fury");
  assert.equal(settings.tags, "a, b");
  const wire = toTemplateSettings(settings, CAMOUFOX);
  assert.equal(wire.dns_blocklist, "pro");
  assert.equal(wire.group_id, "g2");
  assert.deepEqual(wire.proxy_ids, ["p1", "p2"]);
  assert.equal(wire.camoufox_config, null);
});

test("a template for an engine that is not offered keeps the current one", () => {
  const settings = settingsFromTemplate(sharedSettings("g1"), template({}), [
    "camoufox",
  ]);
  assert.equal(settings.engine, "camoufox");
  assert.equal(settings.groupId, "g1");
});

test("a template's VPN holds until proxies are chosen, its fingerprint never", () => {
  const settings = settingsFromTemplate(
    sharedSettings(null),
    template({
      browser: "camoufox",
      vpn_id: "v1",
      camoufox_config: { os: "windows", fingerprint: "seeds" },
    }),
    ["camoufox"],
  );
  const wire = toTemplateSettings(settings, CAMOUFOX);
  assert.equal(wire.vpn_id, "v1");
  assert.deepEqual(wire.camoufox_config, { os: "windows", geoip: true });
  assert.equal(
    toTemplateSettings({ ...settings, proxyIds: ["p1"] }, CAMOUFOX).vpn_id,
    null,
  );
});

test("dropping the template leaves nothing hidden of it behind", () => {
  const applied = settingsFromTemplate(
    sharedSettings("g1"),
    template({ browser: "camoufox", launch_hook: "x", tags: ["a"] }),
    ["camoufox"],
  );
  const wire = toTemplateSettings(
    settingsFromTemplate(applied, null, ["camoufox"]),
    CAMOUFOX,
  );
  assert.equal(wire.launch_hook, undefined);
  assert.deepEqual(wire.tags, ["a"], "what the form shows stays");
});

test("a deleted proxy or group leaves the settings", () => {
  const shared = { ...sharedSettings("g1"), proxyIds: ["p1", "gone", "p2"] };
  const kept = withoutDeleted(shared, [{ id: "p1" }, { id: "p2" }], []);
  assert.deepEqual(kept.proxyIds, ["p1", "p2"]);
  assert.equal(kept.groupId, null);
});

test("settings that name nothing deleted stay the same object", () => {
  const shared = { ...sharedSettings("g1"), proxyIds: ["p1"] };
  assert.equal(withoutDeleted(shared, [{ id: "p1" }], [{ id: "g1" }]), shared);
});

const chosen = (settings) =>
  settingsFromTemplate(sharedSettings(null), template(settings), ["camoufox"]);

test("a template deleted meanwhile stops applying, and its name is told", () => {
  const shared = chosen({ browser: "camoufox", ephemeral: true, vpn_id: "v1" });
  const left = withCurrentTemplate(shared, [], ["camoufox"]);
  assert.equal(left.template, null);
  assert.equal(left.removedTemplate, "Shops");
  const wire = toTemplateSettings(left, CAMOUFOX);
  assert.equal(wire.ephemeral, undefined);
  assert.equal(wire.vpn_id, null);
  const again = settingsFromTemplate(left, template({}), ["camoufox"]);
  assert.equal(again.removedTemplate, null);
});

test("a template edited meanwhile applies as it is now", () => {
  const shared = {
    ...chosen({ browser: "camoufox", tags: ["old"], dns_blocklist: "pro" }),
    proxyIds: ["mine"],
  };
  const edited = template({
    browser: "camoufox",
    tags: ["new"],
    proxy_ids: ["p1", "p2"],
    dns_blocklist: "light",
  });
  const current = withCurrentTemplate(shared, [edited], ["camoufox"]);
  assert.equal(current.tags, "new");
  assert.deepEqual(current.proxyIds, ["mine"], "a person's choice stays");
  assert.equal(toTemplateSettings(current, CAMOUFOX).dns_blocklist, "light");
});

test("without a template, or with the same one, nothing changes", () => {
  const plain = sharedSettings(null);
  assert.equal(withCurrentTemplate(plain, [], ["camoufox"]), plain);
  const shared = chosen({ browser: "camoufox" });
  assert.equal(
    withCurrentTemplate(shared, [shared.template], ["camoufox"]),
    shared,
  );
});
