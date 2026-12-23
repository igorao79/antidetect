import type { TemplateSettings } from "@/types";

/** What a column of a person's table can hold. */
export type TableField =
  | "name"
  | "proxy"
  | "proxyType"
  | "proxyHost"
  | "proxyPort"
  | "proxyUser"
  | "proxyPassword"
  | "proxyName"
  | "rotationUrl"
  | "cookies"
  | "note"
  | "tags"
  | "group"
  | "status"
  | "startUrls"
  | "totp"
  | "language"
  | "accountLogin"
  | "accountPassword"
  | "skip";

/** The program an export came from; "owl" is Owl's own example or JSON. */
export type TableSource = "octo" | "dolphin" | "adspower" | "gologin" | "owl";

export type TableFormat = "csv" | "tsv" | "txt" | "xlsx";

export interface TableSheet {
  name: string | null;
  rows: string[][];
}

/** `read_profile_table`'s answer. */
export type TableContent =
  | { kind: "sheets"; format: TableFormat; sheets: TableSheet[] }
  | { kind: "json"; text: string };

export type TableInput = { text: string } | { path: string };

/** One profile to create, as the Rust commands take it. */
export interface TableRow {
  /** 1-based line in the source, for messages. */
  row: number;
  name?: string;
  proxy?: string;
  proxyName?: string;
  rotationUrl?: string;
  cookies?: string;
  note?: string;
  tags?: string[];
  group?: string;
  status?: string;
  startUrls?: string[];
  totp?: string;
  language?: string;
}

export interface TableRequest extends Record<string, unknown> {
  rows: TableRow[];
  settings: TemplateSettings;
}

export type TableIssueCode =
  | "NAME_DUPLICATE_IN_TABLE"
  | "NAME_EXISTS"
  | "NAME_TOO_LONG"
  | "PROXY_UNREADABLE"
  | "PROXY_AMBIGUOUS"
  | "PROXY_NAME_NOT_UNIQUE"
  | "PROXY_MISSING"
  | "ROTATION_URL_INVALID"
  | "COOKIES_UNREADABLE"
  | "COOKIES_ALL_EXPIRED"
  | "COOKIES_PARTLY_READ"
  | "COOKIES_NOT_KEPT"
  | "COOKIES_ONE_LAUNCH"
  | "CHANGE_IP_LINK_UNUSED"
  | "STATUS_UNKNOWN"
  | "TOTP_INVALID"
  | "START_URL_INVALID"
  | "LANGUAGE_INVALID"
  | "NOTE_TOO_LONG"
  | "GROUP_NAME_INVALID"
  | "TAG_TOO_LONG"
  | "TAGS_TOO_MANY"
  | "START_URLS_TOO_MANY"
  // The dialog's own: only it sees the cells a proxy was put together from.
  | "PROXY_LOGIN_CONFLICT"
  | "PROXY_INCOMPLETE"
  | "PROXY_TYPE_UNKNOWN"
  | "PROXY_TYPE_ASSUMED"
  | "DIGITS_LOST";

export interface TableIssue {
  severity: "error" | "warning";
  field: keyof TableRow;
  code: TableIssueCode;
  params?: Record<string, string>;
}

export interface TablePreviewRow {
  row: number;
  /** The name the profile will get, always a free one. */
  name: string;
  /** What the profile will use, from its row or from the settings. */
  proxy: null | {
    existingId: string | null;
    name: string;
    address: string;
    proxyType: string;
    /** Whether it was read with a login; says nothing about a share link. */
    hasLogin: boolean;
  };
  cookies: null | { count: number; expired: number };
  group: null | { name: string; isNew: boolean };
  issues: TableIssue[];
}

/** `preview_profile_table`'s answer. */
export interface TablePreview {
  rows: TablePreviewRow[];
  /** Rows without errors. */
  creatable: number;
  newProxies: number;
  newGroups: number;
}

/** `create_profiles_from_table`'s answer. Errors are backend-error JSON strings. */
export interface TableCreateResult {
  created: { row: number; id: string; name: string; warnings: string[] }[];
  failed: { row: number; name: string; error: string }[];
  cancelled: boolean;
}

/** The "profile-table-progress" event. */
export interface TableProgress {
  done: number;
  total: number;
}

export const MAX_TABLE_ROWS = 1000;
