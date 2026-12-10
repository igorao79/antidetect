import {
  createContext,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { applyHead } from "./head";
import { MESSAGES, type Messages } from "./i18n";
import { pathFor, type Route, routeForPath } from "./site";

interface SiteValue extends Route {
  readonly t: Messages;
  /** Moves to another route in place: no page load, the URL and head follow. */
  readonly navigate: (next: Route) => void;
}

const SiteContext = createContext<SiteValue | null>(null);

interface SiteProviderProps {
  readonly initialRoute: Route;
  readonly children: ReactNode;
}

export function SiteProvider({ initialRoute, children }: SiteProviderProps) {
  const [route, setRoute] = useState<Route>(initialRoute);
  const isFirstRender = useRef(true);

  useEffect(() => {
    const handlePopState = () =>
      setRoute(routeForPath(window.location.pathname));
    window.addEventListener("popstate", handlePopState);
    return () => window.removeEventListener("popstate", handlePopState);
  }, []);

  useEffect(() => {
    if (isFirstRender.current) {
      isFirstRender.current = false;
      return;
    }
    applyHead(route);
  }, [route]);

  const navigate = useCallback(
    (next: Route) => {
      if (route.lang === next.lang && route.page === next.page) return;
      const isSamePage = route.page === next.page;
      const hash = isSamePage ? window.location.hash : "";
      window.history.pushState(
        null,
        "",
        `${pathFor(next.lang, next.page)}${hash}`,
      );
      if (!isSamePage) window.scrollTo({ top: 0, behavior: "instant" });
      setRoute(next);
    },
    [route],
  );

  const value = useMemo(
    () => ({ ...route, t: MESSAGES[route.lang], navigate }),
    [route, navigate],
  );

  return <SiteContext.Provider value={value}>{children}</SiteContext.Provider>;
}

export function useSite(): SiteValue {
  const value = useContext(SiteContext);
  if (!value) {
    throw new Error("useSite must be used inside SiteProvider");
  }
  return value;
}
