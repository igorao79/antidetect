import { PointerIcon } from "../components/Icons";
import { useSite } from "../context";

const MIRROR_WINDOWS = ["leader", "follower", "follower"] as const;

function ApiCard() {
  return (
    <pre className="code-card" aria-hidden="true">
      <code>
        <span className="code-comment"># start a profile from a script</span>
        {"\n"}
        <span className="code-key">curl</span> -X POST \{"\n"}
        {"  "}http://127.0.0.1:10108/v1/profiles/
        <span className="code-var">$ID</span>/run \{"\n"}
        {"  "}-H{" "}
        <span className="code-string">
          "Authorization: Bearer $OWL_API_KEY"
        </span>
      </code>
    </pre>
  );
}

function MirrorWindows() {
  const { t } = useSite();
  return (
    <div className="mirror" aria-hidden="true">
      {MIRROR_WINDOWS.map((role, index) => (
        <div key={`${role}-${index}`} className={`mirror-window is-${role}`}>
          <span className="label mirror-role">{t.automation.sync[role]}</span>
          <span className="mirror-field" />
          <span className="mirror-line" />
          <span className="mirror-line is-short" />
          <span className="mirror-button" />
          <span className="mirror-pointer" data-loop>
            <PointerIcon />
          </span>
        </div>
      ))}
    </div>
  );
}

export function Automation() {
  const { t } = useSite();
  const { api, sync } = t.automation;

  return (
    <section
      id="automation"
      className="section container"
      aria-labelledby="automation-title"
    >
      <div className="automation-head" data-reveal="rise">
        <p className="label kicker">{t.automation.kicker}</p>
        <h2 id="automation-title" className="h2">
          {t.automation.title}
        </h2>
      </div>
      <div className="automation-grid">
        <article className="automation-item is-api" data-reveal="rise">
          <ApiCard />
          <h3 className="h4">{api.title}</h3>
          <p className="body">{api.body}</p>
        </article>
        <article className="automation-item is-sync" data-reveal="rise">
          <MirrorWindows />
          <h3 className="h4">{sync.title}</h3>
          <p className="body">{sync.body}</p>
        </article>
      </div>
    </section>
  );
}
