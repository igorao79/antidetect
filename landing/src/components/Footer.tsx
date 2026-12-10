import { useSite } from "../context";
import { LINKS } from "../site";
import { ExternalLink } from "./ExternalLink";
import { ExternalIcon } from "./Icons";
import { LangSwitch } from "./LangSwitch";
import { RouteLink } from "./RouteLink";

export function Footer() {
  const { t, lang } = useSite();

  return (
    <footer className="site-footer">
      <div className="container">
        <div className="footer-grid">
          <div className="footer-brand">
            <div className="wordmark">
              <img
                src="/assets/owl.svg"
                alt=""
                width={28}
                height={28}
                loading="lazy"
              />
              <span>owl</span>
            </div>
            <p className="small">{t.hero.kicker}</p>
          </div>
          <div>
            <h2 className="label footer-title">{t.footer.links}</h2>
            <ul className="footer-links">
              <li>
                <RouteLink to={{ lang, page: "privacy" }}>
                  {t.footer.privacy}
                </RouteLink>
              </li>
              <li>
                <RouteLink to={{ lang, page: "terms" }}>
                  {t.footer.terms}
                </RouteLink>
              </li>
            </ul>
          </div>
          <div>
            <h2 className="label footer-title">{t.footer.contact}</h2>
            <p className="placeholder">{t.footer.contactPlaceholder}</p>
          </div>
        </div>
        <div className="footer-bottom">
          <div className="footer-notes small">
            <p>
              {t.footer.basedOn}{" "}
              <ExternalLink href={LINKS.donut} className="text-link">
                Donut Browser
                <ExternalIcon />
              </ExternalLink>
              {t.footer.license}
            </p>
            <p>{t.footer.acceptableUse}</p>
            <p>© 2026 Owl. {t.footer.noTracking}</p>
          </div>
          <LangSwitch />
        </div>
      </div>
    </footer>
  );
}
