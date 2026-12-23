/** What a table cell looks like it holds, told from its text alone. */
export type CellKind =
  | "proxy"
  | "cookies"
  | "totp"
  | "rotationUrl"
  | "startUrls";

const SHARE_LINK = /^(?:vless|vmess|trojan|hysteria2|hy2|ss):\/\/\S+$/i;
const PROXY_URL =
  /^(?:https?|httpstls|socks(?:4a?|5h?)?|shadowsocks|ssh):\/\/(\S+)$/i;
const WEB_URL = /^https?:\/\/\S+$/i;
const CHANGE_IP =
  /rotate|rotation|rotating|change[-_]?ip|new[-_]?ip|reset|refresh|reboot/i;
const NETSCAPE_FIELDS = 7;
const MAX_PORT = 65535;

export function isPort(text: string): boolean {
  return /^\d{1,5}$/.test(text) && Number(text) > 0 && Number(text) <= MAX_PORT;
}

export function isIp(text: string): boolean {
  return (
    /^\d{1,3}(?:\.\d{1,3}){3}$/.test(text) || /^\[[0-9a-f:.]+\]$/i.test(text)
  );
}

const MAIL_LOGIN = /^[^\s:@]+@[^\s:@]+\.[^\s:@]+(?::|$)/;

/** A login that is a mail address belongs to an account, not to a proxy. */
export const isMailLogin = (text: string): boolean => MAIL_LOGIN.test(text);

/** An IP address or a dotted name, which a person's name or a time is not. */
export function isAddress(text: string): boolean {
  return isIp(text) || /^(?:[a-z0-9_-]+\.)+[a-z][a-z0-9-]+$/i.test(text);
}

const withPort = (isHost: (text: string) => boolean) => (text: string) => {
  const colon = text.lastIndexOf(":");
  return isHost(text.slice(0, colon)) && isPort(text.slice(colon + 1));
};

export const isAddressWithPort = withPort(isAddress);
export const isIpWithPort = withPort(isIp);

/** `login:password` in one cell. The time of day is written like it. */
export function isLoginPair(text: string): boolean {
  return /^[^\s:]+:[^\s:]+$/.test(text) && !/^\d{1,2}:\d{2}$/.test(text);
}

function isPlainProxy(text: string): boolean {
  if (/\s/.test(text)) return false;
  const at = text.lastIndexOf("@");
  if (at > 0) {
    return (
      isAddressWithPort(text.slice(at + 1)) ||
      isAddressWithPort(text.slice(0, text.indexOf("@")))
    );
  }
  const [a, b, c, d, ...rest] = text.split(":");
  if (rest.length > 0 || b === undefined) return false;
  if (c === undefined) return isAddress(a) && isPort(b);
  if (d === undefined) return false;
  return (isAddress(a) && isPort(b)) || (isAddress(c) && isPort(d));
}

/** A web address is written the same way, so one needs a login or a bare port. */
function isProxyUrl(text: string): boolean {
  const body = PROXY_URL.exec(text)?.[1];
  if (!body) return false;
  if (!WEB_URL.test(text)) return true;
  return isPlainProxy(body.replace(/\/$/, ""));
}

function isCookieText(text: string): boolean {
  if (/^[[{]/.test(text)) {
    return /"name"\s*:/.test(text) && /"value"\s*:/.test(text);
  }
  return (
    text.startsWith("# Netscape") ||
    text.split("\n").some((line) => line.split("\t").length === NETSCAPE_FIELDS)
  );
}

export function cellKind(cell: string): CellKind | null {
  const text = cell.trim();
  if (isCookieText(text)) return "cookies";
  if (/^otpauth:\/\//i.test(text)) return "totp";
  if (SHARE_LINK.test(text) || isProxyUrl(text) || isPlainProxy(text)) {
    return "proxy";
  }
  if (!WEB_URL.test(text)) return null;
  return CHANGE_IP.test(text) ? "rotationUrl" : "startUrls";
}
