import { HEADER_ALIASES, normaliseHeader, recogniseSource } from "./aliases";
import { areProxyTypes } from "./proxy-protocol";
import type { TableField, TableSource } from "./types";

type ProxyPart = "type" | "host" | "port" | "user" | "password";

/** The words for a proxy's parts, alone or together: "IP:Port". */
const PART_WORDS: ReadonlyMap<string, ProxyPart> = new Map(
  (
    [
      ["type", "type protocol тип протокол"],
      ["host", "host ip address server хост айпи адрес сервер"],
      ["port", "port порт"],
      ["user", "login user username логин пользователь"],
      ["password", "password pass пароль"],
    ] as const
  ).flatMap(([part, words]) =>
    words.split(" ").map((word) => [word, part] as const),
  ),
);
const PART_FIELDS = {
  type: "proxyType",
  host: "proxyHost",
  port: "proxyPort",
  user: "proxyUser",
  password: "proxyPassword",
} as const satisfies Record<ProxyPart, TableField>;

const PROXY_WORD = /proxy|прокси/g;
const FILLERS: ReadonlySet<string> = new Set(["от", "для", "of", "for"]);

const PROXY_FIELDS: ReadonlySet<TableField | null> = new Set<TableField>([
  "proxy",
  "proxyName",
  "rotationUrl",
  ...Object.values(PART_FIELDS),
]);

const WORDS = /^\p{L}+$/u;
/** "Change", but not "exchange". */
const CHANGING = /(?:^|[^x])chang|rotate|rotati|refresh|смен|ротац|обнов/;
const PASSWORD = /pass|парол/;
const LINK = /url|link|ссылк/;

/** The proxy's address, or what one was once seen from. */
const BARE_IPS: ReadonlySet<string> = new Set([
  "ip",
  "ipaddress",
  "айпи",
  "ipадрес",
]);

/** A column's name, and what it says of a proxy. */
interface Header {
  key: string;
  field: TableField | null;
  /** The parts of a proxy it names, when it names nothing else. */
  parts: ReadonlySet<ProxyPart>;
}

function partsOfName(name: string): ReadonlySet<ProxyPart> {
  const words = name
    .toLowerCase()
    .replace(/user[\s_-]+name/g, "username")
    .replace(/имя[\s_-]+пользователя/g, "пользователь")
    .replace(PROXY_WORD, " ")
    // GoLogin's `proxy.mode`.
    .replace(/^\s+\.mode$/, "type")
    .split(/[^\p{L}]+/u)
    .filter((word) => word && !FILLERS.has(word));
  const parts = words.map((word) => PART_WORDS.get(word));
  return new Set(
    parts.includes(undefined) ? [] : parts.filter((part) => part !== undefined),
  );
}

/** "IP:Port" and nothing of a login, whose columns then follow. */
const isAddressName = ({ parts }: Header): boolean =>
  parts.has("host") &&
  parts.has("port") &&
  !parts.has("user") &&
  !parts.has("password");

const names = (part: ProxyPart) => (header: Header) =>
  header.parts.has(part) && header.parts.size === 1;
const namesPassword = names("password");
const namesType = names("type");
/** Also "Login:Password", which is taken apart with the cell. */
const namesLogin = ({ parts }: Header) =>
  parts.has("user") &&
  [...parts].every((part) => part === "user" || part === "password");

function fieldOf(
  key: string,
  parts: ReadonlySet<ProxyPart>,
): TableField | null {
  if (Object.hasOwn(HEADER_ALIASES, key)) return HEADER_ALIASES[key];
  if (parts.has("host") && parts.has("port")) return "proxy";
  if (parts.size > 0 && key.search(PROXY_WORD) >= 0) {
    if (parts.size === 1) return PART_FIELDS[[...parts][0]];
    return parts.has("user") && parts.size === 2 ? "proxyUser" : null;
  }
  // Every provider words "the link that changes the address" its own way.
  const isChangeIpLink =
    WORDS.test(key) &&
    CHANGING.test(key) &&
    LINK.test(key) &&
    !PASSWORD.test(key);
  return isChangeIpLink ? "rotationUrl" : null;
}

function readHeader(name: string): Header {
  const key = normaliseHeader(name);
  const parts = partsOfName(name);
  return { key, parts, field: fieldOf(key, parts) };
}

const has = (headers: readonly Header[], field: TableField): boolean =>
  headers.some((header) => header.field === field);

const withField = (
  headers: readonly Header[],
  at: number,
  field: TableField,
): Header[] =>
  headers.map((header, index) =>
    index === at ? { ...header, field } : header,
  );

