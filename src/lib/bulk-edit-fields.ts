/** The bulk edit settings that belong to the engine and not to the profile. */
export type EngineField =
  | "webrtc"
  | "saveTraffic"
  | "blockImages"
  | "blockWebgl"
  | "randomize"
  | "newDevice";

export type WebrtcMode = "auto" | "tcp_only" | "block";

/** What each engine takes, as `profile/patch.rs` writes it. */
const ENGINE_FIELDS: Record<string, readonly EngineField[]> = {
  wayfern: ["webrtc", "blockImages", "blockWebgl", "randomize", "newDevice"],
  camoufox: [
    "webrtc",
    "saveTraffic",
    "blockImages",
    "blockWebgl",
    "randomize",
    "newDevice",
  ],
  fury: ["saveTraffic", "blockImages", "newDevice"],
};

/** The settings at least one of the engines takes. */
export function engineFields(
  browsers: readonly string[],
): ReadonlySet<EngineField> {
  return new Set(browsers.flatMap((browser) => ENGINE_FIELDS[browser] ?? []));
}

/** The WebRTC modes at least one of the engines has: only Wayfern has TCP. */
export function webrtcModes(browsers: readonly string[]): WebrtcMode[] {
  return browsers.includes("wayfern")
    ? ["auto", "tcp_only", "block"]
    : ["auto", "block"];
}
