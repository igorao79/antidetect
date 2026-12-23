/** The protocol a person's or another program's word for a proxy's type means. */

/** The words Owl knows, as the scheme the app's proxy reader takes. */
const PROTOCOLS: ReadonlyMap<string, string> = new Map([
  ["http", "http"],
  ["https", "https"],
  ["httpstls", "httpstls"],
  ["socks", "socks5"],
  ["socks4", "socks4"],
  ["socks4a", "socks4a"],
  ["socks5", "socks5"],
  ["socks5h", "socks5h"],
  ["ss", "ss"],
  ["shadowsocks", "ss"],
  ["ssh", "ssh"],
  ["vless", "vless"],
  ["vmess", "vmess"],
  ["trojan", "trojan"],
  ["hysteria2", "hysteria2"],
  ["hy2", "hy2"],
]);

/** What programs write for a profile without a proxy. */
const NO_PROXY: ReadonlySet<string> = new Set([
  "noproxy",
  "none",
  "no",
  "direct",
  "withoutproxy",
  "безпрокси",
  "нет",
]);

/** Misspelt, or one Owl has no use for: still meant for a proxy's type. */
const OTHER_PROTOCOL =
  /^(?:ht+p|хттп|soc?ks|sock\d|сокс|tuic|hysteria|wireguard|openvpn|vpn|shadowtls|anytls|naive|snell|mtproto)/;

/** Where a proxy's address comes from, not how to talk to it. */
const ORIGIN =
  /^(?:mobile|мобильн\p{L}*|[345]g|lte|resident\p{L}*|резидент\p{L}*|datacenter|датацентр\p{L}*|isp|ipv[46])$/u;
/** What is said of proxies, and of much else. */
const QUALITY =
  /^(?:wifi|data|center|dc|server|серверн\p{L}*|static|статич\p{L}*|dynamic|динамич\p{L}*|rotating|ротац\p{L}*|sticky|shared|общ\p{L}*|private|приватн\p{L}*|dedicated|индивидуальн\p{L}*|premium|home|домашн\p{L}*)$/u;
const FILLERS: ReadonlySet<string> = new Set([
  "or",
  "and",
  "или",
  "и",
  "proxy",
  "прокси",
]);

export const DEFAULT_SCHEME = "http";
const PLAIN_HTTP: ReadonlySet<string> = new Set(["http", "https"]);
const HTTP_OVER_TLS = /^\s*https?\W+tls\W*$/i;

export type ProxyProtocol =
  | { kind: "empty" }
  | { kind: "none" }
  | { kind: "unknown" }
  /** One protocol is named. */
  | { kind: "named"; scheme: string }
  /** Not one alone, or none and only what sort of proxy it is: one is taken. */
  | { kind: "several" | "described"; scheme: string };

const compact = (text: string) => text.toLowerCase().replace(/[\s_-]+/g, "");

export const saysNoProxy = (text: string) => NO_PROXY.has(compact(text));

/** The scheme written before `://`, or null when Owl knows none like it. */
export const knownScheme = (scheme: string): string | null =>
  PROTOCOLS.get(scheme.toLowerCase()) ?? null;

function wordsOf(cell: string): string[] {
  return (
    cell
      .toLowerCase()
      .replace(/socks[\s_-]*v?[\s_-]*(?=[45])/g, "socks")
      // "SOCKS4/5" and "HTTP(S)" name two.
      .replace(/(socks4a?\W+)(?=5)/g, "$1socks")
      .replace(/http\W+s\b/g, "http https")
      .split(/[^\p{L}\p{N}]+/u)
      .filter((word) => word && !FILLERS.has(word))
  );
}

/** HTTP where it is one of them, since such proxies take it, else the newest. */
function preferred(schemes: readonly string[]): string {
  if (schemes.some((scheme) => PLAIN_HTTP.has(scheme))) return DEFAULT_SCHEME;
  return schemes.includes("socks5") ? "socks5" : schemes[0];
}

const isDescription = (word: string) => ORIGIN.test(word) || QUALITY.test(word);

export function readProtocol(cell: string): ProxyProtocol {
  if (!cell.trim()) return { kind: "empty" };
  if (saysNoProxy(cell)) return { kind: "none" };
  if (HTTP_OVER_TLS.test(cell)) return { kind: "named", scheme: "httpstls" };
  const words = wordsOf(cell);
  const schemes = [
    ...new Set(words.flatMap((word) => PROTOCOLS.get(word) ?? [])),
  ];
  const others = words.filter((word) => !PROTOCOLS.has(word));
  if (schemes.length === 0) {
    return words.length > 0 && others.every(isDescription)
      ? { kind: "described", scheme: DEFAULT_SCHEME }
      : { kind: "unknown" };
  }
  // HTTP and HTTPS are one proxy: plain HTTP that also tunnels.
  const isOne =
    schemes.length === 1 || schemes.every((name) => PLAIN_HTTP.has(name));
  return {
    kind: isOne && others.every(isDescription) ? "named" : "several",
    scheme: schemes.length === 1 ? schemes[0] : preferred(schemes),
  };
}

/** Whether a cell can only be a proxy's type, whatever its column is called. */
export function tellsProtocol(cell: string): boolean {
  if (saysNoProxy(cell)) return saysProxyIsOff(cell);
  const words = wordsOf(cell);
  return (
    words.some((word) => PROTOCOLS.has(word)) &&
    words.every((word) => PROTOCOLS.has(word) || isDescription(word))
  );
}

const saysProxyIsOff = (cell: string): boolean =>
  saysNoProxy(cell) && /proxy|прокси/i.test(cell);

/**
 * Whether a column called only "Type" is about the proxy. "Farm" or "Premium"
 * tells the kind of account; one cell with a protocol settles it, and so do
 * words like "4G" in most of them.
 */
export function areProxyTypes(cells: readonly string[]): boolean {
  const isNamed = cells.some(
    (cell) =>
      saysProxyIsOff(cell) ||
      wordsOf(cell).some(
        (word) => PROTOCOLS.has(word) || OTHER_PROTOCOL.test(word),
      ),
  );
  const origins = cells.filter((cell) =>
    wordsOf(cell).some((word) => ORIGIN.test(word)),
  );
  return isNamed || origins.length * 2 > cells.length;
}
