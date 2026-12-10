import { MESSAGES } from "./i18n";
import { LANGS, pathFor, type Route, SITE_ORIGIN } from "./site";

export interface HeadData {
  readonly lang: string;
  readonly title: string;
  readonly description: string;
  readonly canonical: string;
  readonly alternates: readonly { hreflang: string; href: string }[];
  readonly isIndexed: boolean;
}

const absolute = (path: string): string => `${SITE_ORIGIN}${path}`;

/** What the <head> says for one route; shared by the pre-render and the client. */
export function headData({ lang, page }: Route): HeadData {
  const t = MESSAGES[lang];
  const isHome = page === "home";
  return {
    lang,
    title: isHome ? t.meta.title : `${t[page].title} · Owl`,
    description: isHome ? t.meta.description : t[page].title,
    canonical: absolute(pathFor(lang, page)),
    alternates: [
      ...LANGS.map((alternate) => ({
        hreflang: alternate,
        href: absolute(pathFor(alternate, page)),
      })),
      { hreflang: "x-default", href: absolute(pathFor("en", page)) },
    ],
    isIndexed: isHome,
  };
}

const escapeAttribute = (value: string): string =>
  value
    .replaceAll("&", "&amp;")
    .replaceAll('"', "&quot;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");

/** The pre-rendered head tags of a route. */
export function headTags(route: Route): string {
  const head = headData(route);
  const title = escapeAttribute(head.title);
  const description = escapeAttribute(head.description);
  return [
    `<title>${title}</title>`,
    `<meta name="description" content="${description}">`,
    `<link rel="canonical" href="${head.canonical}">`,
    ...head.alternates.map(
      ({ hreflang, href }) =>
        `<link rel="alternate" hreflang="${hreflang}" href="${href}">`,
    ),
    `<meta name="robots" content="${head.isIndexed ? "index" : "noindex"}">`,
    '<meta property="og:type" content="website">',
    `<meta property="og:title" content="${title}">`,
    `<meta property="og:description" content="${description}">`,
    `<meta property="og:url" content="${head.canonical}">`,
    `<meta property="og:locale" content="${head.lang === "ru" ? "ru_RU" : "en_US"}">`,
  ].join("\n    ");
}

function setContent(selector: string, value: string): void {
  document.head.querySelector(selector)?.setAttribute("content", value);
}

/** Brings the live document's head in line with a route after a client switch. */
export function applyHead(route: Route): void {
  const head = headData(route);
  document.documentElement.lang = head.lang;
  document.title = head.title;
  setContent('meta[name="description"]', head.description);
  setContent('meta[name="robots"]', head.isIndexed ? "index" : "noindex");
  setContent('meta[property="og:title"]', head.title);
  setContent('meta[property="og:description"]', head.description);
  setContent('meta[property="og:url"]', head.canonical);
  setContent(
    'meta[property="og:locale"]',
    head.lang === "ru" ? "ru_RU" : "en_US",
  );
  document.head
    .querySelector('link[rel="canonical"]')
    ?.setAttribute("href", head.canonical);
  for (const { hreflang, href } of head.alternates) {
    document.head
      .querySelector(`link[rel="alternate"][hreflang="${hreflang}"]`)
      ?.setAttribute("href", href);
  }
}
