/** A copy the sync server keeps of a synced profile's data. */
export interface RestorePoint {
  id: string;
  createdAt: string;
  /** `before` is what the profile had when another version replaced it. */
  kind: "auto" | "manual" | "before";
  files: number;
  bytes: number;
  /** Files of two syncs were in it when it was made. */
  incomplete?: boolean;
  /** Whether it opens with a password; absent when nobody can tell. */
  needsPassword?: boolean;
  /** Set when that is not the password the profile has now. */
  otherPassword?: boolean;
}

/**
 * What going back to a version does to the profile's password: takes it off,
 * puts one on, brings the earlier one back, or `unknown`. `null` changes
 * nothing.
 */
export type PasswordChange = "off" | "on" | "earlier" | "unknown" | null;

export function passwordChange(
  isProtected: boolean,
  version: RestorePoint,
): PasswordChange {
  switch (version.needsPassword) {
    case undefined:
      return isProtected ? "unknown" : null;
    case false:
      return isProtected ? "off" : null;
    case true:
      if (!isProtected) return "on";
      return version.otherPassword ? "earlier" : null;
  }
}

/** The password is everybody's: only whoever may take the profile off the
 * server goes back to a version that takes it off or brings an earlier one. */
export function changesTheirPassword(
  isProtected: boolean,
  version: RestorePoint,
): boolean {
  const change = passwordChange(isProtected, version);
  return change === "off" || change === "earlier";
}

/** Where no version ever had a password, saying so of each tells nothing. */
export function passwordsMatter(
  isProtected: boolean,
  versions: RestorePoint[],
): boolean {
  return isProtected || versions.some((version) => version.needsPassword);
}
