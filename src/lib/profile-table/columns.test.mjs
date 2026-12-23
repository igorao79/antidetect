import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import test from "node:test";

// The modules import each other the way the bundler resolves them, without an
// extension; node needs the `.ts` spelled out.
registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.startsWith(".") && !/\.[cm]?[jt]s$/.test(specifier)) {
      return nextResolve(`${specifier}.ts`, context);
    }
    return nextResolve(specifier, context);
  },
});

const { assignColumn, detectColumns, mapColumns, TABLE_FIELDS } = await import(
  "./columns.ts"
);

const COOKIES = '[{"domain":".example.com","name":"sid","value":"1"}]';
const detect = detectColumns;
const named = (header, ...row) =>
  detect([header.split("|").map((h) => h.trim()), row]).mapping;

test("every field can be chosen once in the list, and skipping comes first", () => {
  assert.equal(TABLE_FIELDS[0], "skip");
  assert.equal(new Set(TABLE_FIELDS).size, TABLE_FIELDS.length);
  assert.equal(TABLE_FIELDS.length, 20);
});

test("known header names decide the columns, in English and in Russian", () => {
  assert.deepEqual(
    detect([
      ["Name", "Proxy", "Cookies", "Tags"],
      ["Shop 1", "", "", ""],
    ]),
    {
      hasHeader: true,
      mapping: ["name", "proxy", "cookies", "tags"],
      source: "owl",
    },
  );
  assert.deepEqual(
    detect([
      ["Название", "Прокси", "Заметка"],
      ["Магазин 1", "1.2.3.4:8080", "первый"],
    ]).mapping,
    ["name", "proxy", "note"],
  );
});

test("a first row that holds data is not taken for a header", () => {
  const rows = [
    ["Shop 1", "1.2.3.4:8080:user:pass"],
    ["Shop 2", "1.2.3.5:8080:user:pass"],
  ];
  assert.deepEqual(detect(rows), {
    hasHeader: false,
    mapping: ["name", "proxy"],
    source: null,
  });
});

test("a data row that happens to hold a header word stays data", () => {
  const detected = detect([
    ["Name", "socks5://u:p@1.2.3.4:1080"],
    ["Shop 2", "socks5://u:p@1.2.3.5:1080"],
  ]);
  assert.equal(detected.hasHeader, false);
});

test("a column with an unknown header is recognised by what it holds", () => {
  const detected = detect([
    ["Name", "Tags", "Column 3", "Column 4", "Column 5", "Column 6"],
    [
      "Shop 1",
      "a",
      "http://u:p@h.example.com:8080",
      COOKIES,
      "https://shop.example.com/login",
      "otpauth://totp/x?secret=ABC",
    ],
  ]);
  assert.deepEqual(detected.mapping, [
    "name",
    "tags",
    "proxy",
    "cookies",
    "startUrls",
    "totp",
  ]);
});

test("a column nothing is known about is left out when there is a header", () => {
  const detected = detect([
    ["Name", "Proxy", "Balance"],
    ["Shop 1", "", "12"],
  ]);
  assert.equal(detected.mapping[2], "skip");
});

test("without a header the first short text column is the name", () => {
  assert.deepEqual(
    mapColumns(
      [
        ["1.2.3.4:80", "Shop 1", "first"],
        ["1.2.3.5:80", "Shop 2", "second"],
      ],
      false,
    ),
    ["proxy", "name", "skip"],
  );
});

test("one column of proxies is a list of proxies", () => {
  for (const line of [
    "1.2.3.4:8080",
    "h.example.com:8080:user:pass",
    "user:pass@h.example.com:8080",
    "user:pass:1.2.3.4:8080",
    "socks5://user:pass@1.2.3.4:1080",
    "vless://id@h.example.com:443?type=tcp#a",
    "http://h.example.com:8080",
  ]) {
    assert.deepEqual(detect([[line], [line]]).mapping, ["proxy"], line);
  }
});

test("times, dates and plain names are not proxies", () => {
  for (const cell of ["12:30", "Shop: main", "2026-12-23 10:00", "a:b:c:d"]) {
    assert.deepEqual(detect([[cell], [cell]]).mapping, ["name"], cell);
  }
});

