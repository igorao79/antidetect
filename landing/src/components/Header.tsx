import { useEffect, useRef, useState } from "react";
import { useSite } from "../context";
import { LINKS, otherLang, pathFor } from "../site";
import { ExternalLink } from "./ExternalLink";

const SECTION_LINKS = ["features", "team", "automation"] as const;
type SectionId = (typeof SECTION_LINKS)[number];

/** The sliding pill behind the section links, as on the original design. */
function SectionLinks() {
  const { t } = useSite();
  const wrapRef = useRef<HTMLDivElement>(null);
  const pillRef = useRef<HTMLDivElement>(null);
  const [active, setActive] = useState<SectionId>("features");
  const [hovered, setHovered] = useState<SectionId | null>(null);
  const target = hovered ?? active;

  useEffect(() => {
    const movePill = () => {
      const wrap = wrapRef.current;
      const pill = pillRef.current;
      const link = wrap?.querySelector<HTMLElement>(
        `[data-section="${target}"]`,
      );
      if (!wrap || !pill || !link) return;
      const wrapRect = wrap.getBoundingClientRect();
      const linkRect = link.getBoundingClientRect();
      pill.style.width = `${linkRect.width}px`;
      pill.style.transform = `translate(${linkRect.left - wrapRect.left}px, -50%)`;
    };
    movePill();
    window.addEventListener("resize", movePill);
    return () => window.removeEventListener("resize", movePill);
  }, [target]);

  useEffect(() => {
    const wrap = wrapRef.current;
    if (!wrap) return;
    const handleLeave = () => setHovered(null);
    wrap.addEventListener("mouseleave", handleLeave);
    return () => wrap.removeEventListener("mouseleave", handleLeave);
  }, []);

  return (
    <div className="nav-links" ref={wrapRef}>
      <div className="nav-pill-bg" ref={pillRef} aria-hidden="true" />
      {SECTION_LINKS.map((id) => (
        <a
          key={id}
          href={`#${id}`}
          data-section={id}
          className={`nav-link${id === active ? " is-active" : ""}`}
          onMouseEnter={() => setHovered(id)}
          onFocus={() => setHovered(id)}
          onBlur={() => setHovered(null)}
          onClick={() => setActive(id)}
        >
          {t.nav[id]}
        </a>
      ))}
    </div>
  );
}

export function Header() {
  const { t, lang, page } = useSite();
  const alternate = otherLang(lang);

  return (
    <header className="container">
      <nav className="nav" aria-label={t.nav.label}>
        <div className="nav-left">
          <a
            href={pathFor(lang, "home")}
            className="nav-brand"
            aria-label={t.nav.home}
          >
            <img
              src="/assets/owl.svg"
              alt=""
              className="nav-logo"
              width={26}
              height={26}
            />
          </a>
          {page === "home" && <SectionLinks />}
        </div>
        <div className="nav-right">
          <a
            href={pathFor(alternate, page)}
            className="lang-switch"
            hrefLang={alternate}
            lang={alternate}
            aria-label={t.nav.otherLabel}
          >
            {t.nav.otherShort}
          </a>
          <ExternalLink href={LINKS.releases} className="btn btn-dark">
            {t.nav.download}
          </ExternalLink>
        </div>
      </nav>
    </header>
  );
}
