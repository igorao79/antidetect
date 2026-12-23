/**
 * Column names Owl knows, the program a table came from, and AdsPower's TXT
 * export. Kept free of value imports so `node --test` loads it directly.
 */

import type { TableField, TableSource } from "./types";

export interface SourceTable {
  source: TableSource | null;
  headers: string[];
  rows: string[][];
  /** The export stopped half way, so the rows are not all there were. */
  isIncomplete?: boolean;
  /** Names of the fields Owl does not know, whose values were left out. */
  leftOutKeys?: string[];
}

/** Case, spaces, `_`, `-` and a byte order mark do not tell headers apart. */
export function normaliseHeader(text: string): string {
  return text
    .toLowerCase()
    .replace(/[\s_\-\ufeff]+/g, "")
    .replaceAll("ё", "е");
}

// Owl's own example CSV, in English and Russian.
const OWL_HEADERS: [TableField, string, string][] = [
  ["name", "Name", "Название"],
  ["proxy", "Proxy", "Прокси"],
  ["proxyName", "Proxy name", "Название прокси"],
  ["rotationUrl", "Change IP link", "Ссылка для смены IP"],
  ["cookies", "Cookies", "Cookie"],
  ["note", "Note", "Заметка"],
  ["tags", "Tags", "Теги"],
  ["group", "Group", "Группа"],
  ["status", "Status", "Статус"],
  ["startUrls", "Start pages", "Стартовые страницы"],
  ["totp", "2FA key", "Ключ 2FA"],
  ["language", "Language", "Язык"],
];

// Octo: https://static.octobrowser.net/client/octo-mass-add-profiles-en.csv
// AdsPower: https://help.adspower.com/docs/Bulk-Create
// Dolphin: https://docs.dolphin-anty.com/en/working-with-profiles/creating-and-editing-profiles-in-dolphin-anty
// The rest are names people commonly give these columns.
const OTHER_HEADERS: Partial<Record<TableField, string[]>> = {
  name: [
    "profile name",
    "title",
    "имя",
    "имя профиля",
    "название профиля",
    "профиль",
  ],
  proxy: [
    "proxy url",
    "proxy link",
    "ссылка прокси",
    "ссылка на прокси",
    "прокси сервер",
  ],
  proxyType: ["proxy type", "тип прокси"],
  proxyHost: [
    "proxy host",
    "proxy ip",
    "proxy address",
    "host",
    "ip",
    "ip address",
    "хост",
    "хост прокси",
    "адрес прокси",
    "айпи",
    "айпи прокси",
    "ip адрес",
    "ip прокси",
  ],
  proxyPort: ["proxy port", "port", "порт", "порт прокси"],
  proxyUser: ["proxy user", "proxy username", "proxy login", "логин прокси"],
  proxyPassword: ["proxy password", "proxy pass", "пароль прокси"],
  // A link in other words about changing the IP is told in `header-fields.ts`.
  rotationUrl: ["change ip", "ссылка смены ip", "смена ip", "смена айпи"],
  cookies: ["куки", "куки файлы", "кукис"],
  note: [
    "notes",
    "remark",
    "description",
    "comment",
    "описание",
    "заметки",
    "комментарий",
    "примечание",
  ],
  tags: ["tag", "тег", "метки"],
  group: ["group name", "folder", "папка"],
  startUrls: [
    "start page",
    "start url",
    "start urls",
    "tab",
    "tabs",
    "стартовая страница",
  ],
  totp: ["fakey", "2fa", "totp", "2fa secret", "код 2fa"],
  language: ["язык сайтов"],
  accountLogin: [
    "account login",
    "auth login",
    "username",
    "user",
    "login",
    "логин",
    "логин аккаунта",
    "пользователь",
    "имя пользователя",
  ],
  accountPassword: [
    "account password",
    "password",
    "pass",
    "email password",
    "пароль",
    "пароль аккаунта",
  ],
};

export const HEADER_ALIASES: Record<string, TableField> = Object.fromEntries(
  [
    ...OWL_HEADERS.flatMap(([field, ...names]) =>
      names.map((name) => [name, field] as const),
    ),
    ...Object.entries(OTHER_HEADERS).flatMap(([field, names]) =>
      names.map((name) => [name, field as TableField] as const),
    ),
  ].map(([name, field]) => [normaliseHeader(name), field]),
);

