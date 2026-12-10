import { useSite } from "../context";
import { LANGS } from "../site";
import { RouteLink } from "./RouteLink";

const LANG_NAMES = { en: "English", ru: "Русский" } as const;

/** EN | RU. Each item links to the other language's page and switches in place. */
export function LangSwitch() {
  const { lang, page, t } = useSite();

  return (
    <nav className="lang-switch" aria-label={t.nav.langLabel}>
      {LANGS.map((code) => (
        <RouteLink
          key={code}
          to={{ lang: code, page }}
          className={code === lang ? "lang-item is-current" : "lang-item"}
          ariaLabel={LANG_NAMES[code]}
          ariaCurrent={code === lang}
          hrefLang={code}
          lang={code}
        >
          {code.toUpperCase()}
        </RouteLink>
      ))}
    </nav>
  );
}
