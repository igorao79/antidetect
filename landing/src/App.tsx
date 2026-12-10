import "./styles/index.css";
import { Footer } from "./components/Footer";
import { Header } from "./components/Header";
import { SiteProvider, useSite } from "./context";
import { HomePage } from "./pages/HomePage";
import { LegalPage } from "./pages/LegalPage";
import type { Route } from "./site";

function Page() {
  const { t, page } = useSite();

  if (page === "home") return <HomePage />;
  return <LegalPage doc={t[page]} />;
}

function SkipLink() {
  const { t } = useSite();
  return (
    <a href="#main" className="skip-link">
      {t.nav.skip}
    </a>
  );
}

export function App({ route }: { route: Route }) {
  return (
    <SiteProvider initialRoute={route}>
      <SkipLink />
      <Header />
      <main id="main">
        <Page />
      </main>
      <Footer />
    </SiteProvider>
  );
}