const OWL_NAMES = new Set(
  OWL_HEADERS.flatMap(([, ...names]) => names.map(normaliseHeader)),
);

export function recogniseSource(headers: string[]): TableSource | null {
  const found = new Set(headers.map(normaliseHeader).filter(Boolean));
  const count = (...names: string[]) =>
    names.filter((name) => found.has(name)).length;

  // AdsPower: https://help.adspower.com/docs/Bulk-Create. Its `proxyurl` is no
  // mark: people name a column of proxies like that.
  if (count("proxytype", "remark", "fakey", "ipchecker") >= 2) {
    return "adspower";
  }
  // Octo: https://static.octobrowser.net/client/octo-mass-add-profiles-en.csv
  if (
    count("profilename", "description") === 2 &&
    count("useragent", "cookie", "folder") > 0
  ) {
    return "octo";
  }
  // GoLogin, from a sample export a third party published (not from GoLogin's
  // documentation): https://github.com/faridfadhlan/gologin-commonjs/blob/main/gologin/profile_export_example.csv
  if (
    count(
      "navigator.useragent",
      "navigator.resolution",
      "proxy.autoproxyregion",
      "webglmetadata.renderer",
    ) >= 2
  ) {
    return "gologin";
  }
  const named = count("name", "название") > 0;
  if (named && found.size > 1 && [...found].every((h) => OWL_NAMES.has(h))) {
    return "owl";
  }
  return null;
}

// AdsPower TXT template keys: https://help.adspower.com/docs/Bulk-Create
const ADSPOWER_KEYS = new Set(
  (
    "acc_id id name remark group tab platform username password fakey cookie " +
    "proxytype ipchecker proxy proxyurl ip countrycode regioncode citycode " +
    "proxyid ua resolution"
  ).split(" "),
);
const BLOCK_SEPARATOR = /^\*{3,}$/;
/**
 * A short text before `=` is a key, also one with spaces, Cyrillic or a colon:
 * added to the field before, a password would end up in the note. Cookies as
 * JSON and web addresses go on over several lines and are not keys.
 */
const KEY_LINE =
  /^\s*([\p{L}\p{N}](?:(?!\/\/)[^="'{}[\]<>;?\t]){0,39}?)\s*=(.*)$/u;

type KeyLine = { separator: true } | { key: string; value: string } | string;

function readLine(line: string): KeyLine {
  if (BLOCK_SEPARATOR.test(line.trim())) return { separator: true };
  const [, key, value = ""] = KEY_LINE.exec(line) ?? [];
  return key ? { key, value: value.trim() } : line;
}

function keyValueBlocks(text: string) {
  const blocks: Map<string, string>[] = [];
  const leftOut = new Set<string>();
  let block = new Map<string, string>();
  let last: string | null = null;
  const close = () => {
    if (block.size > 0) blocks.push(block);
    block = new Map();
    last = null;
  };
  for (const line of text.replace(/^\ufeff/, "").split(/\r?\n/)) {
    const read = readLine(line);
    if (typeof read === "string") {
      // A cookie that was exported over several lines, or an unknown field's
      // tail, which is left out with it.
      if (last && read.trim()) block.set(last, `${block.get(last)}\n${read}`);
    } else if ("separator" in read) {
      close();
    } else {
      const key = read.key.toLowerCase();
      last = ADSPOWER_KEYS.has(key) ? key : null;
      if (last) block.set(last, read.value);
      else leftOut.add(read.key);
    }
  }
  close();
  return { blocks, leftOutKeys: [...leftOut] };
}

/** AdsPower's TXT export: `key=value` blocks with a line of `*` between. */
export function tableFromKeyValueText(text: string): SourceTable | null {
  const { blocks, leftOutKeys } = keyValueBlocks(text);
  const headers = [...new Set(blocks.flatMap((block) => [...block.keys()]))];
  const marks = ["name", "remark", "proxytype", "proxy", "fakey", "acc_id"];
  if (headers.length < 2 || !headers.some((key) => marks.includes(key))) {
    return null;
  }
  const rows = blocks.map((block) =>
    headers.map((key) => {
      const value = block.get(key) ?? "";
      return key === "proxytype" && value.toLowerCase() === "noproxy"
        ? ""
        : value;
    }),
  );
  return { source: "adspower", headers, rows, leftOutKeys };
}
