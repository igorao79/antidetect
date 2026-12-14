/**
 * Donut's cloud is switched off in this fork: no account to sign in to, no
 * sync, no Donut licence. Everything that only works against that cloud is
 * left out of the interface from here, so the upstream code stays in place
 * for merges and one flag brings it back.
 */
export const DONUT_CLOUD = false;

/**
 * Wayfern takes its fingerprints, its launch token and its builds from a
 * Donut account, so it does not work in this fork. Off, the interface offers
 * none of it: no engine in the create dialog (the backend's `WAYFERN` leaves
 * it out of the supported browsers), no import of Chromium profiles (they
 * become Wayfern profiles), no Wayfern line in About and no tip about that
 * import. The upstream code stays for merges.
 */
export const WAYFERN = false;

/**
 * A profile launches only through a proxy or VPN, with no setting to allow
 * otherwise (the backend's `launch_gate::route_required`). Off, the interface
 * has no "Block launches without a proxy or VPN" or "Ask before a launch"
 * switch and no tip about them. The upstream code stays for merges.
 */
export const ROUTE_OPTIONAL = false;

/**
 * Destinations that only work against Donut's cloud: the cloud Cookie Bot,
 * the remote-control agent console and the account page. They are left out of
 * the rail, the shortcuts and the command palette. The local counterpart of
 * the Cookie Bot is "Warm up cookies" on a profile selection.
 */
export const CLOUD_ONLY_PAGES: ReadonlySet<string> = new Set([
  "cookieBot",
  "agent",
  "account",
]);

export const CLOUD_ONLY_SHORTCUTS: ReadonlySet<string> = new Set([
  "goCookieBot",
  "goAgent",
  "goAccount",
  // Feedback is sent to Donut's servers.
  "sendFeedback",
]);

/** Table columns that show or switch sync, in every table that has one. */
export const CLOUD_ONLY_COLUMNS: readonly string[] = ["sync"];

/** Settings sections about the Donut licence and about sync. */
export const CLOUD_ONLY_SETTINGS: ReadonlySet<string> = new Set([
  "commercial",
  "encryption",
]);