test("a proxy split over columns without a header is put together", () => {
  assert.deepEqual(
    detect([
      ["Shop 1", "socks5", "1.2.3.4", "1080", "user", "p1"],
      ["Shop 2", "http", "1.2.3.5", "8080", "user", "p2"],
    ]).mapping,
    [
      "name",
      "proxyType",
      "proxyHost",
      "proxyPort",
      "proxyUser",
      "proxyPassword",
    ],
  );
});

test("a change-IP link is not taken for a start page", () => {
  assert.deepEqual(
    detect([
      ["Shop 1", "https://api.example.com/rotate?key=1"],
      ["Shop 2", "https://api.example.com/rotate?key=2"],
    ]).mapping,
    ["name", "rotationUrl"],
  );
});

test("Netscape cookies are recognised as cookies", () => {
  const jar =
    "# Netscape HTTP Cookie File\n.example.com\tTRUE\t/\tTRUE\t0\tsid\t1";
  assert.deepEqual(detect([["Shop 1", jar]]).mapping, ["name", "cookies"]);
});

test("one field goes to one column, but notes and tags may repeat", () => {
  assert.deepEqual(
    detect([
      ["Name", "Name", "Tags", "Tags"],
      ["a", "b", "c", "d"],
    ]).mapping,
    ["name", "skip", "tags", "tags"],
  );
});

test("giving a field to another column takes it from the first", () => {
  const before = ["name", "proxy", "skip", "note"];
  assert.deepEqual(assignColumn(before, 2, "proxy"), [
    "name",
    "skip",
    "proxy",
    "note",
  ]);
  assert.deepEqual(assignColumn(before, 2, "note"), [
    "name",
    "proxy",
    "note",
    "note",
  ]);
  assert.deepEqual(before, ["name", "proxy", "skip", "note"]);
});

test("rows of different lengths and empty rows do not break detection", () => {
  assert.deepEqual(
    detect([[], ["Name"], ["Shop 1", "1.2.3.4:80"], ["Shop 2", "1.2.3.5:80"]]),
    { hasHeader: true, mapping: ["name", "proxy"], source: null },
  );
  assert.deepEqual(detect([]), {
    hasHeader: false,
    mapping: [],
    source: null,
  });
});

const PROXY_LOGIN = ["proxyUser", "proxyPassword"];
const ACCOUNT_LOGIN = ["accountLogin", "accountPassword"];
const ADDRESS = ["proxyHost", "proxyPort"];

test("a bare login beside the proxy's address is the proxy's", () => {
  for (const [header, expected] of [
    ["Name|Host|Port|Login|Password", ["name", ...ADDRESS, ...PROXY_LOGIN]],
    ["Name|IP|Port|User|Pass", ["name", ...ADDRESS, ...PROXY_LOGIN]],
    ["IP address|Port|Username|Password", [...ADDRESS, ...PROXY_LOGIN]],
    ["Название|Хост|Порт|Логин|Пароль", ["name", ...ADDRESS, ...PROXY_LOGIN]],
    ["Имя|Айпи|Порт|Пользователь|Пароль", ["name", ...ADDRESS, ...PROXY_LOGIN]],
    ["Name|Login|Password|IP|Port", ["name", ...PROXY_LOGIN, ...ADDRESS]],
    [
      "Тип прокси|IP|Порт|Логин|Пароль|Заметка",
      ["proxyType", ...ADDRESS, ...PROXY_LOGIN, "note"],
    ],
    ["Host|Login|Password|Port", ["proxyHost", ...PROXY_LOGIN, "proxyPort"]],
    ["Proxy|Port|Login|Password", ["proxy", "proxyPort", ...PROXY_LOGIN]],
  ]) {
    assert.deepEqual(named(header), expected, header);
  }
});

