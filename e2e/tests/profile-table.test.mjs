import assert from "node:assert/strict";
import { writeFile } from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import { withApp } from "../lib/app.mjs";
import { installCamoufoxStub } from "../lib/fixtures.mjs";

const SETTINGS = { browser: "camoufox", tags: ["import"] };

const COOKIES = JSON.stringify([
  {
    name: "session",
    value: "a,b=c",
    domain: ".example.test",
    path: "/",
    secure: true,
    expirationDate: 4102444800,
  },
]);

const quoted = (cell) => `"${cell.replaceAll('"', '""')}"`;

/** What the dialog does with the rows once every column has a field. */
function tableRows(sheetRows) {
  return sheetRows.flatMap((cells, index) => {
    if (index === 0 || cells.length === 0) return [];
    const [name, proxy, note, tags, group, cookies, totp] = cells;
    return [
      {
        row: index + 1,
        name,
        proxy,
        note,
        tags: tags ? [tags] : undefined,
        group,
        cookies,
        totp,
      },
    ];
  });
}

test("a pasted table becomes profiles with their proxies, notes, tags, groups and cookies", async () => {
  await withApp("profile-table", async (app) => {
    await app.close();
    await installCamoufoxStub(app.dataRoot);
    await app.start();

    const shared = "socks5://user:secret@192.0.2.10:1080";
    const text = [
      "name,proxy,note,tags,group,cookies,2fa",
      `Shop,${shared},first account,shop,Shops,${quoted(COOKIES)},`,
      `Mail,${shared},"two\nlines",mail,shops,,JBSWY3DPEHPK3PXP`,
      "",
      "Broken,not a proxy at all,,,Never made,,",
      ",192.0.2.11:8000:login:pass,,,,,",
    ].join("\n");

    const content = await app.invoke("read_profile_table", {
      source: { text },
    });
    assert.equal(content.kind, "sheets");
    assert.equal(content.format, "csv");
    assert.equal(content.sheets.length, 1);
    const sheetRows = content.sheets[0].rows;
    assert.equal(sheetRows.length, 6);
    assert.equal(sheetRows[1][5], COOKIES);
    assert.deepEqual(sheetRows[3], []);
    const rows = tableRows(sheetRows);
    assert.deepEqual(
      rows.map((row) => row.row),
      [2, 3, 5, 6],
    );

    const preview = await app.invoke("preview_profile_table", {
      rows,
      settings: SETTINGS,
    });
    assert.equal(preview.creatable, 3);
    assert.equal(preview.newProxies, 2);
    assert.equal(preview.newGroups, 1);
    assert.deepEqual(
      preview.rows.map((row) => row.name),
      ["Shop", "Mail", "Broken", "Profile 1"],
    );
    assert.deepEqual(preview.rows[0].cookies, { count: 1, expired: 0 });
    assert.deepEqual(preview.rows[0].proxy, {
      existingId: null,
      name: "192.0.2.10:1080",
      address: "192.0.2.10:1080",
      proxyType: "socks5",
      hasLogin: true,
    });
    assert.deepEqual(preview.rows[2].issues, [
      { severity: "error", field: "proxy", code: "PROXY_UNREADABLE" },
    ]);
    assert.doesNotMatch(JSON.stringify(preview), /secret|a,b=c/);
    // A preview writes nothing.
    assert.deepEqual(await app.invoke("list_browser_profiles"), []);
    assert.deepEqual(await app.invoke("get_stored_proxies"), []);
    assert.deepEqual(await app.invoke("get_profile_groups"), []);

    const result = await app.invoke("create_profiles_from_table", {
      rows,
      settings: SETTINGS,
    });
    assert.equal(result.cancelled, false);
    assert.deepEqual(
      result.created.map(({ row, name, warnings }) => ({
        row,
        name,
        warnings,
      })),
      [
        { row: 2, name: "Shop", warnings: [] },
        { row: 3, name: "Mail", warnings: [] },
        { row: 6, name: "Profile 1", warnings: [] },
      ],
    );
    assert.equal(result.failed.length, 1);
    assert.equal(result.failed[0].row, 5);
    assert.match(result.failed[0].error, /PROXY_UNREADABLE/);

    const profiles = await app.invoke("list_browser_profiles");
    assert.equal(profiles.length, 3);
    const byName = (name) => profiles.find((profile) => profile.name === name);
    const [shop, mail, unnamed] = ["Shop", "Mail", "Profile 1"].map(byName);
    assert.equal(shop.browser, "camoufox");
    for (const profile of profiles) {
      assert.equal(
        profile.camoufox_config.geoip,
        true,
        "the location follows the exit at every launch",
      );
    }
    assert.equal(shop.note, "first account");
    assert.equal(mail.note, "two\nlines");
    assert.deepEqual(shop.tags, ["shop", "import"]);
    assert.deepEqual(unnamed.tags, ["import"]);

    const proxies = await app.invoke("get_stored_proxies");
    assert.equal(proxies.length, 2, "the same proxy is stored once");
    assert.equal(shop.proxy_id, mail.proxy_id);
    const sharedProxy = proxies.find((proxy) => proxy.id === shop.proxy_id);
    assert.equal(sharedProxy.proxy_settings.host, "192.0.2.10");
    assert.equal(sharedProxy.proxy_settings.username, "user");
    const ownProxy = proxies.find((proxy) => proxy.id === unnamed.proxy_id);
    assert.equal(ownProxy.name, "Profile 1");
    assert.equal(ownProxy.proxy_settings.port, 8000);

    const groups = await app.invoke("get_profile_groups");
    assert.deepEqual(
      groups.map((group) => group.name),
      ["Shops"],
    );
    assert.equal(shop.group_id, groups[0].id);
    assert.equal(mail.group_id, groups[0].id);
    assert.equal(unnamed.group_id ?? null, null);

    const cookies = await app.invoke("read_profile_cookies", {
      profileId: shop.id,
    });
    assert.equal(cookies.total_count, 1);
    assert.equal(cookies.domains[0].cookies[0].value, "a,b=c");
    const keys = await app.invoke("list_profile_totp", { profileId: mail.id });
    assert.equal(keys.length, 1);

    // The same table again: the proxies and the group are there already, and
    // the names are not free any more.
    const again = await app.invoke("preview_profile_table", {
      rows,
      settings: SETTINGS,
    });
    assert.equal(again.newProxies, 0);
    assert.equal(again.newGroups, 0);
    assert.equal(again.rows[0].proxy.existingId, shop.proxy_id);
    assert.equal(again.rows[0].name, "Shop 2");
    assert.deepEqual(
      again.rows[0].issues.map((issue) => issue.code),
      ["NAME_EXISTS"],
    );
    assert.equal(again.rows[3].name, "Profile 2");

    // Owl's own CSV names a profile's proxy in place of writing it out.
    const byProxyName = await app.invoke("preview_profile_table", {
      rows: [sharedProxy.name, ownProxy.name].map((proxy, index) => ({
        row: index + 1,
        proxy,
      })),
      settings: SETTINGS,
    });
    assert.deepEqual(
      byProxyName.rows.map((row) => row.proxy.existingId),
      [sharedProxy.id, ownProxy.id],
    );
    assert.equal(byProxyName.newProxies, 0);
  });
});

