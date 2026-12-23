import assert from "node:assert/strict";
import test from "node:test";
import {
  HEADER_ALIASES,
  normaliseHeader,
  recogniseSource,
  tableFromKeyValueText,
} from "./aliases.ts";

test("headers differing in case, spaces, _, - and BOM are one header", () => {
  for (const header of [
    "Proxy Type",
    "proxy_type",
    "PROXY-TYPE",
    "\ufeffproxytype",
  ]) {
    assert.equal(normaliseHeader(header), "proxytype", header);
  }
});

test("every header of Owl's example is known in both languages", () => {
  const english =
    "Name,Proxy,Proxy name,Change IP link,Cookies,Note,Tags,Group,Status,Start pages,2FA key,Language";
  const russian =
    "Название,Прокси,Название прокси,Ссылка для смены IP,Cookie,Заметка,Теги,Группа,Статус,Стартовые страницы,Ключ 2FA,Язык";
  const fields = [
    "name",
    "proxy",
    "proxyName",
    "rotationUrl",
    "cookies",
    "note",
    "tags",
    "group",
    "status",
    "startUrls",
    "totp",
    "language",
  ];
  for (const line of [english, russian]) {
    const headers = line.split(",");
    assert.deepEqual(
      headers.map((h) => HEADER_ALIASES[normaliseHeader(h)]),
      fields,
    );
    assert.equal(recogniseSource(headers), "owl");
  }
});

test("Octo's sample CSV is recognised and its columns are known", () => {
  // https://static.octobrowser.net/client/octo-mass-add-profiles-en.csv
  const headers = [
    "Profile name",
    "Description",
    "Proxy",
    "Cookie",
    "User Agent",
    "Folder",
  ];
  assert.equal(recogniseSource(headers), "octo");
  assert.deepEqual(
    headers.map((h) => HEADER_ALIASES[normaliseHeader(h)]),
    ["name", "note", "proxy", "cookies", undefined, "group"],
  );
});

test("AdsPower's template keys are recognised", () => {
  const headers = [
    "name",
    "remark",
    "username",
    "password",
    "fakey",
    "cookie",
    "proxytype",
    "proxy",
  ];
  assert.equal(recogniseSource(headers), "adspower");
  assert.equal(HEADER_ALIASES.fakey, "totp");
  assert.equal(HEADER_ALIASES.password, "accountPassword");
});

test("a GoLogin CSV export is recognised", () => {
  const headers = [
    "_id",
    "name",
    "notes",
    "proxy",
    "os",
    "cookies",
    "navigator.resolution",
    "navigator.userAgent",
  ];
  assert.equal(recogniseSource(headers), "gologin");
});

test("a table of unknown origin has no source", () => {
  assert.equal(recogniseSource(["Name", "Proxy", "Balance"]), null);
  assert.equal(recogniseSource(["Name"]), null);
  assert.equal(recogniseSource(["Proxy", "Note"]), null);
});

// https://help.adspower.com/docs/Bulk-Create
const ADSPOWER_TXT = `name=name1
remark=content1
tab=https://mail.google.com/mail,https://www.adspower.com/download
username=abcde@gmail.com
password=123456789
cookie=[{"name":"a",
"value":"b=c"}]
proxytype=socks5
proxy=192.168.0.1:8000:myproxy:password
************************************
name=name2
proxytype=noproxy
`;

test("AdsPower's TXT blocks become rows", () => {
  const table = tableFromKeyValueText(ADSPOWER_TXT.replaceAll("\n", "\r\n"));
  assert.equal(table.source, "adspower");
  assert.deepEqual(table.headers, [
    "name",
    "remark",
    "tab",
    "username",
    "password",
    "cookie",
    "proxytype",
    "proxy",
  ]);
  assert.equal(table.rows.length, 2);
  assert.equal(table.rows[0][5], '[{"name":"a",\n"value":"b=c"}]');
  assert.equal(table.rows[0][7], "192.168.0.1:8000:myproxy:password");
  assert.deepEqual(table.rows[1], ["name2", "", "", "", "", "", "", ""]);
});

test("a key AdsPower's page does not list is left out, not added to a value", () => {
  const { headers, rows } = tableFromKeyValueText(
    [
      "name=name1",
      "remark=first line",
      "second line",
      "emailpassword=SECRET",
      "more of it",
      "proxy=203.0.113.1:80:u:p",
      "backup-email2=me@example.com",
    ].join("\n"),
  );
  assert.deepEqual(headers, ["name", "remark", "proxy"]);
  assert.deepEqual(rows, [
    ["name1", "first line\nsecond line", "203.0.113.1:80:u:p"],
  ]);
});

test("any short name before = begins a field, and unknown ones are named", () => {
  const { headers, rows, leftOutKeys } = tableFromKeyValueText(
    [
      "name=name1",
      "remark=first line",
      "second line, see https://a.example/?page=2",
      "email password=SECRET1",
      "пароль=SECRET2",
      "key: mail=SECRET3",
      "a tail of the unknown field",
      "proxy = 203.0.113.1:80:u:p",
      "cookie=[",
      '  {"name": "sid", "value": "a="}',
      "]",
    ].join("\n"),
  );
  assert.deepEqual(headers, ["name", "remark", "proxy", "cookie"]);
  assert.deepEqual(rows, [
    [
      "name1",
      "first line\nsecond line, see https://a.example/?page=2",
      "203.0.113.1:80:u:p",
      '[\n  {"name": "sid", "value": "a="}\n]',
    ],
  ]);
  assert.deepEqual(leftOutKeys, ["email password", "пароль", "key: mail"]);
});

test("the older Russian names of the columns are still known", () => {
  assert.equal(HEADER_ALIASES[normaliseHeader("Куки")], "cookies");
  assert.equal(
    HEADER_ALIASES[normaliseHeader("Ссылка смены IP")],
    "rotationUrl",
  );
});

test("other text is not taken for AdsPower's TXT", () => {
  assert.equal(tableFromKeyValueText("1.2.3.4:80\n5.6.7.8:81"), null);
  assert.equal(tableFromKeyValueText("sid=1; theme=dark"), null);
  assert.equal(tableFromKeyValueText("name,proxy\na,b"), null);
});
