/**
 * What a profile uses that belongs to another Owl server and so does not come
 * along to the one in use (fork): what to say about it, and how to share it
 * here on purpose.
 */

type CompanionFolder =
  | "proxies"
  | "vpns"
  | "groups"
  | "extensions"
  | "extension_groups";

export interface WithheldRecord {
  folder: CompanionFolder;
  id: string;
}

/** The `companions-withheld` event: a synced profile was just sent. */
export interface WithheldCompanions {
  profile_id: string;
  profile_name: string;
  /** Empty when the server gets all that the profile uses. */
  records: readonly WithheldRecord[];
}

/** The records each profile's person was already told about, by profile. */
export type ToldCompanions = Readonly<Record<string, readonly string[]>>;

export const TOLD_COMPANIONS_KEY = "owl.toldCompanions";

/** What was told, from a stored value; anything else reads as nothing. */
export function parseTold(raw: string | null | undefined): ToldCompanions {
  if (!raw) return {};
  try {
    const value: unknown = JSON.parse(raw);
    if (typeof value !== "object" || value === null) return {};
    return Object.fromEntries(
      Object.entries(value).filter(
        (entry): entry is [string, string[]] =>
          Array.isArray(entry[1]) &&
          entry[1].every((id) => typeof id === "string"),
      ),
    );
  } catch {
    return {};
  }
}

/**
 * Whether the person is to be told, once for each record a profile has, and
 * what to remember. A profile given something else and then the same record
 * again is told of again.
 */
export function tellOnce(
  told: ToldCompanions,
  { profile_id, records }: WithheldCompanions,
): { told: ToldCompanions; isNew: boolean } {
  const { [profile_id]: before = [], ...others } = told;
  const ids = records.map((record) => record.id);
  return {
    told: ids.length > 0 ? { ...others, [profile_id]: ids } : others,
    isNew: ids.some((id) => !before.includes(id)),
  };
}

const MESSAGE_KEYS: Record<CompanionFolder, string> = {
  proxies: "workspace.withheld.proxy",
  vpns: "workspace.withheld.vpn",
  groups: "workspace.withheld.group",
  extensions: "workspace.withheld.extensions",
  extension_groups: "workspace.withheld.extensions",
};

/** The translation key of the sentence about `records`. */
export function withheldMessageKey(records: readonly WithheldRecord[]): string {
  const [key, ...others] = new Set(
    records.map(({ folder }) => MESSAGE_KEYS[folder]),
  );
  return others.length > 0 || !key ? "workspace.withheld.several" : key;
}

/**
 * The open notices that name `shared`, each with what is left to say once that
 * one is shared here: no records when it was the last.
 */
export function noticesAfterSharing(
  open: ReadonlyMap<string, WithheldCompanions>,
  shared: WithheldRecord,
): [id: string, left: WithheldCompanions][] {
  const isOther = ({ folder, id }: WithheldRecord) =>
    folder !== shared.folder || id !== shared.id;
  return [...open]
    .filter(([, { records }]) => !records.every(isOther))
    .map(([id, sent]) => [
      id,
      { ...sent, records: sent.records.filter(isOther) },
    ]);
}

/** The command that turns the record's own sync on, and its arguments. */
export function shareCommand({
  folder,
  id,
}: WithheldRecord): [command: string, args: Record<string, unknown>] {
  switch (folder) {
    case "proxies":
      return ["set_proxy_sync_enabled", { proxyId: id, enabled: true }];
    case "vpns":
      return ["set_vpn_sync_enabled", { vpnId: id, enabled: true }];
    case "groups":
      return ["set_group_sync_enabled", { groupId: id, enabled: true }];
    case "extensions":
      return ["set_extension_sync_enabled", { extensionId: id, enabled: true }];
    case "extension_groups":
      return [
        "set_extension_group_sync_enabled",
        { extensionGroupId: id, enabled: true },
      ];
  }
}
