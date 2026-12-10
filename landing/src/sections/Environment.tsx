import type { ReactNode } from "react";
import {
  ChevronIcon,
  ClockIcon,
  GlobeIcon,
  GridIcon,
  LanguageIcon,
  PinIcon,
  TickIcon,
} from "../components/Icons";
import { useSite } from "../context";
import { SectionHeader } from "./SectionHeader";

const TIMEZONES = [
  "GMT -05:00",
  "GMT +00:00",
  "GMT +01:00",
  "GMT +02:00",
] as const;

interface SettingCardProps {
  readonly icon: ReactNode;
  readonly title: string;
  readonly body: string;
  readonly panel: ReactNode;
}

function SettingCard({ icon, title, body, panel }: SettingCardProps) {
  return (
    <article className="card card-setting">
      <div>
        <h3 className="card-title-row">
          {icon}
          {title}
        </h3>
        <p className="card-body">{body}</p>
      </div>
      <div className="setting-panel-wrap" aria-hidden="true">
        <div className="mini-panel reveal-clip">{panel}</div>
      </div>
    </article>
  );
}

const timezonePanel = (
  <div className="mini-dropdown">
    {TIMEZONES.map((zone, index) => (
      <div
        key={zone}
        className={`mini-dd-item${index === 0 ? " is-active" : ""}`}
      >
        <span>{zone}</span>
        {index === 0 && <TickIcon />}
      </div>
    ))}
  </div>
);

const languagePanel = (
  <div className="mini-tags">
    <span className="mini-tag mini-tag-outline">de-DE</span>
    <span className="mini-tag mini-tag-solid">en-US</span>
    <span className="mini-tag mini-tag-faint">fr-FR</span>
  </div>
);

export function Environment() {
  const { t } = useSite();

  const locationPanel = (
    <>
      <div className="mini-key-badge">
        <GlobeIcon className="icon-16" />
      </div>
      <div className="mini-input-row">
        <span>{t.env.location.panel}</span>
        <ChevronIcon className="icon-14" />
      </div>
    </>
  );

  const groupsPanel = (
    <div className="mini-table">
      <div className="mini-table-row">
        <div className="mini-table-left">
          <span className="mini-chk checked" />
          <span className="mini-bar" />
        </div>
        <span className="mini-pill-v">SMM</span>
      </div>
      <div className="mini-table-row">
        <div className="mini-table-left">
          <span className="mini-chk" />
          <span className="mini-bar" style={{ width: 36 }} />
        </div>
      </div>
      <div className="mini-btn-v">{t.env.groups.panel}</div>
    </div>
  );

  return (
    <section className="section container">
      <SectionHeader title={t.env.title} subtitle={t.env.sub} />
      <div className="grid-4">
        <SettingCard
          icon={<ClockIcon className="icon-16" />}
          title={t.env.timezone.title}
          body={t.env.timezone.body}
          panel={timezonePanel}
        />
        <SettingCard
          icon={<LanguageIcon className="icon-16" />}
          title={t.env.language.title}
          body={t.env.language.body}
          panel={languagePanel}
        />
        <SettingCard
          icon={<PinIcon className="icon-16" />}
          title={t.env.location.title}
          body={t.env.location.body}
          panel={locationPanel}
        />
        <SettingCard
          icon={<GridIcon className="icon-16" />}
          title={t.env.groups.title}
          body={t.env.groups.body}
          panel={groupsPanel}
        />
      </div>
    </section>
  );
}
