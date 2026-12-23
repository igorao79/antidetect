/**
 * Profiles as JSON: Owl's own file, the profile lists the APIs of Octo,
 * Dolphin, AdsPower and GoLogin answer with, or a plain array of flat objects.
 * `scripts/migrate/export.mjs` writes Owl's file with the same converters.
 */

import { recogniseSource, type SourceTable } from "./aliases";
import { proxyFromObject } from "./proxy-object";
import { saysNoProxy } from "./proxy-protocol";

export type Product = "octo" | "dolphin" | "adspower" | "gologin";

/** One profile of Owl's JSON file. Account passwords are left out on purpose. */
export interface OwlProfile {
  name?: string;
  proxy?: string;
  proxyName?: string;
  rotationUrl?: string;
  cookies?: string | unknown[];
  note?: string;
  tags?: string[];
  group?: string;
  status?: string;
  startUrls?: string[];
  totp?: string;
  language?: string;
  accountLogin?: string;
}

type Json = Record<string, unknown>;

const isObject = (value: unknown): value is Json =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const list = (value: unknown): unknown[] => (Array.isArray(value) ? value : []);
const text = (value: unknown): string =>
  typeof value === "string" || typeof value === "number"
    ? String(value).trim()
    : "";
/** A value that is either a name or an object that carries one. */
const label = (value: unknown): string =>
  isObject(value) ? text(value.name ?? value.title) : text(value);
const labels = (value: unknown): string[] =>
  list(value).map(label).filter(Boolean);

/** A profile's proxy, without what is left of one that was switched off. */
function givenProxy(value: unknown, switchKey: string): Json {
  const proxy = isObject(value) ? value : {};
  return saysNoProxy(text(proxy[switchKey])) ? {} : proxy;
}

/** Empty fields are not written. */
function compact(profile: OwlProfile): OwlProfile {
  return Object.fromEntries(
    Object.entries(profile).filter(([, value]) => value?.length),
  );
}

// https://docs.octobrowser.net/llms-full.txt (GET /profiles, proxy object)
function fromOcto(item: Json): OwlProfile {
  const proxy = isObject(item.proxy) ? item.proxy : {};
  // A token without the edit permission gets "**" for the description.
  const note = text(item.description);
  return {
    name: text(item.title),
    proxy: proxyFromObject(proxy),
    proxyName: text(proxy.title),
    rotationUrl: text(proxy.change_ip_url),
    note: note === "**" ? "" : note,
    tags: labels(item.tags),
    group: label(item.folder),
    startUrls: labels(item.start_pages),
  };
}

const noteText = (value: unknown): string => {
  if (Array.isArray(value)) {
    return value.map(noteText).filter(Boolean).join("\n");
  }
  return isObject(value) ? text(value.content) : text(value);
};

// https://docs.dolphin-anty-cdn.com/openapi.yaml (browser_profile_list_item)
function fromDolphin(item: Json): OwlProfile {
  const proxy = isObject(item.proxy) ? item.proxy : {};
  const locale = isObject(item.locale) ? item.locale : {};
  return {
    name: text(item.name),
    proxy: proxyFromObject(proxy),
    proxyName: text(proxy.name),
    rotationUrl: text(proxy.changeIpUrl),
    note: noteText(item.notes),
    tags: labels(item.tags),
    status: label(item.status),
    startUrls: list(item.newHomepages)
      .map((page) => (isObject(page) ? text(page.url) : ""))
      .filter(Boolean),
    language: locale.mode === "manual" ? text(locale.value) : "",
    accountLogin: text(item.login),
  };
}

// https://documenter.getpostman.com/view/45822952/2sB34hEzQH (Query Profile v2,
// Query Proxy) and `user_proxy_config` in
// https://github.com/AdsPower/adspower-browser (packages/core/src/types/schemas.ts)
function fromAdsPower(item: Json): OwlProfile {
  const proxy = givenProxy(item.user_proxy_config, "proxy_soft");
  return {
    name: text(item.name),
    proxy: proxyFromObject({ ...proxy, proxy_url: "" }),
    rotationUrl: text(proxy.proxy_url),
    note: text(item.remark),
    tags: labels(item.tags),
    group: text(item.group_name),
    totp: text(item.fakey),
    accountLogin: text(item.username),
  };
}

// https://docs-download.gologin.com/openapi.json (GET /browser/v2,
// BrowserProxyCreateValidation)
function fromGoLogin(item: Json): OwlProfile {
  const proxy =
    item.proxyEnabled === false ? {} : givenProxy(item.proxy, "mode");
  const navigator = isObject(item.navigator) ? item.navigator : {};
  const startUrl = text(item.startUrl);
  return {
    name: text(item.name),
    // GoLogin's own built-in proxies have no address to move, so the check
    // refuses them by their mode's name.
    proxy: proxyFromObject(proxy),
    proxyName: text(proxy.customName),
    rotationUrl: text(proxy.changeIpUrl),
    note: text(item.notes),
    tags: labels(item.tags),
    group: labels(item.folders)[0] ?? "",
    startUrls: startUrl ? [startUrl] : [],
    language:
      item.autoLang === false ? text(navigator.language).split(",")[0] : "",
  };
}

