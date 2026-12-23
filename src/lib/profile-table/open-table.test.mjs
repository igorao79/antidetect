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

const { openTable, tableRemarks, tableRows, withField, withHeader, withSheet } =
  await import("./open-table.ts");

const loginNote = (login) => `Login: ${login}`;
const sheets = (format, ...lists) => ({
  kind: "sheets",
  format,
  sheets: lists.map((rows, index) => ({ name: `Sheet ${index + 1}`, rows })),
});

test("a table opens on its first sheet that holds anything", () => {
  const table = openTable(
    sheets(
      "xlsx",
      [],
      [
        ["Name", "Proxy"],
        ["Shop 1", ""],
      ],
    ),
  );
  assert.equal(table.sheet, 1);
  assert.equal(table.hasHeader, true);
  assert.deepEqual(table.mapping, ["name", "proxy"]);
});

test("a table without a single filled cell does not open", () => {
  assert.equal(openTable(sheets("csv", [["", ""], []])), null);
  assert.equal(openTable(sheets("csv")), null);
});

test("another sheet and another header choice map the columns again", () => {
  const table = openTable(
    sheets("xlsx", [["Name"], ["Shop 1"]], [["1.2.3.4:80"], ["1.2.3.5:80"]]),
  );
  const second = withSheet(table, 1);
  assert.deepEqual(second.mapping, ["proxy"]);
  assert.equal(second.hasHeader, false);
  const toggled = withHeader(second, true);
  assert.equal(tableRows(toggled, loginNote).length, 1);
  assert.deepEqual(table.mapping, ["name"], "the first table is untouched");
});

test("a corrected column changes the profiles", () => {
  const table = openTable(
    sheets("csv", [
      ["Name", "Mood"],
      ["Shop 1", "ok"],
    ]),
  );
  assert.equal(tableRows(table, loginNote)[0].note, undefined);
  assert.equal(tableRows(withField(table, 1, "note"), loginNote)[0].note, "ok");
});

test("a JSON list of profiles opens as a table, numbered from one", () => {
  const text = JSON.stringify([
    { title: "Shop 1", description: "first", uuid: "a", tags: ["x", "y"] },
  ]);
  const table = openTable({ kind: "json", text });
  assert.ok(table, "an Octo profile list is a table");
  const [row] = tableRows(table, loginNote);
  assert.equal(row.row, 1);
  assert.equal(row.name, "Shop 1");
});

test("JSON that lists no profiles does not open", () => {
  assert.equal(openTable({ kind: "json", text: '{"a":1}' }), null);
});

test("AdsPower's key=value text opens as a table", () => {
  const lines = [
    "name=Shop 1",
    "remark=first",
    "proxytype=noproxy",
    "******************",
    "name=Shop 2",
    "remark=second",
    "proxytype=noproxy",
  ];
  const table = openTable(
    sheets(
      "txt",
      lines.map((line) => [line]),
    ),
  );
  assert.equal(table.source, "adspower");
  assert.deepEqual(
    tableRows(table, loginNote).map(({ row, name, note }) => [row, name, note]),
    [
      [1, "Shop 1", "first"],
      [2, "Shop 2", "second"],
    ],
  );
});

test("tags with a comma come through JSON whole", () => {
  const text = JSON.stringify({
    owl_profiles: 1,
    incomplete: true,
    profiles: [{ name: "Shop 1", tags: ["a, b", "c"] }],
  });
  const table = openTable({ kind: "json", text });
  assert.deepEqual(tableRows(table, loginNote)[0].tags, ["a, b", "c"]);
  assert.equal(table.isIncomplete, true);
});

test("a header switched on later gives the columns their meaning", () => {
  const table = openTable(
    sheets("csv", [["Mandataire"], ["203.0.113.1:80"], ["203.0.113.2:80"]]),
  );
  assert.equal(table.hasHeader, false);
  assert.deepEqual(withHeader(table, true).mapping, ["proxy"]);
});

