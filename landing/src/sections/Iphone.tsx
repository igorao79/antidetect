import { StoreBadge } from "../components/StoreBadge";
import { useSite } from "../context";
import { DEMO_GROUPS } from "../data/demo-profiles";

const POINT_KEYS = ["profiles", "proxy", "engine"] as const;
const PHONE_PROFILES = DEMO_GROUPS.flatMap((group) => group.profiles).slice(
  0,
  5,
);

function Phone() {
  const { t } = useSite();
  return (
    <div className="phone" aria-hidden="true">
      <div className="phone-screen">
        <div className="phone-status mono">
          <span>9:41</span>
          <span className="phone-island" />
        </div>
        <p className="phone-title">{t.iphone.screenTitle}</p>
        <ul className="phone-list">
          {PHONE_PROFILES.map((profile) => (
            <li key={profile.id} className="phone-row">
              <span className="phone-avatar">
                {profile.name.charAt(0).toUpperCase()}
              </span>
              <span className="phone-row-text">
                <span>{profile.name}</span>
                <span className="mono">
                  {profile.region} · {profile.address}
                </span>
              </span>
              {profile.isRunning ? <span className="phone-running" /> : null}
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}

export function Iphone() {
  const { t } = useSite();

  return (
    <section
      id="iphone"
      className="section container"
      aria-labelledby="iphone-title"
    >
      <div className="split iphone">
        <div className="col-5 iphone-stage" data-reveal="rise">
          <Phone />
        </div>
        <div className="col-6 iphone-copy" data-reveal="rise">
          <p className="label kicker">{t.iphone.kicker}</p>
          <h2 id="iphone-title" className="h2">
            {t.iphone.title}
          </h2>
          <p className="body">{t.iphone.body}</p>
          <ul className="iphone-points">
            {POINT_KEYS.map((key) => (
              <li key={key}>{t.iphone.points[key]}</li>
            ))}
          </ul>
          <StoreBadge />
        </div>
      </div>
    </section>
  );
}
