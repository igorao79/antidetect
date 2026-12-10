import { useEffect } from "react";

const REVEAL_SELECTOR =
  ".reveal-fade, .reveal-clip, .reveal-scale, .reveal-rise";
const REVEAL_THRESHOLD = 0.15;

/** Adds `is-visible` to each reveal element the first time it scrolls into view. */
export function useScrollReveal(): void {
  useEffect(() => {
    const elements = document.querySelectorAll(REVEAL_SELECTOR);
    if (!("IntersectionObserver" in window)) {
      for (const element of elements) element.classList.add("is-visible");
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (!entry.isIntersecting) continue;
          entry.target.classList.add("is-visible");
          observer.unobserve(entry.target);
        }
      },
      { threshold: REVEAL_THRESHOLD },
    );
    for (const element of elements) observer.observe(element);
    return () => observer.disconnect();
  }, []);
}
