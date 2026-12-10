import { StrictMode } from "react";
import { renderToString } from "react-dom/server";
import { App } from "./App";
import { headTags } from "./head";
import { pathFor, ROUTES, type Route } from "./site";

export interface RenderedPage {
  readonly path: string;
  readonly lang: string;
  readonly head: string;
  readonly html: string;
}

export function renderAll(): RenderedPage[] {
  return ROUTES.map((route: Route) => ({
    path: pathFor(route.lang, route.page),
    lang: route.lang,
    head: headTags(route),
    html: renderToString(
      <StrictMode>
        <App route={route} />
      </StrictMode>,
    ),
  }));
}
