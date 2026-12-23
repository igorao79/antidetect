import { isValidProxyHost } from "../proxy-host";
import {
  isAddress,
  isAddressWithPort,
  isIp,
  isIpWithPort,
  isPort,
} from "./cells";
import {
  DEFAULT_SCHEME,
  knownScheme,
  type ProxyProtocol,
  readProtocol,
  saysNoProxy,
} from "./proxy-protocol";
import type { TableIssue, TableIssueCode } from "./types";

/** A proxy's cells in one row, as the table splits them. */
export interface ProxyCells {
  proxy: string;
  type: string;
  host: string;
  port: string;
  user: string;
  password: string;
  name: string;
}

/** The line the app's proxy reader gets, and what the cells alone tell of it. */
export interface ProxyReading {
  line?: string;
  issues: TableIssue[];
}

/** Behind a scheme the login is read as a URL's, so it has to be encoded. */
function encodedLogin(user: string, password: string): string {
  if (!user && !password) return "";
  const encodedPassword = password && `:${encodeURIComponent(password)}`;
  return `${encodeURIComponent(user)}${encodedPassword}@`;
}

type Login = [user: string, password: string];

const HOST_NAME = String.raw`\[[0-9a-f:.]+\]|[^\s:@/;,|]+`;
const HOST_ONLY = new RegExp(`^(?:${HOST_NAME})$`, "i");
const HOST_AND_PORT = new RegExp(
  `^(${HOST_NAME})(?::|\\s*[;,|\\s]\\s*)(\\d{1,5})/?$`,
  "i",
);
const BARE_IPV6 = /^[0-9a-f]*:[0-9a-f]*:[0-9a-f:.]*$/i;
/** Whatever stands before `://` was meant for a type, also when it is none. */
const LINE = /^(?:([^:@]+):\/\/)?(.*)$/s;
const FIRST_FIELD = /^[^\s;,|]*/;
/** What the app's proxy reader leaves out after an address: ` # Berlin`. */
const REMARK = /\s+#.*$/s;

function partsOf(line: string): { scheme: string; body: string } {
  const [, before = "", rest = ""] = LINE.exec(line) ?? [];
  // Fields set apart by a separator, the last a password with `://` in it.
  const isScheme = !isAddress(FIRST_FIELD.exec(before)?.[0] ?? "");
  const body = isScheme ? rest : line;
  return {
    scheme: isScheme ? before.trim() : "",
    body: body.replace(REMARK, ""),
  };
}

/** `Profile 1` or `mail.ru 1`, as Owl calls proxies itself, is no address. */
const isWordAndNumber = (body: string): boolean => {
  const [host = "", ...port] = body.split(/\s+/);
  return port.length === 1 && !/[;,|:]$/.test(host) && !isIp(host);
};

/** `host:port` when the text is that alone, however it is set apart. */
function addressAlone(body: string): string | null {
  const match = HOST_AND_PORT.exec(body);
  return match && !isWordAndNumber(body) ? `${match[1]}:${match[2]}` : null;
}

/** Words that can only be a stored proxy's name, which the backend looks up. */
function isStoredName(body: string): boolean {
  const words = body.split(/[\s/]+/);
  // With a space only an IP makes it an address, as in `checks.rs`.
  const isHost = /\s/.test(body) ? isIp : isAddress;
  return !/[@:;,|]/.test(body) && (words.length === 1 || !words.some(isHost));
}

function decoded(text: string): string {
  try {
    return decodeURIComponent(text);
  } catch {
    // Not encoded: a password may hold a bare percent sign.
    return text;
  }
}

function splitLogin(login: string): Login {
  const [user, ...password] = login.split(":");
  return [user, password.join(":")];
}

/**
 * The two sides of a line's `@`, and whether the address is the left one: an
 * IP with a port is, unless another one follows.
 */
function sidesOf(body: string) {
  const firstAt = body.indexOf("@");
  const lastAt = body.lastIndexOf("@");
  const left = body.slice(0, firstAt);
  const right = body.slice(lastAt + 1);
  const isAddressFirst = isIpWithPort(left)
    ? !isIpWithPort(right)
    : isAddressWithPort(left) && !isAddressWithPort(right);
  return isAddressFirst
    ? {
        isAddressFirst,
        address: body.slice(0, firstAt),
        login: body.slice(firstAt + 1),
      }
    : {
        isAddressFirst,
        address: body.slice(lastAt + 1),
        login: body.slice(0, lastAt),
      };
}

