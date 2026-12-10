import { useEffect } from "react";

const WATCHED_SELECTOR = "[data-reveal], [data-observe]";
const REVEAL_THRESHOLD = 0.15;

const hasLoops = (element: Element): boolean =>
  element.querySelector("[data-loop]") !== null;

function handleEntry(
  entry: IntersectionObserverEntry,
  observer: IntersectionObserver,
): void {
  const element = entry.target as HTMLElement;
  if (entry.isIntersecting) {
    element.dataset.shown = "";
    delete element.dataset.offscreen;
    if (!hasLoops(element)) observer.unobserve(element);
    return;
  }
  if ("shown" in element.dataset) element.dataset.offscreen = "";
}

/**
 * Marks each `data-reveal` / `data-observe` element with `data-shown` the
 * first time it scrolls into view, and keeps elements with looping animations
 * marked `data-offscreen` while they are out of view, so the loops pause.
 * React never renders these attributes, so a re-render (a language switch)
 * does not take them away.
 */
export function useScrollReveal(): void {
  useEffect(() => {
    const elements = document.querySelectorAll<HTMLElement>(WATCHED_SELECTOR);
    if (!("IntersectionObserver" in window)) {
      for (const element of elements) element.dataset.shown = "";
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) handleEntry(entry, observer);
      },
      { threshold: REVEAL_THRESHOLD },
    );
    for (const element of elements) {
      if ("shown" in element.dataset && !hasLoops(element)) continue;
      observer.observe(element);
    }
    return () => observer.disconnect();
  }, []);
}
