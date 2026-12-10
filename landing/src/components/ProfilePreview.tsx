import { type KeyboardEvent, useState } from "react";
import { useSite } from "../context";
import { DEMO_PROFILES, type DemoProfile } from "../data/demo-profiles";
import {
  ClockIcon,
  Dock,
  GlobeIcon,
  SearchIcon,
  SmallGlobeIcon,
  TickIcon,
} from "./Icons";

const INITIALLY_CHECKED = new Set(
  DEMO_PROFILES.filter((profile) => profile.isChecked).map(
    (profile) => profile.name,
  ),
);

const matches = (profile: DemoProfile, query: string): boolean =>
  !query ||
  profile.name.includes(query) ||
  profile.tag.toLowerCase().includes(query);

interface RowProps {
  readonly profile: DemoProfile;
  readonly isChecked: boolean;
  readonly isHidden: boolean;
  readonly onToggle: (name: string) => void;
}

function ProfileRow({ profile, isChecked, isHidden, onToggle }: RowProps) {
  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== " " && event.key !== "Enter") return;
    event.preventDefault();
    onToggle(profile.name);
  };

  return (
    <div
      className={`profile-row${isChecked ? " is-checked" : ""}`}
      style={isHidden ? { display: "none" } : undefined}
      tabIndex={0}
      role="checkbox"
      aria-checked={isChecked}
      onClick={() => onToggle(profile.name)}
      onKeyDown={handleKeyDown}
    >
      <div className="row-left">
        <span className="row-checkbox" aria-hidden="true">
          <TickIcon />
        </span>
        <div className="row-info">
          <span className="row-name">{profile.name}</span>
          <div className="row-meta">
            <span className="meta-item">
              <SmallGlobeIcon className="icon-14" />
              {profile.proxy}
            </span>
            <span className="meta-item">
              <ClockIcon className="icon-14" />
              {profile.timezone}
            </span>
          </div>
        </div>
      </div>
      <span className="row-tag">{profile.tag}</span>
    </div>
  );
}

/** The hero's window: a working miniature of Owl's profile list. */
export function ProfilePreview() {
  const { t } = useSite();
  const [query, setQuery] = useState("");
  const [checked, setChecked] =
    useState<ReadonlySet<string>>(INITIALLY_CHECKED);
  const normalizedQuery = query.trim().toLowerCase();

  const handleToggle = (name: string) =>
    setChecked((current) => {
      const next = new Set(current);
      if (next.has(name)) {
        next.delete(name);
      } else {
        next.add(name);
      }
      return next;
    });

  return (
    <section className="browser-window" aria-label={t.mock.label}>
      <div className="browser-toolbar">
        <div className="toolbar-left">
          <div className="window-dots" aria-hidden="true">
            <span className="window-dot" />
            <span className="window-dot" />
            <span className="window-dot" />
          </div>
          <img
            src="/assets/owl.svg"
            alt=""
            className="sidebar-owl"
            width={28}
            height={28}
          />
          <label className="search-field">
            <SearchIcon className="icon-14" />
            <input
              type="text"
              className="search-input"
              placeholder={t.mock.search}
              aria-label={t.mock.searchLabel}
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
          </label>
        </div>
        <div className="toolbar-right">
          <GlobeIcon className="icon-14 toolbar-globe" />
          <span className="status-running">
            <span className="status-dot" aria-hidden="true" />
            {t.mock.running}
          </span>
        </div>
      </div>

      <div className="profile-list">
        {DEMO_PROFILES.map((profile) => (
          <ProfileRow
            key={profile.name}
            profile={profile}
            isChecked={checked.has(profile.name)}
            isHidden={!matches(profile, normalizedQuery)}
            onToggle={handleToggle}
          />
        ))}
      </div>

      <p className="browser-empty">{t.mock.empty}</p>
      <Dock />
      <div className="browser-bottom-rule" />
    </section>
  );
}
