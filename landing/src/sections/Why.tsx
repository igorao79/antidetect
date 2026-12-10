import { useSite } from "../context";
import { stagger } from "../lib/stagger";

const ROW_KEYS = ["environment", "organize", "cookies", "updates"] as const;

export function Why() {
  const { t } = useSite();

  return (
    <section className="section container" aria-labelledby="why-title">
      <div className="split split-top">
        <div className="col-4 sticky-head">
          <p className="label kicker">{t.why.kicker}</p>
          <h2 id="why-title" className="h2 why-title">
            {t.why.title}
          </h2>
        </div>
        <ol className="col-8 ruled-list" data-observe>
          {ROW_KEYS.map((key, index) => (
            <li key={key} className="ruled-row" style={stagger(index)}>
              <span className="label ruled-index">
                {String(index + 1).padStart(2, "0")}
              </span>
              <div>
                <h3 className="h4">{t.why.rows[key].title}</h3>
                <p className="body ruled-body">{t.why.rows[key].body}</p>
              </div>
            </li>
          ))}
        </ol>
      </div>
    </section>
  );
}
