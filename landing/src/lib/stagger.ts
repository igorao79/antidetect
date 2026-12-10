import type { CSSProperties } from "react";

/** The `--i` custom property that staggers a reveal (index × --stagger). */
export const stagger = (index: number): CSSProperties =>
  ({ "--i": index }) as CSSProperties;
