import type { ComponentType, ReactNode } from "react";
import {
  CopyIcon,
  LinkIcon,
  MonitorIcon,
  SlidersIcon,
} from "../components/Icons";
import { useSite } from "../context";
import { ComingSoon } from "./ComingSoon";
import { SectionHeader } from "./SectionHeader";

type AutomationKey = "api" | "sync" | "updates";

const sliders = (
  <div className="slider-badge">
    <SlidersIcon className="icon-20" />
  </div>
);

const owl = (
  <img
    src="/assets/owl.svg"
    alt=""
    className="auto-owl-logo"
    width={64}
    height={64}
    loading="lazy"
  />
);

const CARDS: readonly {
  key: AutomationKey;
  Icon: ComponentType<{ className?: string }>;
  panel: ReactNode;
}[] = [
  { key: "api", Icon: LinkIcon, panel: sliders },
  { key: "sync", Icon: CopyIcon, panel: sliders },
  { key: "updates", Icon: MonitorIcon, panel: owl },
];

export function Automation() {
  const { t } = useSite();

  return (
    <section id="automation" className="section container">
      <SectionHeader title={t.auto.title} subtitle={t.auto.sub} />
      <div className="grid-3">
        {CARDS.map(({ key, Icon, panel }) => (
          <article key={key} className="card">
            <h3 className="card-title-row">
              <Icon className="icon-16" />
              {t.auto[key].title}
            </h3>
            <p className="card-body">{t.auto[key].body}</p>
            <div className="auto-panel" aria-hidden="true">
              {panel}
            </div>
          </article>
        ))}
      </div>
      <ComingSoon />
    </section>
  );
}
