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

const { rowsAsText, tableRemarks, toTableRows } = await import("./rows.ts");

const build = (mapping, rows, extra = {}) =>
  toTableRows({
    rows,
    mapping,
    hasHeader: false,
    loginNote: (login) => `Login: ${login}`,
    ...extra,
  });

test("a row keeps its line number and only what it holds", () => {
  assert.deepEqual(
    build(
      ["name", "proxy", "note"],
      [
        ["Name", "Proxy", "Note"],
        [" Shop 1 ", "", ""],
        ["", "", ""],
        [],
        ["Shop 2", "1.2.3.4:80", "main"],
      ],
      { hasHeader: true },
    ),
    [
      { row: 2, name: "Shop 1" },
      { row: 5, name: "Shop 2", proxy: "1.2.3.4:80", note: "main" },
    ],
  );
});

test("the header is the first row that holds anything", () => {
  assert.deepEqual(
    build(["name"], [[""], ["Name"], ["Shop 1"]], { hasHeader: true }),
    [{ row: 3, name: "Shop 1" }],
  );
});

test("rows of a converted file are numbered from its first record", () => {
  assert.deepEqual(
    build(["name"], [["Name"], ["Shop 1"]], {
      hasHeader: true,
      headerIsAdded: true,
    }),
    [{ row: 1, name: "Shop 1" }],
  );
});

test("a row with nothing in the chosen columns makes no profile", () => {
  assert.deepEqual(
    build(
      ["name", "skip", "accountPassword"],
      [
        ["", "12", "secret"],
        ["Shop", "", ""],
      ],
    ),
    [{ row: 2, name: "Shop" }],
  );
});

const SPLIT = [
  "proxyType",
  "proxyHost",
  "proxyPort",
  "proxyUser",
  "proxyPassword",
];
const proxyOf = (cells, mapping = SPLIT) => build(mapping, [cells])[0]?.proxy;

test("split proxy columns become one address with an encoded login", () => {
  assert.equal(
    proxyOf(["SOCKS5", "1.2.3.4", "1080", "user", "p@ss:1/2"]),
    "socks5://user:p%40ss%3A1%2F2@1.2.3.4:1080",
  );
  assert.equal(
    proxyOf(["", "h.example.com", "8080", "", ""]),
    "http://h.example.com:8080",
  );
  assert.equal(
    proxyOf(["http", "2001:db8::1", "80", "", ""]),
    "http://[2001:db8::1]:80",
  );
  assert.equal(
    proxyOf(["HTTP/HTTPS", "h.example.com", "80", "u", ""]),
    "http://u@h.example.com:80",
  );
});

test("a host column that already holds the port is read as it is", () => {
  assert.equal(
    proxyOf(["socks5", "1.2.3.4:1080", "", "u", "p"]),
    "socks5://u:p@1.2.3.4:1080",
  );
});

test("a proxy whose port is missing is refused, not left out", () => {
  assert.equal(proxyOf(["http", "1.2.3.4", "", "", ""]), "unreadable://");
});

test("no proxy is no proxy, however the other program writes it", () => {
  for (const type of ["noproxy", "No proxy", "none", "direct", "Без прокси"]) {
    assert.equal(
      build(["name", "proxyType", "proxyHost"], [["a", type, ""]])[0].proxy,
      undefined,
      type,
    );
  }
});

test("a type column completes an address without a type", () => {
  const mapping = ["proxyType", "proxy"];
  assert.equal(
    proxyOf(["socks5", "1.2.3.4:1080:u:p"], mapping),
    "socks5://1.2.3.4:1080:u:p",
  );
  assert.equal(
    proxyOf(["http", "socks5://u:p@1.2.3.4:1080"], mapping),
    "socks5://u:p@1.2.3.4:1080",
  );
  assert.equal(proxyOf(["noproxy", "1.2.3.4:1080"], mapping), undefined);
});

test("a whole proxy wins over its parts", () => {
  assert.equal(
    proxyOf(
      ["1.2.3.4:80", "5.6.7.8", "90"],
      ["proxy", "proxyHost", "proxyPort"],
    ),
    "1.2.3.4:80",
  );
});

