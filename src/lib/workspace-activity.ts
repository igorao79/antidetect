import { invoke } from "@tauri-apps/api/core";
import type { TFunction } from "i18next";
import { csvDate, csvField } from "./profiles-csv";
import {
  ACTIVITY_PAGE,
  ACTIVITY_TARGET_TYPES,
  type ActivityFilter,
  type ActivityLine,
  type ActivityPerson,
  actionKey,
  fieldKeys,
  type TeamActivityItem,
  type TeamActivityPage,
  targetLabel,
} from "./team-activity";

/** What the journal of an Owl server can be narrowed to (fork). */
export const WORKSPACE_ACTIVITY_TYPES = [
  ...ACTIVITY_TARGET_TYPES,
  "api_key",
] as const;

/** The most entries the server gives at once, for the export. */
const EXPORT_PAGE = 200;

/** Who acts with the server's own token (`SYNC_TOKEN`), not as a member. */
const SERVER_TOKEN = "sync-token";

/** The actions said the same way wherever they are: by an item's own kind. */
const SHARED_WORDS = /^(proxy|group|vpn|extension|template|status)\./;

const OWN_WORDS: Record<string, string> = {
  "profile.launch": "profileLaunch",
  "profile.launch_failed": "profileLaunchFailed",
  "profile.edit_data": "profileEditData",
  "profile.share": "profileShare",
  "profile.unshare": "profileUnshare",
  "profile.create": "profileCreate",
  "profile.rename": "profileRename",
  "profile.update": "profileUpdate",
  "profile.bulk_update": "profileBulkUpdate",
  "profile.delete": "profileDelete",
  "profile.restore": "profileRestore",
  "member.invite": "memberInvite",
  "member.join": "memberJoin",
  "member.leave": "memberLeave",
  "member.remove": "memberRemove",
  "invitation.cancel": "invitationCancel",
  "api_key.revoke": "apiKeyRevoke",
};

/** Fields `teamActivity.fields` has no word for, and where the word is. */
const MORE_FIELDS: Record<string, string> = {
  version: "search.fields.version",
  bulk_locked: "profileTable.bulkLock.label",
};

export interface DurationPart {
  unit: "days" | "hours" | "minutes";
  count: number;
}

/** The two largest units of a time, none for less than a minute. */
export function durationParts(seconds: number): DurationPart[] {
  const minutes = Math.floor(seconds / 60);
  const parts: DurationPart[] = [
    { unit: "days", count: Math.floor(minutes / 1440) },
    { unit: "hours", count: Math.floor(minutes / 60) % 24 },
    { unit: "minutes", count: minutes % 60 },
  ];
  const first = parts.findIndex((part) => part.count > 0);
  if (first < 0) return [];
  return parts.slice(first, first + 2).filter((part) => part.count > 0);
}

/** "after 2 hours 5 minutes"; null when the server did not say how long. */
function after(t: TFunction, seconds: unknown): string | null {
  if (typeof seconds !== "number" || seconds < 0) return null;
  const parts = durationParts(seconds);
  if (parts.length === 0) return t("workspaceActivity.afterMoments");
  return t("workspaceActivity.after", {
    time: parts
      .map(({ unit, count }) =>
        t(`workspaceActivity.duration.${unit}`, { count }),
      )
      .join(" "),
  });
}

/** When a restore point was made, from its name (`20261222T101500Z-1a2b`). */
export function restorePointDate(point: unknown): Date | null {
  if (typeof point !== "string") return null;
  const match = /^(\d{4})(\d\d)(\d\d)T(\d\d)(\d\d)(\d\d)Z/.exec(point);
  if (!match) return null;
  const [, year, month, day, hours, minutes, seconds] = match;
  const date = new Date(
    `${year}-${month}-${day}T${hours}:${minutes}:${seconds}Z`,
  );
  return Number.isNaN(date.getTime()) ? null : date;
}

function dateTime(date: Date, language: string): string {
  return date.toLocaleString(language, {
    dateStyle: "medium",
    timeStyle: "short",
  });
}

type Words = [key: string, params?: Record<string, string | number>];

/** What the app does by itself once a proxy's date has passed. */
const AFTER_EXPIRY: Record<string, string> = {
  "profile.update": "profileProxyExpired",
  "proxy.delete": "proxyExpired",
};

/** Whether nobody did it: the app on that person's computer did. */
function isAutomatic(item: TeamActivityItem): boolean {
  return (
    item.detail?.reason === "expired" && AFTER_EXPIRY[item.action] !== undefined
  );
}

/** How a session ended: by its person, by a lost connection, by a removal. */
function stopWords(detail: Record<string, unknown>, t: TFunction): Words {
  if (detail.ended === "removed") return ["profileRemoved"];
  const key = detail.ended === "lapsed" ? "profileLapsed" : "profileStop";
  const time = after(t, detail.seconds);
  return time ? [`${key}After`, { after: time }] : [key];
}

function pointWords(
  key: string,
  detail: Record<string, unknown>,
  language: string,
): Words {
  const date = restorePointDate(detail.point);
  return date ? [`${key}At`, { date: dateTime(date, language) }] : [key];
}