test("AdsPower's change-IP link is read from its text export", () => {
  const lines = [
    "name=a",
    "proxy=203.0.113.1:80",
    "proxyurl=https://r.example/c",
  ];
  const table = openTable(
    sheets(
      "txt",
      lines.map((line) => [line]),
    ),
  );
  assert.deepEqual(table.mapping, ["name", "proxy", "rotationUrl"]);
});

test("columns beyond the 200th are left out, and empty ones are not counted", () => {
  const wide = (width) => [
    ["Name", ...Array(width - 2).fill(""), "far"],
    ["Shop 1"],
  ];
  const table = openTable(sheets("xlsx", wide(16_384)));
  assert.equal(table.mapping.length, 200);
  assert.equal(table.leftOutColumns, 16_184);
  assert.deepEqual(tableRows(table, loginNote), [{ row: 2, name: "Shop 1" }]);
  assert.equal(openTable(sheets("xlsx", wide(200))).leftOutColumns, 0);
  const trailing = openTable(
    sheets("xlsx", [["Name", ...Array(500).fill(" ")], ["Shop 1"]]),
  );
  assert.deepEqual(trailing.mapping, ["name"]);
  assert.equal(trailing.leftOutColumns, 0);
});

test("keys of AdsPower's text that Owl does not know are named", () => {
  const lines = ["name=a", "proxy=203.0.113.1:80", "пароль=x", "пароль=y"];
  const table = openTable(
    sheets(
      "txt",
      lines.map((line) => [line]),
    ),
  );
  assert.deepEqual(table.leftOutKeys, ["пароль"]);
});

/** What the dialog sends for a proxy that has to be refused. */
const REFUSED = "unreadable://";
const ADDRESS = "203.0.113.1";

/**
 * How tables are read, at one glance: a table's lines, and what its first
 * profile becomes. Named are its proxy as the backend gets it, its note, a name
 * other than "A" and the dialog's own issues; "refused" makes no profile. A
 * line that starts with `{` is a profile called "A" in a JSON list. One proxy is
 * stored, under the name in `STORED`.
 */
