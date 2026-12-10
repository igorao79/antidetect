import { LinkIcon, ListIcon, TickIcon, UsersIcon } from "../components/Icons";
import { useSite } from "../context";
import { SectionHeader } from "./SectionHeader";

const SHARED_PROFILES = [
  {
    name: "storefront-qa",
    proxy: "198.51.100.20:8080 · DE",
    tag: "QA",
    isAccent: true,
  },
  {
    name: "campaign-stage",
    proxy: "203.0.113.10:3128 · US",
    tag: "Ads",
    isAccent: false,
  },
] as const;

export function Team() {
  const { t } = useSite();

  return (
    <section id="team" className="section container">
      <SectionHeader title={t.team.title} subtitle={t.team.sub} />
      <div className="card card-wide reveal-scale">
        <div className="team-left" aria-hidden="true">
          <div className="team-table-box">
            {SHARED_PROFILES.map((profile) => (
              <div key={profile.name} className="team-row">
                <div className="team-row-left">
                  <span
                    className="row-checkbox"
                    style={{ color: "var(--ink-tick)" }}
                  >
                    <TickIcon />
                  </span>
                  <div>
                    <div className="team-row-name">{profile.name}</div>
                    <div className="team-row-sub">{profile.proxy}</div>
                  </div>
                </div>
                <span
                  className={profile.isAccent ? "team-tag-accent" : "row-tag"}
                >
                  {profile.tag}
                </span>
              </div>
            ))}
          </div>
          <div className="team-actions">
            <span className="btn btn-primary">
              <UsersIcon className="icon-14" />
              {t.team.shareButton}
            </span>
            <span className="btn btn-dark">
              <LinkIcon className="icon-14" />
              {t.team.inviteButton}
            </span>
          </div>
        </div>

        <div className="team-right">
          <div className="team-right-block">
            <h3 className="card-title-row">
              <UsersIcon className="icon-16" />
              {t.team.share.title}
            </h3>
            <p className="card-body">{t.team.share.body}</p>
          </div>
          <div className="team-right-block">
            <h3 className="card-title-row">
              <ListIcon className="icon-16" />
              {t.team.server.title}
            </h3>
            <p className="card-body">{t.team.server.body}</p>
          </div>
        </div>
      </div>
    </section>
  );
}
