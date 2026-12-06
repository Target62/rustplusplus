import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';

export interface VirtualGridProps<T> {
  items: readonly T[];
  getKey: (item: T) => string;
  renderItem: (item: T) => ReactNode;
  minColumnWidth: number;
  /** Fixed height of everything below the 16:9 media area. */
  bodyHeight: number;
  gap?: number;
  overscanRows?: number;
  /** Called when the last rendered row is within `overscanRows` of the end. */
  onEndReached?: () => void;
  label: string;
}

/**
 * Row-virtualised responsive grid. Only rows in (and slightly around) the viewport are
 * mounted, so a 10 000-clip library costs the same as a 40-clip one. Scroll handling is
 * coalesced to one state update per animation frame; nothing runs while idle.
 */
export function VirtualGrid<T>({
  items,
  getKey,
  renderItem,
  minColumnWidth,
  bodyHeight,
  gap = 20,
  overscanRows = 2,
  onEndReached,
  label,
}: VirtualGridProps<T>) {
  const scroller = useRef<HTMLDivElement>(null);
  // jsdom has no layout: fall back to a typical viewport so tests still render rows.
  const [size, setSize] = useState({ width: 1180, height: 760 });
  const [scrollTop, setScrollTop] = useState(0);
  const frame = useRef(0);

  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(([entry]) => {
      if (!entry) return;
      const { width, height } = entry.contentRect;
      if (width > 0) setSize({ width, height });
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => () => cancelAnimationFrame(frame.current), []);

  const columns = Math.max(1, Math.floor((size.width + gap) / (minColumnWidth + gap)));
  const colWidth = (size.width - gap * (columns - 1)) / columns;
  const rowHeight = Math.round((colWidth * 9) / 16 + bodyHeight);
  const rowStride = rowHeight + gap;
  const rowCount = Math.ceil(items.length / columns);
  const first = Math.max(0, Math.floor(scrollTop / rowStride) - overscanRows);
  const last = Math.min(
    rowCount - 1,
    Math.ceil((scrollTop + size.height) / rowStride) + overscanRows,
  );

  useEffect(() => {
    if (onEndReached && rowCount > 0 && last >= rowCount - 1 - overscanRows) onEndReached();
  }, [last, rowCount, overscanRows, onEndReached]);

  const rows: ReactNode[] = [];
  for (let r = first; r <= last; r++) {
    const slice = items.slice(r * columns, r * columns + columns);
    rows.push(
      <div
        key={r}
        role="row"
        className="vgrid__row"
        style={{
          transform: `translateY(${r * rowStride}px)`,
          gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))`,
          gap: `${gap}px`,
          height: `${rowHeight}px`,
        }}
      >
        {slice.map((item) => (
          <div role="gridcell" key={getKey(item)} className="vgrid__cell">
            {renderItem(item)}
          </div>
        ))}
      </div>,
    );
  }

  return (
    <div
      ref={scroller}
      className="vgrid"
      role="grid"
      aria-label={label}
      aria-rowcount={rowCount}
      onScroll={(e) => {
        const top = e.currentTarget.scrollTop;
        cancelAnimationFrame(frame.current);
        frame.current = requestAnimationFrame(() => setScrollTop(top));
      }}
    >
      <div
        className="vgrid__spacer"
        style={{ height: `${Math.max(0, rowCount * rowStride - gap)}px` }}
      >
        {rows}
      </div>
    </div>
  );
}
