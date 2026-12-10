import { useSite } from "../context";
import { LINKS, pathFor } from "../site";
import { ExternalLink } from "./ExternalLink";
import { ExternalIcon } from "./Icons";

export function Footer() {
  const { t, lang } = useSite();

  return (
    <footer className="footer">
      <div className="container footer-grid">
        <div>
          <div className="footer-owl-wrap">
            <img
              src="/assets/owl.svg"
              alt=""
              className="footer-owl-img is-svg"
              width={340}
              height={340}
              loading="lazy"
            />
            <div className="footer-owl-grid" aria-hidden="true" />
          </div>
        </div>
        <div>
          <h2 className="footer-label">{t.footer.links}</h2>
          <div className="footer-links">
            <ExternalLink href={LINKS.releases}>
              {t.footer.download}
            </ExternalLink>
            <ExternalLink href={LINKS.source}>{t.footer.source}</ExternalLink>
            <a href={pathFor(lang, "privacy")}>{t.footer.privacy}</a>
            <a href={pathFor(lang, "terms")}>{t.footer.terms}</a>
          </div>

          <div className="footer-contact">
            <h2 className="footer-label">{t.footer.contact}</h2>
            <span className="placeholder">{t.footer.contactPlaceholder}</span>
          </div>

          <div className="footer-legal">
            <div>
              {t.footer.basedOn}{" "}
              <ExternalLink href={LINKS.donut} className="footer-donut-link">
                Donut Browser
                <ExternalIcon />
              </ExternalLink>
              {t.footer.license}
            </div>
            <div>{t.footer.acceptableUse}</div>
          </div>

          <p className="footer-copy">&copy; 2026 Owl. {t.footer.noTracking}</p>
        </div>
      </div>
    </footer>
  );
}
