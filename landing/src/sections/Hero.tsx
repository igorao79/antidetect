import { NightSky } from "../components/NightSky";
import { StoreBadge } from "../components/StoreBadge";
import { WatchingOwl } from "../components/WatchingOwl";
import { useSite } from "../context";
import { stagger } from "../lib/stagger";
import { ProfileExhibit } from "./ProfileExhibit";

export function Hero() {
  const { t } = useSite();

  return (
    <section className="hero" aria-labelledby="hero-title" data-observe>
      <NightSky />
      <div className="container hero-grid">
        <div className="hero-copy">
          <p className="label kicker hero-in" style={stagger(0)}>
            {t.hero.kicker}
          </p>
          <h1 id="hero-title" className="hero-title hero-in" style={stagger(1)}>
            {t.hero.title}
          </h1>
          <p className="lead hero-in" style={stagger(2)}>
            {t.hero.sub}
          </p>
          <div className="hero-actions hero-in" style={stagger(3)}>
            <StoreBadge />
            <a href="#features" className="text-link hero-explore">
              {t.hero.explore}
              <span aria-hidden="true">↓</span>
            </a>
          </div>
          <p className="label hero-platforms hero-in" style={stagger(4)}>
            {t.hero.platforms}
          </p>
        </div>
        <div className="hero-owl hero-in" style={stagger(1)}>
          <WatchingOwl
            id="hero-owl"
            label={t.hero.owlLabel}
            className="hero-owl-svg"
          />
        </div>
      </div>
      <div className="container">
        <ProfileExhibit />
      </div>
    </section>
  );
}