test("a bare login is the account's without a proxy's address beside it", () => {
  for (const [header, expected] of [
    ["Name|Proxy|Login|Password", ["name", "proxy", ...ACCOUNT_LOGIN]],
    ["Название|Логин|Пароль|Прокси", ["name", ...ACCOUNT_LOGIN, "proxy"]],
    ["Name|User|Pass", ["name", ...ACCOUNT_LOGIN]],
    // Another column stands between them.
    ["Login|Password|Note|Host|Port", [...ACCOUNT_LOGIN, "note", ...ADDRESS]],
    // The proxy's login has a name of its own.
    [
      "Login|Password|Host|Port|Proxy login|Proxy password",
      [...ACCOUNT_LOGIN, ...ADDRESS, ...PROXY_LOGIN],
    ],
    // Two logins: the one after the address is the proxy's.
    [
      "Login|Password|IP|Port|Login|Password",
      [...ACCOUNT_LOGIN, ...ADDRESS, ...PROXY_LOGIN],
    ],
    [
      "IP|Port|Login|Password|Account login|Account password",
      [...ADDRESS, ...PROXY_LOGIN, ...ACCOUNT_LOGIN],
    ],
  ]) {
    assert.deepEqual(named(header), expected, header);
  }
});

test("an IP beside a whole proxy is not another address", () => {
  assert.deepEqual(named("Name|Proxy|IP"), ["name", "proxy", "skip"]);
});

test("a proxy's link is the proxy; a change-IP link is named by its words", () => {
  for (const header of [
    "Proxy URL",
    "proxy_url",
    "Proxy link",
    "Ссылка на прокси",
  ]) {
    assert.deepEqual(named(`Name|${header}`), ["name", "proxy"], header);
  }
  for (const header of [
    "Change IP link",
    "Change IP URL",
    "Rotation URL",
    "Refresh link",
    "IP rotation link",
    "Ссылка смены IP",
    "Ссылка для смены IP",
    "Ссылка на смену айпи",
    "Ссылка ротации",
  ]) {
    assert.deepEqual(named(`Name|${header}`), ["name", "rotationUrl"], header);
  }
  for (const header of [
    "Change password",
    "Change password link",
    "Ссылка смены пароля",
    "Exchange link",
    "Rotation",
    "Description of IP",
  ]) {
    assert.notEqual(named(`Name|${header}`)[1], "rotationUrl", header);
  }
});

test("a proxy type beside a proxy URL does not make the table AdsPower's", () => {
  const { mapping, source } = detect([
    ["Name", "Proxy type", "Proxy URL"],
    ["Shop 1", "http", "http://u:p@203.0.113.1:8080"],
  ]);
  assert.deepEqual(mapping, ["name", "proxyType", "proxy"]);
  assert.equal(source, null);
});

test("AdsPower's own columns keep AdsPower's meaning", () => {
  const { mapping, source } = detect([
    "name|remark|username|password|fakey|proxytype|proxy|proxyurl|ip".split(
      "|",
    ),
    ["Shop 1"],
  ]);
  assert.equal(source, "adspower");
  assert.deepEqual(mapping, [
    "name",
    "note",
    ...ACCOUNT_LOGIN,
    "totp",
    "proxyType",
    "proxy",
    "rotationUrl",
    "skip",
  ]);
});

test("a first row is a header by two known names, or by one without data", () => {
  const isHeader = (...rows) => detect(rows).hasHeader;
  const good = ["Shop 2", "203.0.113.2:8080:u:p"];
  assert.equal(isHeader(["Shop 1", "no"], good), false);
  assert.equal(isHeader(["Shop 1", "203.0.113.1:abc"], good), false);
  assert.equal(isHeader(["Nom", "Mandataire"], good), false);
  assert.equal(isHeader(["Name", "Whatever"], good), true);
  assert.equal(isHeader(["Status", "203.0.113.1", "8080"]), false);
  assert.equal(isHeader(["Status", "gw.example.com", "8080"]), false);
  assert.equal(isHeader(["Name", "https://a.example"], good), false);
  assert.equal(isHeader(["Name", COOKIES], good), false);
  assert.equal(isHeader(["Name", "Proxy", "https://a.example"], good), true);
});

test("notes and tags after a port are not taken for the proxy's login", () => {
  for (const [first, second] of [
    ["main shop", "fb"],
    ["main", "fb, eu"],
    ["main", "#fb"],
  ]) {
    assert.deepEqual(
      detect([
        ["Shop 1", "203.0.113.1", "8080", "user1", "pass1"],
        ["Shop 2", "203.0.113.2", "8080", first, second],
      ]).mapping,
      ["name", ...ADDRESS, "skip", "skip"],
      `${first} | ${second}`,
    );
  }
});