function ownWords(
  item: TeamActivityItem,
  t: TFunction,
  language: string,
): Words {
  const detail = item.detail ?? {};
  if (isAutomatic(item)) return [AFTER_EXPIRY[item.action]];
  switch (item.action) {
    case "journal.missing":
      return ["journalMissing", { count: Number(detail.count) || 1 }];
    case "profile.stop":
      return stopWords(detail, t);
    case "profile.unlock":
      return typeof detail.holder === "string"
        ? ["profileUnlock", { holder: detail.holder }]
        : ["profileStop"];
    case "profile.point_restore":
      return pointWords("profilePointRestore", detail, language);
    case "profile.point_delete":
      return pointWords("profilePointDelete", detail, language);
    case "api_key.create":
      return [detail.scope === "read" ? "apiKeyCreateRead" : "apiKeyCreate"];
    default:
      return [OWN_WORDS[item.action] ?? "unknown"];
  }
}

/** The name written down at the time; the one known here when there is none. */
function targetName(
  { target }: TeamActivityItem,
  t: TFunction,
  localNames: ReadonlyMap<string, string>,
): string {
  const name = target.name ?? targetLabel(target, localNames);
  return name
    ? t("workspaceActivity.quoted", { name })
    : t("teamActivity.noTarget");
}

function sentence(
  item: TeamActivityItem,
  t: TFunction,
  localNames: ReadonlyMap<string, string>,
  language: string,
): string {
  const target = targetName(item, t, localNames);
  const shared =
    !isAutomatic(item) &&
    SHARED_WORDS.test(item.action) &&
    actionKey(item.action);
  if (shared) return t(`teamActivity.actions.${shared}`, { target });
  const [key, params] = ownWords(item, t, language);
  return t(`workspaceActivity.actions.${key}`, { target, ...params });
}

function changedFields(item: TeamActivityItem, t: TFunction): string | null {
  const fields = item.detail?.fields;
  if (!Array.isArray(fields)) return null;
  const names = fields.flatMap((field) => {
    if (typeof field !== "string") return [];
    if (MORE_FIELDS[field]) return [t(MORE_FIELDS[field])];
    return fieldKeys({ fields: [field] }).map((key) =>
      t(`teamActivity.fields.${key}`),
    );
  });
  return names.length > 0
    ? t("teamActivity.changedFields", { fields: names.join(", ") })
    : null;
}

/** One entry of an Owl server's journal, in words. */
export function workspaceActivityLine(
  item: TeamActivityItem,
  t: TFunction,
  localNames: ReadonlyMap<string, string>,
  language: string,
): ActivityLine {
  const { actor } = item;
  const person =
    actor.userId === SERVER_TOKEN
      ? t("workspaceActivity.serverToken")
      : (actor.email ?? t("teamActivity.formerMember"));
  const text = sentence(item, t, localNames, language);
  if (isAutomatic(item)) {
    return {
      who: t("teamActivity.system"),
      text,
      notes: [t("workspaceActivity.onComputerOf", { name: person })],
    };
  }
  return {
    who: person,
    text,
    notes: [
      changedFields(item, t),
      actor.kind === "api" ? t("teamActivity.via.service") : null,
    ].filter((note) => note !== null),
  };
}

export function listWorkspaceActivity(
  cursor: string | null,
  filter: ActivityFilter,
  limit: number = ACTIVITY_PAGE,
): Promise<TeamActivityPage> {
  return invoke<TeamActivityPage>("list_workspace_activity", {
    cursor,
    limit,
    filter,
  });
}

/** Whoever may be in the journal: the members, and the keys scripts use. */
export async function listWorkspacePeople(): Promise<ActivityPerson[]> {
  const [members, keys] = await Promise.all([
    invoke<ActivityPerson[]>("list_workspace_members"),
    invoke<ActivityPerson[]>("list_workspace_api_keys"),
  ]);
  return [
    ...members.map(({ id, name }) => ({ id, name })),
    ...keys.map(({ id, name }) => ({ id: `api:${id}`, name })),
  ];
}

/** The entries as a table for a spreadsheet, in the words of the list. */
export function workspaceActivityCsv(
  items: readonly TeamActivityItem[],
  t: TFunction,
  localNames: ReadonlyMap<string, string>,
  language: string,
): string {
  const header = ["when", "who", "what", "details"].map((column) =>
    t(`workspaceActivity.csv.${column}`),
  );
  const rows = items.map((item) => {
    const line = workspaceActivityLine(item, t, localNames, language);
    const seconds = Math.floor(Date.parse(item.at) / 1000);
    return [csvDate(seconds), line.who, line.text, line.notes.join("; ")];
  });
  return [header, ...rows]
    .map((cells) => `${cells.map(csvField).join(",")}\r\n`)
    .join("");
}

/** Saves the filtered journal as CSV at `path`; resolves to the row count. */
export async function exportWorkspaceActivityCsv(
  path: string,
  filter: ActivityFilter,
  toCsv: (items: readonly TeamActivityItem[]) => string,
): Promise<number> {
  const items: TeamActivityItem[] = [];
  let cursor: string | null = null;
  do {
    const page = await listWorkspaceActivity(cursor, filter, EXPORT_PAGE);
    items.push(...page.items);
    cursor = page.nextCursor;
  } while (cursor);
  await invoke("write_profiles_csv", { path, content: toCsv(items) });
  return items.length;
}
