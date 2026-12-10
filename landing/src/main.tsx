import { StrictMode } from "react";
import { hydrateRoot } from "react-dom/client";
import { App } from "./App";
import { routeForPath } from "./site";

// Reveal-on-scroll styles hide content only once script runs, so the
// pre-rendered page stays readable without JavaScript.
document.documentElement.classList.add("js");

const root = document.getElementById("root");
if (!root) {
  throw new Error("The page has no #root element");
}

hydrateRoot(
  root,
  <StrictMode>
    <App route={routeForPath(window.location.pathname)} />
  </StrictMode>,
);
