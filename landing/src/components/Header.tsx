import { useEffect, useState } from "react";
import { useSite } from "../context";
import { pathFor } from "../site";
import { LangSwitch } from "./LangSwitch";
import { RouteLink } from "./RouteLink";
import { StoreBadge } from "./StoreBadge";

const SECTION_LINKS = ["features", "team", "iphone"] as const;
const SCROLLED_AFTER_PX = 8;

function useHasScrolled(): boolean {
  const [hasScrolled, setHasScrolled] = useState(false);
  useEffect(() => {
    const update = () => setHasScrolled(window.scrollY > SCROLLED_AFTER_PX);
    update();
    window.addEventListener("scroll", update, { passive: true });
    return () => window.removeEventListener("scroll", update);
  }, []);
  return hasScrolled;
}

export function Header() {
  const { t, lang, page } = useSite();
  const hasScrolled = useHasScrolled();
  const sectionBase = page === "home" ? "" : pathFor(lang, "home");

  return (
    <header className={hasScrolled ? "site-header is-scrolled" : "site-header"}>
      <div className="container site-header-row">
        <RouteLink
          to={{ lang, page: "home" }}
          className="wordmark"
          ariaLabel={t.nav.home}
        >
          <img src="/assets/owl.svg" alt="" width={28} height={28} />
          <span>owl</span>
        </RouteLink>
        <nav className="header-nav" aria-label={t.nav.label}>
          {SECTION_LINKS.map((id) => (
            <a
              key={id}
              href={`${sectionBase}#${id}`}
              className="label header-link"
            >
              {t.nav[id]}
            </a>
          ))}
        </nav>
        <div className="header-end">
          <LangSwitch />
          <StoreBadge compact />
        </div>
      </div>
    </header>
  );
}
