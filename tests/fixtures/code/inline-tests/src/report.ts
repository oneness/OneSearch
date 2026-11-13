// SPDX-License-Identifier: Apache-2.0
// The rendering half of a small report tool, with its tests inline: the shape
// this corpus exists for. `describe` is a call expression, not a declaration,
// so a chunker that cuts on declarations has nothing to mark here.

export interface SummaryRow {
  label: string;
  count: number;
  totalMs: number;
}

const WIDTH = 12;

/**
 * Formats one summary row for the terminal table: the label padded to the
 * column width, then the count and the elapsed time, right-aligned.
 */
export function formatSummary(row: SummaryRow): string {
  const label = row.label.padEnd(WIDTH, ' ');
  const count = String(row.count).padStart(6, ' ');
  const elapsed = `${(row.totalMs / 1000).toFixed(1)}s`;
  return `${label}${count}  ${elapsed}`;
}

/**
 * Collapses rows that share a label, summing their counts and durations, and
 * returns them ordered by descending count so the busiest rows come first.
 */
export function collapseRows(rows: SummaryRow[]): SummaryRow[] {
  const merged = new Map<string, SummaryRow>();
  for (const row of rows) {
    const seen = merged.get(row.label);
    if (seen) {
      seen.count += row.count;
      seen.totalMs += row.totalMs;
    } else {
      merged.set(row.label, { ...row });
    }
  }
  return [...merged.values()].sort((a, b) => b.count - a.count);
}

describe('formatSummary', () => {
  it('pads the label to the column width', () => {
    const line = formatSummary({ label: 'parse', count: 2, totalMs: 1500 });
    expect(line).toBe('parse          2  1.5s');
  });

  it('formats the elapsed time in seconds', () => {
    const line = formatSummary({ label: 'write', count: 1, totalMs: 250 });
    expect(line).toContain('0.3s');
  });
});

describe('collapseRows', () => {
  it('sums the counts of rows that share a label', () => {
    const rows = collapseRows([
      { label: 'parse', count: 1, totalMs: 100 },
      { label: 'parse', count: 2, totalMs: 200 },
    ]);
    expect(rows).toHaveLength(1);
    expect(rows[0].count).toBe(3);
  });
});
