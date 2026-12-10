import { MESSAGES } from "./i18n";
import { LANGS, pathFor, type Route, SITE_ORIGIN } from "./site";

const escapeAttribute = (value: string): string =>
  value
    .replaceAll("&", "&amp;")
    .replaceAll('"', "&quot;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");

const absolute = (path: string): string => `${SITE_ORIGIN}${path}`;

/** The <head> tags that differ from page to page. */
export function headTags({ lang, page }: Route): string {
  const t = MESSAGES[lang];
  const isHome = page === "home";
  const title = isHome ? t.meta.title : `${t[page].title} · Owl`;
  const description = isHome ? t.meta.description : t[page].title;
  const canonical = absolute(pathFor(lang, page));
  const alternates = LANGS.map(
    (alternate) =>
      `<link rel="alternate" hreflang="${alternate}" href="${absolute(pathFor(alternate, page))}">`,
  );

  return [
    `<title>${escapeAttribute(title)}</title>`,
    `<meta name="description" content="${escapeAttribute(description)}">`,
    `<link rel="canonical" href="${canonical}">`,
    ...alternates,
    `<link rel="alternate" hreflang="x-default" href="${absolute(pathFor("en", page))}">`,
    isHome ? "" : '<meta name="robots" content="noindex">',
    '<meta property="og:type" content="website">',
    `<meta property="og:title" content="${escapeAttribute(title)}">`,
    `<meta property="og:description" content="${escapeAttribute(description)}">`,
    `<meta property="og:url" content="${canonical}">`,
  ]
    .filter(Boolean)
    .join("\n    ");
}
