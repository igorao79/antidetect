import assert from "node:assert/strict";
import test from "node:test";
import { converters } from "../../../scripts/migrate/load.mjs";
import { HEADER_ALIASES, normaliseHeader } from "./aliases.ts";

const { owlProfile, tableFromJson } = converters;
const { proxyUrl } = await import("./proxy-object.ts");

const read = (value) => tableFromJson(JSON.stringify(value));
const record = (table, row = 0) =>
  Object.fromEntries(table.headers.map((h, i) => [h, table.rows[row][i]]));

test("credentials in a proxy URL are percent-encoded", () => {
  assert.equal(
    proxyUrl("SOCKS5", "h.example.com", 1080, "us er@x", "p:a/ss#"),
    "socks5://us%20er%40x:p%3Aa%2Fss%23@h.example.com:1080",
  );
  assert.equal(
    proxyUrl("http", "2001:db8::1", "80"),
    "http://[2001:db8::1]:80",
  );
  assert.equal(proxyUrl("http", "", 0), "");
  assert.equal(proxyUrl("none", "", 80), "");
  // What was given and cannot be used is passed on, so the check refuses it.
  assert.equal(proxyUrl("vpn", "1.2.3.4", 1), "vpn://1.2.3.4:1");
  assert.equal(proxyUrl("gologin", "", ""), "gologin://");
  assert.equal(proxyUrl("http", "", 8080, "u", "p"), "http://u:p@:8080");
});

test("Owl's own file, with cookies as one JSON cell", () => {
  const table = read({
    owl_profiles: 1,
    profiles: [
      {
        name: "a",
        cookies: [{ name: "s", value: "1" }],
        tags: ["x", "y"],
        startUrls: ["https://a.example", "https://b.example"],
      },
      { name: "b", cookies: "# Netscape" },
    ],
  });
  assert.equal(table.source, "owl");
  assert.deepEqual(table.headers, ["Name", "Cookies", "Tags", "Start pages"]);
  assert.deepEqual(table.rows[0], [
    "a",
    '[{"name":"s","value":"1"}]',
    "x, y",
    "https://a.example https://b.example",
  ]);
  assert.equal(table.rows[1][1], "# Netscape");
});

test("every column the converters write is a known header", () => {
  const table = read({
    owl_profiles: 1,
    profiles: [
      Object.fromEntries(
        [
          "name",
          "proxy",
          "proxyName",
          "rotationUrl",
          "cookies",
          "note",
          "group",
          "status",
          "totp",
          "language",
          "accountLogin",
        ]
          .map((k) => [k, "v"])
          .concat([
            ["tags", ["t"]],
            ["startUrls", ["u"]],
          ]),
      ),
    ],
  });
  for (const header of table.headers) {
    assert.ok(HEADER_ALIASES[normaliseHeader(header)], header);
  }
});

test("an Octo GET /profiles answer", () => {
  const table = read({
    success: true,
    total_count: 1,
    page: 0,
    data: [
      {
        uuid: "u1",
        title: "Shop",
        description: "note",
        tags: ["fb"],
        proxy: {
          type: "socks5",
          host: "1.2.3.4",
          port: 1080,
          login: "u",
          password: "p",
          title: "DE",
          change_ip_url: "https://r.example/c",
        },
      },
    ],
  });
  assert.equal(table.source, "octo");
  assert.deepEqual(record(table), {
    Name: "Shop",
    Proxy: "socks5://u:p@1.2.3.4:1080",
    "Proxy name": "DE",
    "Change IP link": "https://r.example/c",
    Note: "note",
    Tags: "fb",
  });
});

test("a Dolphin list-cursor answer", () => {
  const table = read({
    per_page: 50,
    next_page_url: null,
    total: 1,
    data: [
      {
        id: 7,
        name: "D",
        platform: "windows",
        tags: ["t1"],
        status: { id: 1, name: "Ready", color: "green" },
        notes: { content: "hello", color: "blue" },
        proxy: { id: 1, type: "http", host: "h", port: 8080, name: null },
        locale: { mode: "manual", value: "ru-RU" },
        newHomepages: [{ url: "https://a.example", name: "a" }],
        login: "me",
        password: "secret",
      },
    ],
  });
  assert.equal(table.source, "dolphin");
  assert.deepEqual(record(table), {
    Name: "D",
    Proxy: "http://h:8080",
    Note: "hello",
    Tags: "t1",
    Status: "Ready",
    "Start pages": "https://a.example",
    Language: "ru-RU",
    "Account login": "me",
  });
});

