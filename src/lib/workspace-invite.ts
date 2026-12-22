export interface InviteServer {
  /** The address as a person reads it: host, and the port when there is one. */
  address: string;
  /** Plain http to a machine that is not on this network. */
  exposed: boolean;
}

/** Addresses that do not leave the local network or a VPN such as Tailscale. */
function isPrivateHost(host: string): boolean {
  const name = host.replace(/^\[|\]$/g, "").toLowerCase();
  if (name === "localhost" || name.endsWith(".local")) return true;
  if (name.includes(":"))
    return name === "::1" || /^f[cd]|^fe[89ab]/.test(name);
  if (!name.includes(".")) return true;
  const parts = name.split(".");
  if (parts.length !== 4 || parts.some((part) => !/^\d{1,3}$/.test(part))) {
    return false;
  }
  const [a, b] = parts.map(Number);
  return (
    a === 10 ||
    a === 127 ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 168) ||
    (a === 169 && b === 254) ||
    (a === 100 && b >= 64 && b <= 127)
  );
}

/** The server an invite link leads to, or null while it is not a whole link. */
export function inviteServer(link: string): InviteServer | null {
  const query = /^owl:\/\/join\/?\?(.*)$/i.exec(link.trim())?.[1];
  const server = query ? new URLSearchParams(query).get("server") : null;
  if (!server || !URL.canParse(server)) return null;
  const url = new URL(server);
  if (url.protocol !== "http:" && url.protocol !== "https:") return null;
  return {
    address: url.host,
    exposed: url.protocol === "http:" && !isPrivateHost(url.hostname),
  };
}