test("a table is read only from what the person gave, and within its limits", async () => {
  await withApp("profile-table-limits", async (app) => {
    const file = path.join(app.root, "tmp", "table.csv");
    await writeFile(file, "name\nShop\n");
    assert.match(
      await app.invokeError("read_profile_table", { source: { path: file } }),
      /TABLE_FILE_NOT_ALLOWED/,
    );
    assert.match(
      await app.invokeError("read_profile_table", { source: { text: " \n" } }),
      /TABLE_EMPTY/,
    );
    const rows = Array.from({ length: 1001 }, (_, index) => ({
      row: index + 1,
    }));
    assert.match(
      await app.invokeError("preview_profile_table", {
        rows,
        settings: SETTINGS,
      }),
      /TABLE_TOO_MANY_ROWS/,
    );
    // Settings that name something deleted are refused, not applied in part.
    for (const [settings, code] of [
      [{ group_id: "gone" }, /"GROUP_NOT_FOUND"/],
      [{ status_id: "gone" }, /"PROFILE_STATUS_NOT_FOUND"/],
      [{ extension_group_id: "gone" }, /"EXTENSION_GROUP_NOT_FOUND"/],
      [{ vpn_id: "gone" }, /"VPN_NOT_FOUND"/],
      [{ proxy_ids: ["gone"] }, /"PROXY_NOT_FOUND"/],
    ]) {
      const args = {
        rows: [{ row: 1, name: "Shop" }],
        settings: { ...SETTINGS, ...settings },
      };
      for (const command of [
        "preview_profile_table",
        "create_profiles_from_table",
      ]) {
        assert.match(await app.invokeError(command, args), code);
      }
    }
    // Without the engine nothing is made, and cancelling with no run is harmless.
    assert.match(
      await app.invokeError("create_profiles_from_table", {
        rows: [{ row: 1, name: "Shop" }],
        settings: SETTINGS,
      }),
      /BROWSER_NOT_DOWNLOADED/,
    );
    await app.invoke("cancel_create_profiles_from_table");
    assert.deepEqual(await app.invoke("list_browser_profiles"), []);
  });
});
