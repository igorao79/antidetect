import { BadRequestException } from "@nestjs/common";
import type { ActivityQuery } from "./activity.table.js";

/** What arrives under `/v1/activity`, checked before any of it is used. */

/** How many events one report may hold. */
export const MAX_REPORTED = 50;
const MAX_ID_LENGTH = 128;
const MAX_NAME_LENGTH = 200;
const DEFAULT_PAGE = 50;
const MAX_PAGE = 200;

/**
 * What the apps report: edits only they know about. Opening, closing and
 * sharing are not here, the server sees those itself. `profile.delete` only
 * tells a deletion from a stopped sharing.
 */
const REPORTED_ACTIONS = new Set([
  "profile.create",
  "profile.rename",
  "profile.update",
  "profile.bulk_update",
  "profile.delete",
  "profile.restore",
  "proxy.create",
  "proxy.update",
  "proxy.delete",
  "group.create",
  "group.update",
  "group.delete",
  "vpn.create",
  "vpn.update",
  "vpn.delete",
  "extension.add",
  "extension.update",
  "extension.delete",
  "extension.group_create",
  "extension.group_update",
  "extension.group_delete",
  "template.create",
  "template.update",
  "template.delete",
  "status.create",
  "status.update",
  "status.delete",
  "journal.missing",
]);

/** What an app does by itself once a proxy's date has passed: it takes the
 * proxy out of the profiles and removes it. */
const AFTER_EXPIRY = new Set(["profile.update", "proxy.delete"]);
const MAX_MISSING = 1_000_000;

/** The settings an edit may say it changed. Their values never come along. */
const REPORTED_FIELDS = new Set([
  "name",
  "version",
  "group",
  "tags",
  "note",
  "clear_on_close",
  "window_color",
  "launch_hook",
  "proxy_bypass_rules",
  "dns_blocklist",
  "dns_server",
  "start_urls",
  "status",
  "fingerprint",
  "proxy",
  "vpn",
  "extension_group",
  "bookmarks",
  "extensions",
  "bulk_locked",
]);

const TARGET_TYPES = new Set([
  "profile",
  "proxy",
  "group",
  "vpn",
  "extension",
  "template",
  "status",
  "member",
  "api_key",
]);

/** A URL, a login, an IP address, a port, a host: a proxy pasted into the app
 * is named after its address, a VPN after its file. The app checks the same
 * (`holds_address` in `workspace_activity.rs`). */
const ADDRESS_LIKE = [
  /:\/\//,
  /\S@\S/,
  /\d{1,3}(?:[._-]\d{1,3}){3}/,
  /[^\s:]:\d{3,5}/,
  /[0-9a-f]{0,4}(?::[0-9a-f]{0,4}){2}/i,
  /[\p{L}\p{N}-]\.\p{L}{2}/u,
];

export interface ReportedEvent {
  action: string;
  targetType: string;
  targetId: string;
  targetName: string | null;
  detail: ReportedDetail | null;
}

type ReportedDetail = {
  /** The settings that changed. */
  fields?: string[];
  /** Nobody did it: the app acted by itself. */
  reason?: "expired";
  /** How many edits never reached the journal. */
  count?: number;
};

function text(value: unknown, max: number): string {
  if (typeof value !== "string") return "";
  return value
    .replace(/\p{Cc}/gu, "")
    .trim()
    .slice(0, max);
}

function nameFor(targetType: string, value: unknown): string | null {
  const name = text(value, MAX_NAME_LENGTH);
  const isRoute = targetType === "proxy" || targetType === "vpn";
  if (isRoute && ADDRESS_LIKE.some((address) => address.test(name))) {
    return null;
  }
  return name || null;
}

function detailOf(action: string, value: unknown): ReportedDetail | null {
  const { fields, reason, count } = (value ?? {}) as Record<string, unknown>;
  if (action === "journal.missing") {
    return Number.isSafeInteger(count) && Number(count) > 0
      ? { count: Math.min(Number(count), MAX_MISSING) }
      : null;
  }
  const changed = Array.isArray(fields)
    ? [...REPORTED_FIELDS].filter((field) => fields.includes(field))
    : [];
  const detail: ReportedDetail = {
    ...(changed.length > 0 && { fields: changed }),
    ...(reason === "expired" && AFTER_EXPIRY.has(action) && { reason }),
  };
  return Object.keys(detail).length > 0 ? detail : null;
}

/** One event as the journal keeps it, or null for one this server has no
 * words for: a newer app may report more than it knows. */
function reportedEvent(value: unknown): ReportedEvent | null {
  const event = (value ?? {}) as Record<string, unknown>;
  const { action } = event;
  if (typeof action !== "string" || !REPORTED_ACTIONS.has(action)) return null;
  const targetType = action.slice(0, action.indexOf("."));
  const targetId = text(event.targetId, MAX_ID_LENGTH);
  if (event.targetType !== targetType || !targetId) return null;
  const detail = detailOf(action, event.detail);
  if (action === "journal.missing" && !detail) return null;
  return {
    action,
    targetType,
    targetId,
    targetName: nameFor(targetType, event.targetName),
    detail,
  };
}

export function reportedEvents(body: unknown): ReportedEvent[] {
  const events = (body as { events?: unknown } | null | undefined)?.events;
  if (!Array.isArray(events) || events.length > MAX_REPORTED) {
    throw new BadRequestException(
      `events must be an array of at most ${MAX_REPORTED} entries`,
    );
  }
  return events.map(reportedEvent).filter((event) => event !== null);
}

/** A query parameter that has to look like `pattern` when it is there. */
function parameter(
  query: Record<string, unknown>,
  name: string,
  pattern: RegExp,
): string | undefined {
  const value = query[name];
  if (value === undefined || value === "") return undefined;
  if (typeof value !== "string" || !pattern.test(value)) {
    throw new BadRequestException(`Invalid ${name}`);
  }
  return value;
}

export function activityQuery(query: Record<string, unknown>): ActivityQuery {
  const cursor = parameter(query, "cursor", /^\d{1,15}$/);
  const limit = parameter(query, "limit", /^\d{1,6}$/);
  const targetType = parameter(query, "targetType", /^[a-z_]{1,32}$/);
  if (targetType && !TARGET_TYPES.has(targetType)) {
    throw new BadRequestException("Invalid targetType");
  }
  const since = parameter(query, "since", /^\d{4}-\d{2}-\d{2}/);
  if (since && Number.isNaN(Date.parse(since))) {
    throw new BadRequestException("Invalid since");
  }
  return {
    cursor: cursor ? Number(cursor) : undefined,
    limit: limit
      ? Math.min(Math.max(Number(limit), 1), MAX_PAGE)
      : DEFAULT_PAGE,
    actor: parameter(query, "actor", /^[\w:-]{1,128}$/),
    targetType,
    action: parameter(query, "action", /^[a-z_]{1,32}\.(?:\*|[a-z_]{1,32})$/),
    since: since ? new Date(since).toISOString() : undefined,
  };
}
