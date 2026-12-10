import { useSite } from "../context";
import { EnvironmentTable, PaneStack, RouteLine } from "./FeatureArt";
import { FeatureRow } from "./FeatureRow";

export function Features() {
  const { t } = useSite();
  const { isolation, proxy, environment } = t.features;

  return (
    <section
      id="features"
      className="section container features"
      aria-label={t.nav.features}
    >
      <FeatureRow
        kicker={isolation.kicker}
        title={isolation.title}
        body={isolation.body}
        art={<PaneStack />}
      />
      <FeatureRow
        kicker={proxy.kicker}
        title={proxy.title}
        body={proxy.body}
        art={<RouteLine />}
        isMirrored
      />
      <FeatureRow
        kicker={environment.kicker}
        title={environment.title}
        body={environment.body}
        art={<EnvironmentTable />}
      />
    </section>
  );
}
