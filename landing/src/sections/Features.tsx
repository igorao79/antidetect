import type { ComponentType } from "react";
import { FileIcon, GlobeIcon, LockIcon, TagIcon } from "../components/Icons";
import { useSite } from "../context";
import { SectionHeader } from "./SectionHeader";

type FeatureKey = "proxy" | "storage" | "organize" | "cookies";

const FEATURES: readonly {
  key: FeatureKey;
  Icon: ComponentType<{ className?: string }>;
}[] = [
  { key: "proxy", Icon: GlobeIcon },
  { key: "storage", Icon: LockIcon },
  { key: "organize", Icon: TagIcon },
  { key: "cookies", Icon: FileIcon },
];

const STAGGER_MS = 60;

export function Features() {
  const { t } = useSite();

  return (
    <section id="features" className="section container">
      <SectionHeader title={t.features.title} subtitle={t.features.sub} />
      <div className="grid-2">
        {FEATURES.map(({ key, Icon }, index) => (
          <article
            key={key}
            className="card card-feature reveal-fade"
            style={{ transitionDelay: `${index * STAGGER_MS}ms` }}
          >
            <h3 className="card-title-row">
              <Icon className="icon-16" />
              {t.features[key].title}
            </h3>
            <p className="card-body">{t.features[key].body}</p>
          </article>
        ))}
      </div>
    </section>
  );
}
