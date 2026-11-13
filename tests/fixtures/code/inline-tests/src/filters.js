// SPDX-License-Identifier: Apache-2.0
// A JavaScript module whose tests sit in a `describe` block at the bottom of the
// same file, the way a lot of small front-end code is written.

/**
 * Decides whether a row survives the current filter: the query matches the
 * label, and the row's count is at or above the threshold.
 */
export function keepRow(row, query, threshold) {
  if (row.count < threshold) return false;
  if (!query) return true;
  return row.label.toLowerCase().includes(query.toLowerCase());
}

/**
 * Filters the rows in place and returns a new array, preserving the order the
 * caller gave so the table does not reorder between keystrokes.
 */
export function filterRows(rows, query, threshold) {
  return rows.filter((row) => keepRow(row, query, threshold));
}

describe('keepRow', () => {
  it('drops a row below the threshold', () => {
    expect(keepRow({ label: 'parse', count: 1 }, '', 2)).toBe(false);
  });

  it('matches the label case-insensitively', () => {
    expect(keepRow({ label: 'Parse', count: 5 }, 'par', 1)).toBe(true);
  });
});