const READINGS = {
  "the proxy's address under its many names": `
Name|Address|Port|Login|Password ⏎ A|203.0.113.1|80|u|p  →  http://u:p@203.0.113.1:80
Name|Server|Port|Login|Password ⏎ A|203.0.113.1|80|u|p  →  http://u:p@203.0.113.1:80
Название|Адрес|Порт|Логин|Пароль ⏎ A|203.0.113.1|80|u|p  →  http://u:p@203.0.113.1:80
Название|Сервер|Порт|Логин|Пароль ⏎ A|203.0.113.1|80|u|p  →  http://u:p@203.0.113.1:80
Название|Прокси хост|Прокси порт|Прокси логин|Прокси пароль ⏎ A|203.0.113.1|80|u|p  →  http://u:p@203.0.113.1:80
Название|IP|Порт|Логин от прокси|Пароль от прокси ⏎ A|203.0.113.1|80|u|p  →  http://u:p@203.0.113.1:80
Name|Address|Note ⏎ A|Baker Street 1|x  →  no proxy | note x`,
  "parts of a proxy without an address": `
Name|Host|Port ⏎ A|203.0.113.1|  →  refused | PROXY_INCOMPLETE
Name|Host|Port|Login|Password ⏎ A||80|u|p  →  refused | PROXY_INCOMPLETE
Name|Host|Port ⏎ A||80  →  refused | PROXY_INCOMPLETE
Name|Endpoint|Port|Login|Password ⏎ A|203.0.113.1|80|u|p  →  refused | PROXY_INCOMPLETE
Name|Proxy|Proxy login|Proxy password ⏎ A||u|p  →  refused | PROXY_INCOMPLETE
Name|Proxy|Proxy type ⏎ A||socks5  →  refused | PROXY_INCOMPLETE
Name|Type|Proxy ⏎ A|4G|  →  refused | PROXY_INCOMPLETE
Name|Proxy|Proxy name ⏎ A||DE 1  →  refused | PROXY_INCOMPLETE
Name|Host|Port|Login|Password ⏎ A||||  →  no proxy
Name|Host|Port ⏎ A|no proxy|80  →  no proxy`,
  "a stored proxy's name": `
Name|Proxy ⏎ A|DE 1  →  DE 1
Name|Type|Proxy ⏎ A|SOCKS5|DE 1  →  DE 1
Name|Type|Proxy ⏎ A|4G|DE 1  →  DE 1
Name|Type|Proxy ⏎ A|SOCKS5|My DE proxy  →  My DE proxy
Name|Proxy|Proxy login|Proxy password ⏎ A|DE 1|u|p  →  DE 1 | PROXY_LOGIN_CONFLICT
Name|Type|Proxy ⏎ A|SOCKS5|mail.ru 1  →  mail.ru 1
Name|Type|Proxy ⏎ A|SOCKS5|mail.ru  →  mail.ru
Name|Proxy|Proxy login|Proxy password ⏎ A|mail.ru 1|u|p  →  mail.ru 1 | PROXY_LOGIN_CONFLICT
Name|Type|Proxy ⏎ A|SOCKS5|203.0.113.1 1080  →  socks5://203.0.113.1:1080
Name|Type|Proxy ⏎ A|SOCKS5|localhost 1080 u p  →  localhost 1080 u p
Name|Proxy ⏎ A|NO  →  NO
Name|Type|Proxy ⏎ A|SOCKS5|NO  →  NO
Name|Proxy|Proxy type|Proxy address ⏎ A|NO|socks5|203.0.113.1:80  →  NO
Name|Proxy name|Host|Port ⏎ A|NO||  →  refused | PROXY_INCOMPLETE
Name|Proxy name|Host|Port ⏎ A|None||  →  no proxy`,
  "a word for no proxy, when no stored proxy is called so": `
Name|Proxy ⏎ A|no  →  no proxy
Name|Proxy ⏎ A|None  →  no proxy
Name|Proxy ⏎ A|Direct  →  no proxy
Name|Proxy|Proxy type|Proxy address ⏎ A|None||  →  no proxy
Name|Proxy|Proxy type|Proxy address ⏎ A|None|socks5|203.0.113.1:80  →  None`,
  "a Type column that may be the account's": `
Name|Type|Proxy ⏎ A|Farm|203.0.113.1:80  →  203.0.113.1:80
Name|Type|Proxy ⏎ A|Farm|  →  no proxy
Название|Тип|IP|Порт|Логин|Пароль ⏎ A|Фарм|203.0.113.1|80|u|p  →  http://u:p@203.0.113.1:80
Name|Type|Proxy ⏎ A|Premium|203.0.113.1:80 ⏎ B|Shared|203.0.113.2:80  →  203.0.113.1:80
Name|Type|Proxy ⏎ A|Farm|203.0.113.1:80 ⏎ B|SOCKS5|203.0.113.2:80  →  refused | PROXY_TYPE_UNKNOWN
Name|Type|Proxy ⏎ A|SOCKS5|203.0.113.1:80 ⏎ B|Farm|203.0.113.2:80  →  socks5://203.0.113.1:80
Name|Type|Proxy ⏎ A|SOCKS5 DE|203.0.113.1:80  →  socks5://203.0.113.1:80 | PROXY_TYPE_ASSUMED
Name|Protocol|Proxy ⏎ A|Farm|203.0.113.1:80  →  refused | PROXY_TYPE_UNKNOWN`,
  "a proxy written as an object": `
{"proxy":{"server":"http://203.0.113.1:80"}}  →  http://203.0.113.1:80
{"proxy":{"server":"http://203.0.113.1:80","username":"u","password":"p"}}  →  http://u:p@203.0.113.1:80
{"proxy":{"server":"http://localhost:80"}}  →  http://localhost:80
{"proxy":{"url":"socks5://u:p@203.0.113.1:80"}}  →  socks5://u:p@203.0.113.1:80
{"proxy":{"uri":"vless://id@h.example.com:443?type=tcp#a"}}  →  vless://id@h.example.com:443?type=tcp#a
{"proxy":{"address":"203.0.113.1:80"}}  →  http://203.0.113.1:80
{"proxy":{"address":"203.0.113.1:80:u:p"}}  →  203.0.113.1:80:u:p
{"proxy":{"type":"socks5","address":"2001:db8::1","port":80}}  →  socks5://[2001:db8::1]:80
{"proxy":{"address":"203.0.113.1","port":80}}  →  http://203.0.113.1:80
{"proxy":{"protocol":"socks5","ip":"203.0.113.1","port":80,"login":"u","pass":"p"}}  →  socks5://u:p@203.0.113.1:80
{"proxy":{"proxy_type":"socks5","proxy_host":"203.0.113.1","proxy_port":"80"}}  →  socks5://203.0.113.1:80
{"proxy":{"host":"203.0.113.1","port":80,"url":"https://r.example/change"}}  →  http://203.0.113.1:80
{"proxy":{"host":"203.0.113.1","port":80,"url":"http://203.0.113.9:81"}}  →  http://203.0.113.1:80
{"proxy":{"ip":"203.0.113.9","url":"socks5://203.0.113.1:80"}}  →  socks5://203.0.113.1:80
{"proxy":{"type":"socks5","proxy_type":"","host":"203.0.113.1","port":80}}  →  socks5://203.0.113.1:80
{"proxy":{"url":"https://r.example/change"}}  →  refused
{"proxy":{"id":7}}  →  refused
{"proxy":{"uuid":"b7e1"}}  →  refused
{"proxy":{"where":{"to":"203.0.113.1:80"}}}  →  refused
{"proxy":{"server":"http://u:p@203.0.113.1:80","username":"x"}}  →  refused
{"proxy":{"type":"tuic","host":"203.0.113.1","port":80}}  →  refused | PROXY_TYPE_UNKNOWN
{"proxy":{"host":"","port":80,"login":"u"}}  →  refused | PROXY_INCOMPLETE
{"proxy":{"type":"none","id":7}}  →  no proxy
{"proxy":{"enabled":false,"host":"203.0.113.1","port":80}}  →  no proxy
{"proxy":{"server":"direct"}}  →  no proxy
{"proxy":{"type":"http","host":"","port":0,"login":null,"tags":[]}}  →  no proxy
{"proxy":{}}  →  no proxy
{"proxy":null}  →  no proxy`,
  "the type": `
Name|Type|IP|Port|Login|Password ⏎ A|SOCKS5|203.0.113.1|1080|u|p  →  socks5://u:p@203.0.113.1:1080
Name|Protocol|Proxy ⏎ A|socks 5|203.0.113.1:1080  →  socks5://203.0.113.1:1080
Название|IP|Порт|Тип|Логин|Пароль ⏎ A|203.0.113.1|1080|SOCKS5|u|p  →  socks5://u:p@203.0.113.1:1080
Название|IP|Порт|Протокол ⏎ A|203.0.113.1|80|HTTP(S)  →  http://203.0.113.1:80
Name|IP|Port|Kind ⏎ A|203.0.113.1|1080|SOCKS5  →  socks5://203.0.113.1:1080
Name|Type|Note|Proxy ⏎ A|shop|x|203.0.113.1:80  →  203.0.113.1:80 | note x
Name|Type|IP|Port ⏎ A|SOCKS5 mobile|203.0.113.1|1080  →  socks5://203.0.113.1:1080
Name|Type|IP|Port ⏎ A|no proxy||  →  no proxy
Name|Type|Proxy ⏎ A|SOCKS5|203.0.113.1 80 u p # Berlin  →  socks5://203.0.113.1:80:u:p
Name|Proxy ⏎ A|u:a@:b@203.0.113.1:80  →  u:a@:b@203.0.113.1:80
Name|Proxy ⏎ A|203.0.113.1;80;u;p://x  →  203.0.113.1;80;u;p://x
Name|Type|Proxy ⏎ A|SOCKS5|203.0.113.1:80@user:1234  →  socks5://user:1234@203.0.113.1:80
Name|Type|Proxy ⏎ A|SOCKS5|203.0.113.1:80@203.0.113.2:90  →  socks5://203.0.113.1:80@203.0.113.2:90
Name|Type|Proxy ⏎ A|SOCKS5|gw.example.com:80@user:1234  →  gw.example.com:80@user:1234`,
  "a type that names no single protocol": `
Name|Type|IP|Port|Login|Password ⏎ A|HTTP/SOCKS5|203.0.113.1|80|u|p  →  http://u:p@203.0.113.1:80 | PROXY_TYPE_ASSUMED
Name|Type|IP|Port|Login|Password ⏎ A|socks5, http|203.0.113.1|80|u|p  →  http://u:p@203.0.113.1:80 | PROXY_TYPE_ASSUMED
Name|Type|IP|Port ⏎ A|SOCKS4/5|203.0.113.1|1080  →  socks5://203.0.113.1:1080 | PROXY_TYPE_ASSUMED
Name|Type|IP|Port|Login|Password ⏎ A|Мобильный|203.0.113.1|80|u|p  →  http://u:p@203.0.113.1:80 | PROXY_TYPE_ASSUMED
Name|Type|Proxy ⏎ A|4G|203.0.113.1:80:u:p  →  http://203.0.113.1:80:u:p | PROXY_TYPE_ASSUMED
Name|Type|Proxy ⏎ A|Residential|socks5://u:p@203.0.113.1:80  →  socks5://u:p@203.0.113.1:80`,
  "a type nobody knows": `
Name|Type|IP|Port|Login|Password ⏎ A|tuic|203.0.113.1|80|u|p  →  refused | PROXY_TYPE_UNKNOWN
Name|Proxy type|IP|Port|Login|Password ⏎ A|Быстрый|203.0.113.1|80|u|p  →  refused | PROXY_TYPE_UNKNOWN
Название|Тип|Прокси ⏎ A|соксы|203.0.113.1:80  →  refused | PROXY_TYPE_UNKNOWN
Name|Type|Proxy ⏎ A|tuic|  →  refused | PROXY_TYPE_UNKNOWN
Name|Proxy ⏎ A|быстрый://u:p@203.0.113.1:80  →  refused | PROXY_TYPE_UNKNOWN
Name|Type|Proxy ⏎ A|SOCKS5|HTTP/SOCKS5://u:p@203.0.113.1:80  →  refused | PROXY_TYPE_UNKNOWN`,
  "whose login it is": `
Name|Login|Password|Host|Port|Proxy login ⏎ A|u|p|203.0.113.1|80|pu  →  http://pu@203.0.113.1:80 | note Login: u
Name|Login|Password|Host|Port|Proxy login|Proxy password ⏎ A|u|p|203.0.113.1|80|pu|pp  →  http://pu:pp@203.0.113.1:80 | note Login: u
Email|Password|Host|Port ⏎ me@example.com|p|203.0.113.1|80  →  name none | http://203.0.113.1:80
Name|IP:Port|Login|Password ⏎ A|203.0.113.1:80|u|p  →  http://u:p@203.0.113.1:80
Name|Host:Port|User|Pass ⏎ A|203.0.113.1:80|u|p  →  http://u:p@203.0.113.1:80
Название|Прокси (IP:порт)|Логин|Пароль ⏎ A|203.0.113.1:80|u|p  →  http://u:p@203.0.113.1:80
Name|Proxy|Login|Password ⏎ A|203.0.113.1:80|u|p  →  203.0.113.1:80 | note Login: u
Name|IP|Port|Login:Password ⏎ A|203.0.113.1|80|u:p  →  http://u:p@203.0.113.1:80
Name|Login:Password ⏎ A|u:p  →  no proxy
Name|login:password@ip:port|Login|Password ⏎ A|x:y@203.0.113.1:80|u|p  →  x:y@203.0.113.1:80 | note Login: u
Name|Host|Port|Password ⏎ A|203.0.113.1|80|p  →  http://:p@203.0.113.1:80`,
  "without a header": `
203.0.113.1|80|u1|p#1 ⏎ 203.0.113.2|80|u2|p2 ⏎ 203.0.113.3|80|u3|p3  →  name none | http://u1:p%231@203.0.113.1:80
203.0.113.1:80|u1:p1 ⏎ 203.0.113.2:80|u2:p2  →  name none | http://u1:p1@203.0.113.1:80
A|203.0.113.1:80|u1:p1 ⏎ B|203.0.113.2:80|u2:p2  →  http://u1:p1@203.0.113.1:80
203.0.113.1:80|u1|p1 ⏎ 203.0.113.2:80|u2|p2  →  name none | http://u1:p1@203.0.113.1:80
203.0.113.1|80|u1:p1 ⏎ 203.0.113.2|80|u2:p2  →  name none | http://u1:p1@203.0.113.1:80
A|203.0.113.1|1080|socks5|u1|p1 ⏎ B|203.0.113.2|1080|socks5|u2|p2  →  socks5://u1:p1@203.0.113.1:1080
socks5|u:p@203.0.113.1:1080 ⏎ socks5|u:p@203.0.113.2:1080  →  name none | socks5://u:p@203.0.113.1:1080
A|203.0.113.1:80:x:y|u1:p1 ⏎ B|203.0.113.2:80:x:y|u2:p2  →  203.0.113.1:80:x:y
203.0.113.1:80|me@example.com:p1 ⏎ 203.0.113.2:80|we@example.com:p2  →  name none | 203.0.113.1:80
me:p1|203.0.113.1:80 ⏎ we:p2|203.0.113.2:80  →  name none | 203.0.113.1:80
203.0.113.1:80|Shop 1|main ⏎ 203.0.113.2:80|Shop 2|spare  →  name Shop 1 | 203.0.113.1:80
A|203.0.113.1:80|Berlin|active ⏎ B|203.0.113.2:80|Kyiv|banned  →  203.0.113.1:80
A|203.0.113.1|80|DE|mobile ⏎ B|203.0.113.2|80|US|mobile  →  http://203.0.113.1:80
A|203.0.113.1:80|Berlin|2026 ⏎ B|203.0.113.2:80|Kyiv|2025  →  203.0.113.1:80
203.0.113.1:80|Ivan|Moscow ⏎ 203.0.113.2:80|Maria|Kazan  →  name Ivan | 203.0.113.1:80
203.0.113.1:80|Иван|a1b2c3 ⏎ 203.0.113.2:80|Мария|d4e5f6  →  name Иван | 203.0.113.1:80
A|203.0.113.1:80|shopuser|kT93xWq ⏎ B|203.0.113.2:80|shopuser|kT93xWq  →  http://shopuser:kT93xWq@203.0.113.1:80
A|203.0.113.1:80|user77|184467 ⏎ B|203.0.113.2:80|user78|907324  →  http://user77:184467@203.0.113.1:80`,
  "numbers a spreadsheet cut short": `
Name|Note ⏎ 1.23457E+15|x  →  name 1.23457E+15 | no proxy | note x | DIGITS_LOST
Name|Host|Port|Login|Password ⏎ A|203.0.113.1|80|u|8,1E+11  →  http://u:8%2C1E%2B11@203.0.113.1:80 | DIGITS_LOST
Name|Balance ⏎ A|1.23E+15  →  no proxy`,
};

