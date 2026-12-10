import { useSite } from "../context";
import { stagger } from "../lib/stagger";

const ROW_KEYS = ["shared", "presence", "deploy"] as const;

const PRESENCE = [
  { name: "client-a · smm", holder: "A", isOpen: true },
  { name: "storefront-de", holder: "M", isOpen: true },
  { name: "qa-staging", holder: null, isOpen: false },
] as const;

function PresenceList() {
  return (
    <div className="presence" aria-hidden="true">
      <div className="presence-head mono">
        <span>owl-server</span>
        <span className="presence-cmd">docker compose up -d</span>
      </div>
      <ul>
        {PRESENCE.map((row, index) => (
          <li
            key={row.name}
            className="presence-row"
            style={stagger(index + 1)}
          >
            <span className="mono">{row.name}</span>
            {row.holder ? (
              <span className="presence-holder">
                <span className="presence-dot" />
                <span className="presence-avatar">{row.holder}</span>
              </span>
            ) : (
              <span className="presence-free" />
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}

export function Team() {
  const { t } = useSite();

  return (
    <section
      id="team"
      className="section container"
      aria-labelledby="team-title"
    >
      <div className="team-panel">
        <div className="split split-top">
          <div className="col-6 team-copy" data-reveal="rise">
            <p className="label kicker">{t.team.kicker}</p>
            <h2 id="team-title" className="h2">
              {t.team.title}
            </h2>
            <p className="body">{t.team.body}</p>
            <div className="team-art" data-reveal="fade">
              <PresenceList />
            </div>
          </div>
          <ul className="col-6 ruled-list team-rows" data-observe>
            {ROW_KEYS.map((key, index) => (
              <li key={key} className="ruled-row" style={stagger(index)}>
                <span className="label ruled-index">
                  {String(index + 1).padStart(2, "0")}
                </span>
                <div>
                  <h3 className="h4">{t.team.rows[key].title}</h3>
                  <p className="body ruled-body">{t.team.rows[key].body}</p>
                </div>
              </li>
            ))}
          </ul>
        </div>
      </div>
    </section>
  );
}
