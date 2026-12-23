/** A proxy that JSON gives as an object, as one line for the proxy column. */

import { normaliseHeader } from "./aliases";
import { cellKind } from "./cells";
import { REFUSED_LINE, readProxy } from "./proxy-cells";
import { DEFAULT_SCHEME, knownScheme, saysNoProxy } from "./proxy-protocol";

/** The names programs give a proxy's parts, without a `proxy_` before them. */
const TYPE = ["type", "mode", "protocol", "scheme"];
const LINK = ["url", "uri"];
const ADDRESS = ["host", "hostname", "ip", "address", "server"];
const PORT = ["port"];
const USER = ["login", "user", "username"];
const PASSWORD = ["password", "pass"];
const SWITCHES = ["type", "mode", "soft", ...ADDRESS];

const text = (value: unknown): string =>
  typeof value === "string" || typeof value === "number"
    ? String(value).trim()
    : "";

/**
 * `scheme://user:pass@host:port`, as `parse_txt_proxies` reads it back. A type
 * nobody knows and a missing address are passed on for the check to refuse:
 * left out, the profile would get another proxy without a word.
 */
export function proxyUrl(
  type: unknown,
  host: unknown,
  port: unknown,
  user?: unknown,
  password?: unknown,
): string {
  const scheme = text(type).toLowerCase() || DEFAULT_SCHEME;
  const address = text(host);
  const number = Number(port) === 0 ? "" : text(port);
  const name = text(user);
  const secret = text(password);
  const isEmpty = !address && !number && !name && !secret;
  if (saysNoProxy(scheme) || (isEmpty && knownScheme(scheme))) return "";
  const bare =
    address.includes(":") && !address.startsWith("[")
      ? `[${address}]`
      : address;
  const login =
    name || secret
      ? `${encodeURIComponent(name)}${secret ? `:${encodeURIComponent(secret)}` : ""}@`
      : "";
  return `${scheme}://${login}${bare}${number && `:${number}`}`;
}

/** Nothing, or no more than the type programs fill in for a missing proxy. */
function isBlank(value: unknown): boolean {
  if (!value || value === "0") return true;
  if (typeof value === "object") return Object.values(value).every(isBlank);
  const word = text(value).toLowerCase();
  return typeof value === "string" && (!word || isDefaultType(word));
}

/** "other" is AdsPower's word for a proxy without a provider's name. */
const isDefaultType = (word: string): boolean =>
  word === "other" || knownScheme(word) !== null;

/**
 * The object's proxy as one line, or nothing when it says there is none. An
 * object that holds something and gives no proxy Owl can use is refused.
 */
export function proxyFromObject(value: unknown): string {
  if (typeof value !== "object" || value === null) return text(value);
  const fields = new Map(
    Object.entries(value)
      .filter(([, field]) => field === false || text(field))
      .map(([key, field]) => [
        normaliseHeader(key).replace(/^proxy/, ""),
        field,
      ]),
  );
  const partOf = (names: readonly string[]): string =>
    names.map((name) => text(fields.get(name))).find(Boolean) ?? "";
  const isOff =
    fields.get("enabled") === false ||
    SWITCHES.some((name) => saysNoProxy(text(fields.get(name))));
  if (isOff || isBlank(value)) return "";

  const type = partOf(TYPE);
  const port = partOf(PORT);
  const user = partOf(USER);
  const password = partOf(PASSWORD);
  const address = partOf(ADDRESS);
  // A link that is no proxy changes the address of one, and an address without
  // a port may be the exit's.
  const link = LINK.map((name) => text(fields.get(name))).find(
    (url) => cellKind(url) === "proxy",
  );
  const hasPort = port !== "" || /[:@]/.test(address);
  const host = address && (hasPort || !link) ? address : (link ?? "");
  // More than a name or an IPv4 address: read like a cell of a table.
  if (!/[:@/]/.test(host)) {
    return proxyUrl(type, host, port, user, password) || REFUSED_LINE;
  }
  const { line, issues } = readProxy({
    proxy: "",
    type,
    host,
    port,
    user,
    password,
    name: "",
  });
  // A cell cannot carry a remark, so whatever needs one is refused.
  return line && issues.length === 0 ? line : REFUSED_LINE;
}
