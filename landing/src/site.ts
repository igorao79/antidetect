import type { Lang } from "./i18n";

export const SITE_ORIGIN = "https://owlbrowser.org";

export const LINKS = {
  releases: "https://github.com/igorao79/antidetect/releases/latest",
  source: "https://github.com/igorao79/antidetect",
  donut: "https://github.com/zhom/donutbrowser",
} as const;

export type PageKind = "home" | "privacy" | "terms";

export interface Route {
  readonly lang: Lang;
  readonly page: PageKind;
}

const LANG_PREFIX: Record<Lang, string> = { en: "/", ru: "/ru/" };
const PAGE_SLUG: Record<PageKind, string> = {
  home: "",
  privacy: "privacy/",
  terms: "terms/",
};

export const LANGS = Object.keys(LANG_PREFIX) as Lang[];
const PAGES = Object.keys(PAGE_SLUG) as PageKind[];

export const ROUTES: readonly Route[] = LANGS.flatMap((lang) =>
  PAGES.map((page) => ({ lang, page })),
);

export const pathFor = (lang: Lang, page: PageKind): string =>
  `${LANG_PREFIX[lang]}${PAGE_SLUG[page]}`;

export const otherLang = (lang: Lang): Lang => (lang === "en" ? "ru" : "en");

export function routeForPath(pathname: string): Route {
  const normalized = pathname.endsWith("/") ? pathname : `${pathname}/`;
  const match = ROUTES.find(
    (route) => pathFor(route.lang, route.page) === normalized,
  );
  return match ?? { lang: "en", page: "home" };
}