/** The login a whole proxy carries, or null when it has none to be found. */
function loginOf(line: string): Login | null {
  const { scheme, body } = partsOf(line);
  if (body.indexOf("@") > 0) {
    const [user, password] = splitLogin(sidesOf(body).login);
    return scheme ? [decoded(user), decoded(password)] : [user, password];
  }
  const [a = "", b = "", c = "", d, ...rest] =
    body.match(/\[[^\]]*\]|[^\s:;,|]+/g) ?? [];
  if (d === undefined || rest.length > 0) return null;
  if (isAddress(a) && isPort(b)) return [c, d];
  return isAddress(c) && isPort(d) ? [a, b] : null;
}

/** Whether a login reads as `host:port` just as well. */
function looksLikeAddress(login: string): boolean {
  const [host, port, ...rest] = login.split(":");
  return rest.length === 0 && isValidProxyHost(host) && isPort(port ?? "");
}

function withScheme(scheme: string, proxy: string): string {
  if (proxy.indexOf("@") > 0) {
    const { isAddressFirst, address, login } = sidesOf(proxy);
    // Two names, either of which may be the host: without a type the check
    // says so.
    if (isAddressFirst && !isIpWithPort(address) && looksLikeAddress(login)) {
      return proxy;
    }
    if (isAddressFirst || /:\d+$/.test(address)) {
      return `${scheme}://${encodedLogin(...splitLogin(login))}${address}`;
    }
  }
  const fields = proxy.split(/[\s;,|]+/);
  const isSeparated =
    fields.length > 1 && fields.every((field) => !field.includes(":"));
  return `${scheme}://${isSeparated ? fields.join(":") : proxy}`;
}

/** `host` and `port`, also when the host's column holds both. */
function addressOf(host: string, port: string): string {
  const plainPort = port.replace(/\.0+$/, "");
  const address = BARE_IPV6.test(host) ? `[${host}]` : host;
  return plainPort && !addressAlone(address)
    ? `${address}:${plainPort}`
    : address;
}

/** The cell that holds a whole proxy and not a part of one, or nothing. */
function wholeProxy({ proxy, host, port }: ProxyCells): string {
  // Beside a port column, a proxy column may hold the host alone.
  if (proxy && !(port && HOST_ONLY.test(proxy))) return proxy;
  const isHost =
    HOST_ONLY.test(host) || BARE_IPV6.test(host) || addressAlone(host);
  return isHost ? "" : host;
}

/** Whether a cell holds `host:port` and no login. */
export function isAddressOnly(cell: string): boolean {
  return addressAlone(partsOf(cell.trim()).body) !== null;
}

/** A whole proxy with what the other cells add to it: its type and its login. */
function completed(
  line: string,
  typeScheme: string | null,
  { user, password }: ProxyCells,
): string {
  const { scheme, body } = partsOf(line);
  const address = user || password ? addressAlone(body) : null;
  if (address) {
    return `${scheme || typeScheme || DEFAULT_SCHEME}://${encodedLogin(user, password)}${address}`;
  }
  return scheme || !typeScheme || isStoredName(body)
    ? line
    : withScheme(typeScheme, body);
}

/** Whether the row gives a login the proxy was not built with. */
function isLoginUnused(line: string, { user, password }: ProxyCells): boolean {
  if ((!user && !password) || isAddressOnly(line)) return false;
  const [ownUser, ownPassword] = loginOf(line) ?? [];
  return (
    (user !== "" && user !== ownUser) ||
    (password !== "" && password !== ownPassword)
  );
}

/**
 * Sent for a proxy that was given and cannot be used. The backend cannot read
 * it either, so the row makes no profile and gets no other proxy instead.
 */
export const REFUSED_LINE = "unreadable://";

const MAX_SHOWN_TYPE = 40;

/** A word from the file, short enough to stand in a sentence. */
const shownType = (type: string): string =>
  type.length > MAX_SHOWN_TYPE
    ? `${type.slice(0, MAX_SHOWN_TYPE)}\u2026`
    : type;

