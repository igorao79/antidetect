import type { BrowserProfile } from "@/types";

type CookieProfile = Pick<
  BrowserProfile,
  "browser" | "ephemeral" | "password_protected"
>;

const ENGINES = new Set(["camoufox", "fury", "wayfern"]);

/** Whether Owl can read this profile's cookies. */
export function canCopyCookiesFrom(profile: CookieProfile): boolean {
  return ENGINES.has(profile.browser);
}

/**
 * Whether cookies can be written into this profile: a password-protected one
 * is sealed on disk and a temporary one has no store between launches.
 */
export function canCopyCookiesInto(profile: CookieProfile): boolean {
  return (
    ENGINES.has(profile.browser) &&
    profile.ephemeral !== true &&
    profile.password_protected !== true
  );
}
