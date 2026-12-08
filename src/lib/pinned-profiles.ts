/**
 * Where the fork kept pinned profiles before upstream's table preferences held
 * them; read once to move those pins over, then removed.
 */

export const PINNED_PROFILES_KEY = "owl.pinnedProfiles";

/** Ids from a stored value; anything that is not a list of strings is empty. */
export function parsePinned(
  raw: string | null | undefined,
): ReadonlySet<string> {
  if (!raw) return new Set();
  try {
    const value: unknown = JSON.parse(raw);
    if (!Array.isArray(value)) return new Set();
    return new Set(value.filter((id): id is string => typeof id === "string"));
  } catch {
    return new Set();
  }
}
