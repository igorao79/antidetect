import { ExternalLink } from "../components/ExternalLink";
import { AppleIcon, WindowsIcon } from "../components/Icons";
import { ProfilePreview } from "../components/ProfilePreview";
import { useSite } from "../context";
import { LINKS } from "../site";

export function Hero() {
  const { t } = useSite();

  return (
    <section className="hero container">
      <div className="hero-title-wrap">
        <h1 className="hero-title">{t.hero.title}</h1>
      </div>
      <p className="hero-sub">{t.hero.sub}</p>
      <div className="hero-actions">
        <ExternalLink href={LINKS.releases} className="btn btn-primary">
          <AppleIcon className="icon-14" />
          {t.hero.macos}
        </ExternalLink>
        <ExternalLink href={LINKS.releases} className="btn btn-dark">
          <WindowsIcon className="icon-14" />
          {t.hero.windows}
        </ExternalLink>
      </div>

      <ProfilePreview />

      <p className="platform-note">{t.hero.platforms}</p>
    </section>
  );
}