const issueOf = (
  severity: TableIssue["severity"],
  code: TableIssueCode,
  params?: TableIssue["params"],
): TableIssue => ({
  severity,
  field: "proxy",
  code,
  ...(params && { params }),
});

const refused = (
  code: TableIssueCode,
  params?: TableIssue["params"],
): ProxyReading => ({
  line: REFUSED_LINE,
  issues: [issueOf("error", code, params)],
});

const NO_PROXY: ProxyReading = { issues: [] };
const NO_NAMES: ReadonlySet<string> = new Set();

/** `login:password` in the login's cell; a proxy's login holds no colon. */
function withSplitLogin(cells: ProxyCells): ProxyCells {
  if (cells.password || !cells.user.includes(":")) return cells;
  const [user, password] = splitLogin(cells.user);
  return { ...cells, user, password };
}

/** A row without an address: any other part of a proxy says there is one. */
function withoutAddress(
  { type, port, user, password, name }: ProxyCells,
  storedNames: ReadonlySet<string>,
): ProxyReading {
  const isNamed = name && (storedNames.has(name) || !saysNoProxy(name));
  return type || port || user || password || isNamed
    ? refused("PROXY_INCOMPLETE")
    : NO_PROXY;
}

/** What the line does not tell: a type that was guessed, a login left out. */
function remarksOf(
  whole: string,
  protocol: ProxyProtocol,
  cells: ProxyCells,
): TableIssue[] {
  const { scheme, body } = partsOf(whole);
  // Its own type stands in the line, or belongs to the stored proxy it names.
  const hasOwnType = scheme !== "" || (whole !== "" && isStoredName(body));
  const isAssumed =
    !hasOwnType &&
    (protocol.kind === "several" || protocol.kind === "described");
  return [
    isAssumed &&
      issueOf("warning", "PROXY_TYPE_ASSUMED", {
        type: shownType(cells.type),
        taken: protocol.scheme.toUpperCase(),
      }),
    whole !== "" &&
      isLoginUnused(whole, cells) &&
      issueOf("warning", "PROXY_LOGIN_CONFLICT"),
  ].filter((issue) => issue !== false);
}

/** `login@:80`: a whole proxy that does not say where it is. */
const NO_HOST = /^(?:.*@)?:[^@]*$/s;

/**
 * One proxy line from a row's cells, in a form the app's proxy reader takes,
 * and what the reader cannot know. What looks like a part of a proxy and
 * cannot be used is refused: taken for "no proxy", the row would get another.
 *
 * "None" or "NO" is a stored proxy where one is called exactly so, and beside
 * an address it is the name of one that is not here.
 */
export function readProxy(
  given: ProxyCells,
  storedNames: ReadonlySet<string> = NO_NAMES,
): ProxyReading {
  const cells = withSplitLogin(given);
  const { type, port, user, password } = cells;
  const protocol = readProtocol(type);
  if (protocol.kind === "none") return NO_PROXY;
  if (protocol.kind === "unknown") {
    return refused("PROXY_TYPE_UNKNOWN", { type: shownType(type) });
  }
  const whole = wholeProxy(cells);
  const host = cells.host || cells.proxy;
  // JSON gave a proxy nobody can use: the backend says so.
  if (whole === REFUSED_LINE) return { line: whole, issues: [] };
  if (saysNoProxy(whole || host)) {
    const name = whole || host;
    const isName = storedNames.has(name) || !saysNoProxy(cells.host || name);
    return isName
      ? { line: name, issues: remarksOf(name, protocol, cells) }
      : NO_PROXY;
  }
  if (!whole && !host) return withoutAddress(cells, storedNames);

  const { scheme, body } = partsOf(whole);
  if (scheme && !knownScheme(scheme)) {
    return refused("PROXY_TYPE_UNKNOWN", { type: shownType(scheme) });
  }
  const hasNoPort = !whole && !port && !addressAlone(host);
  if (hasNoPort || NO_HOST.test(body)) return refused("PROXY_INCOMPLETE");

  const typeScheme = protocol.kind === "empty" ? null : protocol.scheme;
  const line = whole
    ? completed(whole, typeScheme, cells)
    : `${typeScheme ?? DEFAULT_SCHEME}://${encodedLogin(user, password)}${addressOf(host, port)}`;
  return { line, issues: remarksOf(whole, protocol, cells) };
}
