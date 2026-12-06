/** Returns a copy of `ids` with the element at `from` moved to index `to` (both clamped). */
export function moveItem<T>(ids: readonly T[], from: number, to: number): T[] {
  const out = [...ids];
  if (from < 0 || from >= out.length) return out;
  const target = Math.max(0, Math.min(out.length - 1, to));
  const [moved] = out.splice(from, 1);
  if (moved !== undefined) out.splice(target, 0, moved);
  return out;
}