/** AdsPower's `proxyurl` changes the IP, and its `ip` is not the proxy's. */
function asAdsPower(headers: readonly Header[]): Header[] {
  const hasProxy = headers.some(({ key }) => key === "proxy");
  return headers.map((header) => {
    if (BARE_IPS.has(header.key)) return { ...header, field: null };
    return header.key === "proxyurl" && hasProxy
      ? { ...header, field: "rotationUrl" }
      : header;
  });
}

/** Beside a whole proxy and without a port, an IP is only information. */
function withoutSpareIp(headers: readonly Header[]): Header[] {
  if (!has(headers, "proxy") || has(headers, "proxyPort")) return [...headers];
  return headers.map((header) =>
    BARE_IPS.has(header.key) ? { ...header, field: null } : header,
  );
}

/** Whether only a proxy's columns stand from one column to the other. */
function isUnbroken(
  headers: readonly Header[],
  one: number,
  other: number,
): boolean {
  return headers
    .slice(Math.min(one, other), Math.max(one, other) + 1)
    .every((header) => PROXY_FIELDS.has(header.field) || header.parts.size > 0);
}

/** "Address" or "Server" beside a port is where the proxy is. */
function withBareAddress(headers: readonly Header[]): Header[] {
  const port = headers.findIndex(({ field }) => field === "proxyPort");
  if (port < 0 || has(headers, "proxyHost") || has(headers, "proxy")) {
    return [...headers];
  }
  const found = [...headers.keys()].filter(
    (index) =>
      headers[index].field === null &&
      names("host")(headers[index]) &&
      isUnbroken(headers, index, port),
  );
  const host = found.findLast((index) => index < port) ?? found[0];
  return host === undefined
    ? [...headers]
    : withField(headers, host, "proxyHost");
}

/** The column the proxy's login stands with. */
function addressColumn(headers: readonly Header[]): number {
  const host = headers.findIndex(({ field }) => field === "proxyHost");
  if (host >= 0) return host;
  const whole = headers.findIndex(
    (header) => header.field === "proxy" && isAddressName(header),
  );
  return whole >= 0
    ? whole
    : headers.findIndex(({ field }) => field === "proxyPort");
}

/**
 * Gives the proxy the login that stands with its address: in the unbroken run
 * of proxy columns, the first one after the address, else the last before it.
 * A login called the proxy's by name leaves the others to the account.
 */
function withProxyLogin(headers: readonly Header[]): Header[] {
  const address = addressColumn(headers);
  if (address < 0 || has(headers, "proxyUser") || has(headers, "proxyPassword"))
    return [...headers];
  const nearest = (isNamed: (header: Header) => boolean) => {
    const found = [...headers.keys()].filter(
      (index) => isNamed(headers[index]) && isUnbroken(headers, index, address),
    );
    return found.find((index) => index > address) ?? found.at(-1) ?? -1;
  };
  const user = nearest(namesLogin);
  const password = nearest(namesPassword);
  // Before the address and without a login, as in "Email, Password, Host,
  // Port", a password is the account's.
  const isAccounts = user < 0 && password < address;
  const isInLogin = headers[user]?.parts.has("password") ?? false;
  const withUser = withField(headers, user, "proxyUser");
  return isAccounts || isInLogin
    ? withUser
    : withField(withUser, password, "proxyPassword");
}

/** The filled cells of a column. */
export type CellsOf = (column: number) => readonly string[];

const PROTOCOL = /protocol|протокол/;

/**
 * "Protocol" that touches the proxy's columns is the proxy's; "Type" may as
 * well be the account's, so its cells decide.
 */
function withProxyType(headers: readonly Header[], cellsOf: CellsOf): Header[] {
  if (has(headers, "proxyType")) return [...headers];
  const type = headers.findIndex(
    (header, index) =>
      header.field === null &&
      namesType(header) &&
      [index - 1, index + 1].some((beside) =>
        PROXY_FIELDS.has(headers[beside]?.field ?? null),
      ) &&
      (PROTOCOL.test(header.key) || areProxyTypes(cellsOf(index))),
  );
  return withField(headers, type, "proxyType");
}

const fieldAlone = ({ field }: Header) => field;

/** What each column holds by its name, told together: neighbours decide some. */
export function fieldsOfHeader(
  header: readonly string[],
  source: TableSource | null = recogniseSource([...header]),
  cellsOf: CellsOf = () => [],
): (TableField | null)[] {
  const headers = header.map(readHeader);
  if (source === "adspower") return asAdsPower(headers).map(fieldAlone);
  const withLogin = withProxyLogin(withBareAddress(withoutSpareIp(headers)));
  return withProxyType(withLogin, cellsOf).map(fieldAlone);
}