const CONVERTERS: Record<Product, (item: Json) => OwlProfile> = {
  octo: fromOcto,
  dolphin: fromDolphin,
  adspower: fromAdsPower,
  gologin: fromGoLogin,
};

/** One profile of a product's API answer, as Owl's JSON file holds it. */
export function owlProfile(product: Product, item: unknown): OwlProfile {
  const source = isObject(item) ? item : {};
  const profile = CONVERTERS[product](source);
  // A script may have added the cookies to the listed profile.
  const { cookies } = source;
  return compact({
    ...profile,
    cookies: typeof cookies === "string" ? cookies.trim() : list(cookies),
  });
}

// The column names are Owl's own, so `HEADER_ALIASES` maps every one.
const COLUMNS: [keyof OwlProfile, string][] = [
  ["name", "Name"],
  ["proxy", "Proxy"],
  ["proxyName", "Proxy name"],
  ["rotationUrl", "Change IP link"],
  ["cookies", "Cookies"],
  ["note", "Note"],
  ["tags", "Tags"],
  ["group", "Group"],
  ["status", "Status"],
  ["startUrls", "Start pages"],
  ["totp", "2FA key"],
  ["language", "Language"],
  ["accountLogin", "Account login"],
];

/** A list as one cell, by line breaks where a value holds another separator. */
function joined(values: unknown[]): string {
  const lines = values.map((value) => String(value).replace(/\s*\n\s*/g, " "));
  return lines.some((line) => /[,;]/.test(line))
    ? lines.map((line) => `${line}\n`).join("")
    : lines.join(", ");
}

function cellOfField(field: keyof OwlProfile, value: unknown): string {
  if (field === "cookies") {
    if (Array.isArray(value)) {
      return value.length ? JSON.stringify(value) : "";
    }
    return text(value);
  }
  if (field === "proxy") return proxyFromObject(value);
  if (field === "tags") return joined(labels(value));
  if (field === "startUrls") return labels(value).join(" ");
  return text(value);
}

function profileTable(
  source: SourceTable["source"],
  profiles: OwlProfile[],
): SourceTable {
  const cells = profiles.map((profile) =>
    COLUMNS.map(([field]) => cellOfField(field, profile[field])),
  );
  const used = COLUMNS.map(
    ([field], index) => field === "name" || cells.some((row) => row[index]),
  );
  return {
    source,
    headers: COLUMNS.filter((_, index) => used[index]).map(([, name]) => name),
    rows: cells.map((row) => row.filter((_, index) => used[index])),
  };
}

function flatCell(key: string, value: unknown): string {
  if (value === null || value === undefined) return "";
  if (typeof value !== "object") return String(value);
  if (/^cookies?$/i.test(key)) return JSON.stringify(value);
  if (/^proxy$/i.test(key) && isObject(value)) {
    return proxyFromObject(value);
  }
  if (Array.isArray(value) && value.every((item) => typeof item !== "object")) {
    return joined(value);
  }
  return JSON.stringify(value);
}

function flatTable(items: Json[]): SourceTable {
  const headers = [...new Set(items.flatMap((item) => Object.keys(item)))];
  return {
    source: recogniseSource(headers),
    headers,
    rows: items.map((item) => headers.map((key) => flatCell(key, item[key]))),
  };
}

/** The product whose list this is, with its profiles. */
function productList(answer: Json): [Product, unknown[]] | null {
  const { data, profiles } = answer;
  if (isObject(data) && Array.isArray(data.list)) {
    return ["adspower", data.list];
  }
  if (Array.isArray(profiles) && "allProfilesCount" in answer) {
    return ["gologin", profiles];
  }
  if (!Array.isArray(data)) return null;
  if (data.some((item) => isObject(item) && ("title" in item || item.uuid))) {
    return ["octo", data];
  }
  if ("next_page_url" in answer || "per_page" in answer) {
    return ["dolphin", data];
  }
  return null;
}

/** `null` when the text is not JSON that holds profiles. */
export function tableFromJson(input: string): SourceTable | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(input.replace(/^\ufeff/, ""));
  } catch {
    // Not JSON is an answer here: the caller says the file was not read.
    return null;
  }
  if (Array.isArray(parsed)) {
    return parsed.length && parsed.every(isObject) ? flatTable(parsed) : null;
  }
  if (!isObject(parsed)) return null;
  if (parsed.owl_profiles === 1) {
    const profiles = list(parsed.profiles).filter(isObject);
    if (!profiles.length) return null;
    return {
      ...profileTable("owl", profiles),
      isIncomplete: parsed.incomplete === true,
    };
  }
  const found = productList(parsed);
  if (!found?.[1].length) return null;
  const [product, items] = found;
  return profileTable(
    product,
    items.map((item) => owlProfile(product, item)),
  );
}
