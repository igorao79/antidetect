import { useVirtualizer } from "@tanstack/react-virtual";
import { type ReactNode, useRef } from "react";
import { cn } from "@/lib/utils";

const OVERSCAN = 12;

/** A long list of rows of any height; only those on screen are drawn. */
export function VirtualRows<T extends { row: number }>({
  rows,
  estimate,
  label,
  header,
  children,
  className,
}: {
  rows: T[];
  estimate: number;
  label: string;
  /** Stays above the rows; a `role="row"` of its own. */
  header?: ReactNode;
  children: (row: T) => ReactNode;
  className?: string;
}) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => estimate,
    getItemKey: (index) => rows[index].row,
    overscan: OVERSCAN,
  });
  const headerRows = header ? 1 : 0;

  return (
    <div
      ref={scrollRef}
      role="table"
      aria-label={label}
      aria-rowcount={rows.length + headerRows}
      // biome-ignore lint/a11y/noNoninteractiveTabindex: a scrolled area the keyboard has to reach
      tabIndex={0}
      className={cn(
        "min-h-0 overflow-y-auto rounded-lg border outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
        className,
      )}
    >
      {header}
      <div
        role="rowgroup"
        className="relative"
        style={{ height: virtualizer.getTotalSize() }}
      >
        {virtualizer.getVirtualItems().map((item) => (
          // biome-ignore lint/a11y/useFocusableInteractive: a table to read, not a grid to operate
          <div
            key={item.key}
            ref={virtualizer.measureElement}
            role="row"
            data-index={item.index}
            data-row={rows[item.index].row}
            aria-rowindex={item.index + 1 + headerRows}
            className="absolute inset-x-0 top-0"
            style={{ transform: `translateY(${item.start}px)` }}
          >
            {children(rows[item.index])}
          </div>
        ))}
      </div>
    </div>
  );
}