test("an AdsPower browser-profile/list answer", () => {
  const table = read({
    code: 0,
    msg: "Success",
    data: {
      page: 1,
      page_size: 2,
      list: [
        {
          name: "A",
          remark: "r",
          group_name: "G",
          fakey: "KEY",
          username: "1",
          password: "x",
          user_proxy_config: {
            proxy_soft: "other",
            proxy_type: "socks5",
            proxy_host: "1.1.1.1",
            proxy_port: "9",
            proxy_user: "u",
            proxy_password: "p",
          },
        },
        { name: "B", user_proxy_config: { proxy_soft: "no_proxy" } },
      ],
    },
  });
  assert.equal(table.source, "adspower");
  assert.equal(record(table).Proxy, "socks5://u:p@1.1.1.1:9");
  assert.equal(record(table)["2FA key"], "KEY");
  assert.equal(record(table, 1).Proxy, "");
  assert.ok(!table.rows.flat().includes("x"), "password left out");
});

test("a GoLogin profile list", () => {
  const table = read({
    allProfilesCount: 2,
    profiles: [
      {
        id: "1",
        name: "G",
        notes: "n",
        folders: ["Work"],
        tags: [{ title: "vip" }],
        proxy: {
          mode: "http",
          host: "h",
          port: 1,
          username: "u",
          password: "p",
        },
      },
      { id: "2", name: "H", proxy: { mode: "none" } },
    ],
  });
  assert.equal(table.source, "gologin");
  assert.deepEqual(record(table), {
    Name: "G",
    Proxy: "http://u:p@h:1",
    Note: "n",
    Tags: "vip",
    Group: "Work",
  });
  assert.equal(record(table, 1).Proxy, "");
});

test("a plain array of flat objects keeps its keys as headers", () => {
  const table = read([
    {
      name: "a",
      cookies: [{ name: "s" }],
      tags: ["x", "y"],
      proxy: { type: "http", host: "h", port: 1 },
    },
    { name: "b", extra: 5 },
  ]);
  assert.equal(table.source, null);
  assert.deepEqual(table.headers, [
    "name",
    "cookies",
    "tags",
    "proxy",
    "extra",
  ]);
  assert.deepEqual(table.rows[0], [
    "a",
    '[{"name":"s"}]',
    "x, y",
    "http://h:1",
    "",
  ]);
  assert.deepEqual(table.rows[1], ["b", "", "", "", "5"]);
});

test("text that holds no profiles is refused", () => {
  assert.equal(tableFromJson("not json"), null);
  assert.equal(tableFromJson("[1,2]"), null);
  assert.equal(tableFromJson("[]"), null);
  assert.equal(read({ hello: 1 }), null);
  assert.equal(read({ owl_profiles: 1, profiles: [] }), null);
});

test("cookies a script added to a listed profile are kept", () => {
  const profile = owlProfile("dolphin", {
    name: "D",
    cookies: [{ name: "a" }],
  });
  assert.deepEqual(profile.cookies, [{ name: "a" }]);
});

test("a list whose values hold a comma is joined by line breaks", () => {
  const owl = (tags) =>
    read({ owl_profiles: 1, profiles: [{ name: "a", tags }] }).rows[0][1];
  assert.equal(owl(["a, b", "c"]), "a, b\nc\n");
  assert.equal(owl(["a;b"]), "a;b\n");
  assert.equal(owl(["a\nb", "c"]), "a b, c");
  assert.equal(owl(["a", "b"]), "a, b");
  assert.equal(
    read([{ name: "a", tags: ["a, b", "c"] }]).rows[0][1],
    "a, b\nc\n",
  );
});

test("an export that was broken off says so", () => {
  const file = { owl_profiles: 1, profiles: [{ name: "a" }] };
  assert.equal(read({ ...file, incomplete: true }).isIncomplete, true);
  assert.equal(read({ ...file, incomplete: false }).isIncomplete, false);
  assert.equal(read(file).isIncomplete, false);
});
