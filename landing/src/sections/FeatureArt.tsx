import { CheckIcon, GlobeIcon, UserIcon } from "../components/Icons";
import { useSite } from "../context";
import { stagger } from "../lib/stagger";

/** Three profile panes that separate as the row comes into view. */
export function PaneStack() {
  const { t } = useSite();
  const panes = [
    t.features.isolation.paneA,
    t.features.isolation.paneB,
    t.features.isolation.paneC,
  ];

  return (
    <div className="pane-stack" aria-hidden="true">
      {panes.map((name, index) => (
        <div key={name} className={`pane pane-${index + 1}`}>
          <div className="pane-head">
            <span className="pane-dots">
              <span />
              <span />
              <span />
            </span>
            <span className="label pane-name">{name}</span>
          </div>
          <div className="pane-lines">
            <span />
            <span />
            <span />
          </div>
          <div className="pane-store mono">
            <span>cookies</span>
            <span>storage</span>
            <span>tabs</span>
          </div>
        </div>
      ))}
    </div>
  );
}

/** Profile → proxy check → web, the line flowing while it is on screen. */
export function RouteLine() {
  const { t } = useSite();
  const { profile, checked, web } = t.features.proxy;

  return (
    <div className="route" aria-hidden="true">
      <svg
        aria-hidden="true"
        className="route-svg"
        viewBox="0 0 560 220"
        preserveAspectRatio="xMidYMid meet"
      >
        <path
          className="route-path route-base"
          d="M70 150 C160 150 190 70 280 70 S400 150 490 150"
        />
        <path
          className="route-path route-flow"
          data-loop
          d="M70 150 C160 150 190 70 280 70 S400 150 490 150"
        />
      </svg>
      <div className="route-node route-node-profile">
        <span className="route-icon">
          <UserIcon size={18} />
        </span>
        <span className="label">{profile}</span>
      </div>
      <div className="route-node route-node-check">
        <span className="route-icon is-check">
          <CheckIcon size={18} />
        </span>
        <span className="label">{checked}</span>
      </div>
      <div className="route-node route-node-web">
        <span className="route-icon">
          <GlobeIcon size={18} />
        </span>
        <span className="label">{web}</span>
      </div>
      <div className="route-types mono">
        <span>HTTP</span>
        <span>SOCKS5</span>
        <span>SSH</span>
      </div>
    </div>
  );
}

/** The proxy region on top; timezone, language and location tick in under it. */
export function EnvironmentTable() {
  const { t } = useSite();
  const env = t.features.environment;
  const rows = [
    { label: env.timezone, value: "Europe/Berlin" },
    { label: env.language, value: "de-DE" },
    { label: env.location, value: "50.11, 8.68" },
  ];

  return (
    <div className="env" aria-hidden="true">
      <div className="env-exit">
        <span className="label">{env.exit}</span>
        <span className="mono env-exit-value">DE · 198.51.100.20</span>
      </div>
      <ul className="env-rows">
        {rows.map((row, index) => (
          <li key={row.label} className="env-row" style={stagger(index + 2)}>
            <span className="env-label">{row.label}</span>
            <span className="mono env-value">{row.value}</span>
            <span className="env-tick">
              <CheckIcon size={14} />
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}
