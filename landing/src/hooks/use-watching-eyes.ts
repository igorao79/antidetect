import { type RefObject, useEffect } from "react";

/** How far a pupil may travel from the centre of its eye, in SVG units. */
const MAX_TRAVEL = 15;
/** Pointer distance, in CSS px, at which the pupils reach MAX_TRAVEL. */
const FULL_TRAVEL_DISTANCE = 320;

/**
 * Moves every `[data-pupil]` inside the SVG towards the pointer. Does nothing
 * under reduced motion; one update per animation frame.
 */
export function useWatchingEyes(svgRef: RefObject<SVGSVGElement | null>): void {
  useEffect(() => {
    const svg = svgRef.current;
    if (!svg) return;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;

    const pupils = svg.querySelectorAll<SVGGElement>("[data-pupil]");
    let frame = 0;
    let pointer: { x: number; y: number } | null = null;

    const update = () => {
      frame = 0;
      if (!pointer) return;
      const box = svg.getBoundingClientRect();
      const dx = pointer.x - (box.left + box.width / 2);
      const dy = pointer.y - (box.top + box.height / 2);
      const reach =
        Math.min(Math.hypot(dx, dy) / FULL_TRAVEL_DISTANCE, 1) * MAX_TRAVEL;
      const angle = Math.atan2(dy, dx);
      const transform = `translate(${(Math.cos(angle) * reach).toFixed(2)}px, ${(Math.sin(angle) * reach).toFixed(2)}px)`;
      for (const pupil of pupils) pupil.style.transform = transform;
    };

    const handlePointer = (event: PointerEvent) => {
      pointer = { x: event.clientX, y: event.clientY };
      if (!frame) frame = window.requestAnimationFrame(update);
    };

    window.addEventListener("pointermove", handlePointer, { passive: true });
    window.addEventListener("pointerdown", handlePointer, { passive: true });
    return () => {
      window.removeEventListener("pointermove", handlePointer);
      window.removeEventListener("pointerdown", handlePointer);
      if (frame) window.cancelAnimationFrame(frame);
    };
  }, [svgRef]);
}
