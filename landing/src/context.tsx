import { createContext, type ReactNode, useContext } from "react";
import { MESSAGES, type Messages } from "./i18n";
import type { Route } from "./site";

interface SiteValue extends Route {
  readonly t: Messages;
}

const SiteContext = createContext<SiteValue | null>(null);

export function SiteProvider({
  route,
  children,
}: {
  route: Route;
  children: ReactNode;
}) {
  return (
    <SiteContext.Provider value={{ ...route, t: MESSAGES[route.lang] }}>
      {children}
    </SiteContext.Provider>
  );
}

export function useSite(): SiteValue {
  const value = useContext(SiteContext);
  if (!value) {
    throw new Error("useSite must be used inside SiteProvider");
  }
  return value;
}
