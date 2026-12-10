import "./styles.css";
import { Footer } from "./components/Footer";
import { Header } from "./components/Header";
import { SiteProvider, useSite } from "./context";
import { useScrollReveal } from "./hooks/use-scroll-reveal";
import { HomePage } from "./pages/HomePage";
import { LegalPage } from "./pages/LegalPage";
import type { Route } from "./site";

function Page() {
  const { t, page } = useSite();
  useScrollReveal();

  if (page === "home") return <HomePage />;
  return <LegalPage doc={t[page]} />;
}

export function App({ route }: { route: Route }) {
  return (
    <SiteProvider route={route}>
      <SkipLink />
      <Header />
      <main id="main">
        <Page />
      </main>
      <Footer />
    </SiteProvider>
  );
}

function SkipLink() {
  const { t } = useSite();
  return (
    <a href="#main" className="btn btn-primary skip-link">
      {t.nav.skip}
    </a>
  );
}