const STORED = new Set(["NO"]);

const contentOf = (lines) =>
  lines[0].startsWith("{")
    ? {
        kind: "json",
        text: JSON.stringify([{ name: "A", ...JSON.parse(lines[0]) }]),
      }
    : sheets(
        "csv",
        lines.map((line) => line.split("|")),
      );

function firstReading(lines) {
  const table = openTable(contentOf(lines));
  const [{ row, name, proxy, note }] = tableRows(table, loginNote, STORED);
  const issues = tableRemarks(table, STORED).get(row) ?? [];
  return [
    name !== "A" && `name ${name ?? "none"}`,
    proxy === REFUSED ? "refused" : (proxy ?? "no proxy"),
    note && `note ${note}`,
    issues.map(({ code }) => code).join(", "),
  ]
    .filter(Boolean)
    .join(" | ");
}

for (const [title, readings] of Object.entries(READINGS)) {
  test(`read as meant: ${title}`, () => {
    for (const reading of readings.trim().split("\n")) {
      const [lines, expected] = reading.split("  →  ");
      assert.equal(firstReading(lines.split(" ⏎ ")), expected, lines);
    }
  });
}

test("a problem names the value it is about", () => {
  const remarks = (type) =>
    tableRemarks(
      openTable(
        sheets("csv", [
          ["Name", "Type", "IP", "Port"],
          ["A", type, ADDRESS, "80"],
        ]),
      ),
    ).get(2);
  assert.deepEqual(remarks("tuic"), [
    {
      severity: "error",
      field: "proxy",
      code: "PROXY_TYPE_UNKNOWN",
      params: { type: "tuic" },
    },
  ]);
  assert.deepEqual(remarks("4G"), [
    {
      severity: "warning",
      field: "proxy",
      code: "PROXY_TYPE_ASSUMED",
      params: { type: "4G", taken: "HTTP" },
    },
  ]);
});

