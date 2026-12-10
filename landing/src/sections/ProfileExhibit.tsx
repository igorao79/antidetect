import { useState } from "react";
import { useSite } from "../context";
import { DEMO_GROUPS, type DemoProfile } from "../data/demo-profiles";
import { stagger } from "../lib/stagger";

const TAB_KEYS = ["profiles", "groups", "cookies", "proxies"] as const;

function ProfileCard({
  profile,
  isIsolated,
  onToggle,
}: {
  profile: DemoProfile;
  isIsolated: boolean;
  onToggle: () => void;
}) {
  const { t } = useSite();
  return (
    <button
      type="button"
      className={isIsolated ? "profile-card is-isolated" : "profile-card"}
      aria-pressed={isIsolated}
      onClick={onToggle}
    >
      <span className="profile-card-top">
        <span className="profile-card-name">{profile.name}</span>
        {isIsolated ? (
          <span className="label profile-tag">{t.exhibit.isolated}</span>
        ) : profile.isRunning ? (
          <span className="label profile-running">{t.exhibit.running}</span>
        ) : null}
      </span>
      <span className="profile-card-meta mono">
        <span>
          {profile.region} · {profile.address}
        </span>
        <span>{profile.timezone}</span>
      </span>
    </button>
  );
}

/** A simplified Owl window. Pressing a profile isolates it from the rest. */
export function ProfileExhibit() {
  const { t } = useSite();
  const [isolatedId, setIsolatedId] = useState<string | null>(null);

  return (
    <figure className="exhibit" data-reveal="rise" style={stagger(5)}>
      <figcaption className="visually-hidden">{t.exhibit.label}</figcaption>
      <div className="exhibit-window">
        <div className="exhibit-bar">
          <span className="exhibit-lights" aria-hidden="true">
            <span />
            <span />
            <span />
          </span>
          <span className="exhibit-tabs" aria-hidden="true">
            {TAB_KEYS.map((key) => (
              <span
                key={key}
                className={
                  key === "profiles" ? "exhibit-tab is-current" : "exhibit-tab"
                }
              >
                {t.exhibit.tabs[key]}
              </span>
            ))}
          </span>
          <span className="exhibit-address mono" aria-hidden="true">
            {t.exhibit.address}
          </span>
        </div>
        <div
          className={isolatedId ? "exhibit-pane has-isolated" : "exhibit-pane"}
        >
          {DEMO_GROUPS.map((group) => (
            <div key={group.key} className="exhibit-group">
              <p className="label exhibit-group-title">
                {t.exhibit.groups[group.key]}
              </p>
              <div className="exhibit-grid">
                {group.profiles.map((profile) => (
                  <ProfileCard
                    key={profile.id}
                    profile={profile}
                    isIsolated={isolatedId === profile.id}
                    onToggle={() =>
                      setIsolatedId((current) =>
                        current === profile.id ? null : profile.id,
                      )
                    }
                  />
                ))}
              </div>
            </div>
          ))}
        </div>
      </div>
      <p className="label exhibit-hint">{t.exhibit.hint}</p>
    </figure>
  );
}
