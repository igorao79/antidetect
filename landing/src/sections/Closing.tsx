import { StoreBadge } from "../components/StoreBadge";
import { WatchingOwl } from "../components/WatchingOwl";
import { useSite } from "../context";

export function Closing() {
  const { t } = useSite();

  return (
    <section className="section container" aria-labelledby="closing-title">
      <div className="closing" data-reveal="rise">
        <WatchingOwl id="closing-owl" className="closing-owl" />
        <div>
          <h2 id="closing-title" className="h2 closing-title">
            {t.closing.title}
          </h2>
          <p className="body">{t.closing.body}</p>
          <StoreBadge />
        </div>
      </div>
    </section>
  );
}