test("tags are split, cleaned and not repeated", () => {
  assert.deepEqual(
    build(["name", "tags", "tags"], [["a", "x, y;z ,, x", "Y; q"]])[0].tags,
    ["x", "y", "z", "Y", "q"],
  );
});

test("start pages are split without breaking an address", () => {
  const pages = (cell) => build(["startUrls"], [[cell]])[0].startUrls;
  assert.deepEqual(pages("https://a.com, https://b.com\nhttps://c.com"), [
    "https://a.com",
    "https://b.com",
    "https://c.com",
  ]);
  assert.deepEqual(pages("a.com,b.com;c.com/x"), ["a.com", "b.com", "c.com/x"]);
  assert.deepEqual(pages("https://maps.example.com/@55.75,37.61;z"), [
    "https://maps.example.com/@55.75,37.61;z",
  ]);
});

test("an account login goes to the note, its password goes nowhere", () => {
  const [row] = build(
    ["note", "accountLogin", "accountPassword"],
    [["main", "me@example.com", "hunter2"]],
  );
  assert.equal(row.note, "main\nLogin: me@example.com");
  assert.ok(!JSON.stringify(row).includes("hunter2"));
});

test("a password column the person maps to the note is kept there", () => {
  assert.equal(
    build(["accountLogin", "note"], [["me", "hunter2"]])[0].note,
    "hunter2\nLogin: me",
  );
});

test("cookies survive untouched, line breaks included", () => {
  const jar =
    ".a.com\tTRUE\t/\tTRUE\t0\tsid\t1\n.a.com\tTRUE\t/\tTRUE\t0\tb\t2";
  assert.equal(build(["cookies"], [[jar]])[0].cookies, jar);
});

test("a name never holds a line break", () => {
  assert.equal(build(["name"], [["Shop\n 1"]])[0].name, "Shop 1");
});

test("the rows that failed are given back as they were, under their header", () => {
  const rows = [
    ["Name", "Note"],
    ["Shop 1", "a"],
    ["Shop 2", 'two\nlines "here"'],
  ];
  assert.equal(
    rowsAsText({ rows, hasHeader: true }, [3]),
    'Name\tNote\nShop 2\t"two\nlines ""here"""',
  );
  assert.equal(
    rowsAsText({ rows, hasHeader: true, headerIsAdded: true }, [1]),
    "Name\tNote\nShop 1\ta",
  );
  assert.equal(
    rowsAsText({ rows: rows.slice(1), hasHeader: false }, [1]),
    "Shop 1\ta",
  );
});

test("a login keeps its characters when a type is added before the address", () => {
  assert.equal(
    proxyOf(["socks5", "u:p%41@1.2.3.4:1080"], ["proxyType", "proxy"]),
    "socks5://u:p%2541@1.2.3.4:1080",
  );
  assert.equal(
    proxyOf(["socks5", "1.2.3.4;1080;u;p"], ["proxyType", "proxy"]),
    "socks5://1.2.3.4:1080:u:p",
  );
});

test("a proxy column with only an address takes its port from the port column", () => {
  assert.equal(
    proxyOf(
      ["1.2.3.4", "8080.0", "u", "p"],
      ["proxy", "proxyPort", "proxyUser", "proxyPassword"],
    ),
    "http://u:p@1.2.3.4:8080",
  );
});

const WITH_LOGIN = ["proxy", "proxyUser", "proxyPassword"];

test("login columns complete a cell that holds only the address", () => {
  for (const [cell, expected] of [
    ["203.0.113.1:80", "http://u:p%40@203.0.113.1:80"],
    ["203.0.113.1 80", "http://u:p%40@203.0.113.1:80"],
    ["203.0.113.1:80 # Berlin", "http://u:p%40@203.0.113.1:80"],
    ["socks5://gw.example.com:1080/", "socks5://u:p%40@gw.example.com:1080"],
    ["[2001:db8::1]:80", "http://u:p%40@[2001:db8::1]:80"],
  ]) {
    assert.equal(proxyOf([cell, "u", "p@"], WITH_LOGIN), expected, cell);
  }
  assert.equal(
    proxyOf(
      ["socks5", "203.0.113.1:80", "u", "p"],
      ["proxyType", ...WITH_LOGIN],
    ),
    "socks5://u:p@203.0.113.1:80",
  );
});

