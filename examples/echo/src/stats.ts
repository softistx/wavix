export function median(values: number[]): number | undefined {
  if (values.length === 0) return undefined;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = sorted.length >> 1;
  const middle = sorted[mid] ?? 0;
  return sorted.length % 2 ? middle : ((sorted[mid - 1] ?? 0) + middle) / 2;
}