test("a proxy a program's list gives and Owl cannot use refuses its row", () => {
  const table = openTable({
    kind: "json",
    text: JSON.stringify({
      allProfilesCount: 3,
      profiles: [
        { name: "A", proxy: { mode: "gologin", autoProxyRegion: "us" } },
        { name: "B", proxy: { mode: "none", port: 80, customName: "old" } },
        { name: "C", proxy: { mode: "http", port: 80, username: "u" } },
      ],
    }),
  });
  assert.deepEqual(
    tableRows(table, loginNote).map(({ proxy }) => proxy),
    [REFUSED, undefined, REFUSED],
  );
  assert.deepEqual(tableRemarks(table).get(1)[0].params, { type: "gologin" });
});

test("a product's profile that only refers to a proxy is refused", () => {
  const rowsOf = (answer) =>
    tableRows(
      openTable({ kind: "json", text: JSON.stringify(answer) }),
      loginNote,
    ).map(({ proxy }) => proxy);
  assert.deepEqual(
    rowsOf({
      data: [
        { title: "A", proxy: { uuid: "b7e1" } },
        { title: "B", proxy: null },
      ],
    }),
    [REFUSED, undefined],
  );
  assert.deepEqual(
    rowsOf({
      per_page: 50,
      data: [
        { name: "A", proxy: { id: 7, type: "http" } },
        { name: "B", proxy: {} },
      ],
    }),
    [REFUSED, undefined],
  );
  assert.deepEqual(
    rowsOf({
      data: {
        list: [
          { name: "A", user_proxy_config: { proxyid: "7" } },
          { name: "B", user_proxy_config: { proxy_soft: "other" } },
          // AdsPower's name for the change IP link.
          {
            name: "C",
            user_proxy_config: { proxy_url: "http://203.0.113.9:81" },
          },
        ],
      },
    }),
    [REFUSED, undefined, undefined],
  );
  assert.deepEqual(
    rowsOf({
      owl_profiles: 1,
      profiles: [
        { name: "A", proxy: { server: "http://203.0.113.1:80" } },
        { name: "B", proxy: { id: 7 } },
        { name: "C", proxy: "" },
      ],
    }),
    ["http://203.0.113.1:80", REFUSED, undefined],
  );
});