const remarksOf = (mapping, cells) =>
  tableRemarks({ rows: [cells], mapping, hasHeader: false });

test("a proxy with a login of its own keeps it, and says so when another is given", () => {
  for (const cell of [
    "203.0.113.1:80:own:secret",
    "own:secret:203.0.113.1:80",
    "own:secret@203.0.113.1:80",
    "203.0.113.1:80@own:secret",
    "http://own:s%65cret@203.0.113.1:80",
    "203.0.113.1;80;own;secret",
    "[2001:db8::1]:80:own:secret",
  ]) {
    assert.equal(proxyOf([cell, "u", "p"], WITH_LOGIN), cell);
    const [issue] = remarksOf(WITH_LOGIN, [cell, "u", "p"]).get(1);
    assert.deepEqual(
      issue,
      { severity: "warning", field: "proxy", code: "PROXY_LOGIN_CONFLICT" },
      cell,
    );
    assert.equal(remarksOf(WITH_LOGIN, [cell, "own", "secret"]).size, 0, cell);
    assert.equal(remarksOf(WITH_LOGIN, [cell, "", ""]).size, 0, cell);
  }
  assert.equal(remarksOf(WITH_LOGIN, ["203.0.113.1:80", "u", "p"]).size, 0);
});

test("a type completes a line whose address stands before its login", () => {
  const typed = (line) => proxyOf(["socks5", line], ["proxyType", "proxy"]);
  assert.equal(
    typed("203.0.113.1:8080@user:p/s#"),
    "socks5://user:p%2Fs%23@203.0.113.1:8080",
  );
  assert.equal(
    typed("[2001:db8::1]:80@user:secret"),
    "socks5://user:secret@[2001:db8::1]:80",
  );
  assert.equal(
    typed("user.name:12345@203.0.113.1:8080"),
    "socks5://user.name:12345@203.0.113.1:8080",
  );
  assert.equal(
    typed("us%41r:12345@203.0.113.1:8080"),
    "socks5://us%2541r:12345@203.0.113.1:8080",
  );
  // An IP with a port is the address, whatever stands after it.
  assert.equal(
    typed("203.0.113.1:8080@user:12345"),
    "socks5://user:12345@203.0.113.1:8080",
  );
  assert.equal(
    typed("203.0.113.1:8080@john.doe:99123"),
    "socks5://john.doe:99123@203.0.113.1:8080",
  );
  // Either name may be the host: without a type the check says so.
  assert.equal(
    typed("gw.example.com:8080@user:12345"),
    "gw.example.com:8080@user:12345",
  );
});

test("a host column that holds a whole proxy is read as one", () => {
  assert.equal(
    proxyOf(["", "own:secret@203.0.113.1:80", "", "", ""]),
    "own:secret@203.0.113.1:80",
  );
});

test("the apostrophe Owl's export puts before a formula is taken off", () => {
  const cells = ["'+7 999", "'@shop", "''=1", "'quoted'", "rock'n'roll"];
  const noteOf = (cell, extra) =>
    build(["note"], [["x"], [cell]], extra)[1].note;
  assert.deepEqual(
    cells.map((cell) => noteOf(cell)),
    ["+7 999", "@shop", "''=1", "'quoted'", "rock'n'roll"],
  );
  const [, copied] = rowsAsText(
    { rows: [["Note"], ["'=1+1"]], hasHeader: true },
    [2],
  ).split("\n");
  assert.equal(copied, "'=1+1", "a copied row stays harmless in a spreadsheet");
});

test("a list from a file keeps tags that hold a comma", () => {
  const tagsOf = (cell, headerIsAdded) =>
    build(
      ["name", "tags"],
      [
        ["Name", "Tags"],
        ["a", cell],
      ],
      {
        hasHeader: true,
        headerIsAdded,
      },
    )[0].tags;
  assert.deepEqual(tagsOf("a, b\nc\n", true), ["a, b", "c"]);
  assert.deepEqual(tagsOf("a, b\n", true), ["a, b"]);
  assert.deepEqual(tagsOf("a, b", true), ["a", "b"]);
  assert.deepEqual(tagsOf("a, b\nc", false), ["a", "b", "c"]);
});
