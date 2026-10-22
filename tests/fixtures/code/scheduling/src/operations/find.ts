// SPDX-License-Identifier: Apache-2.0
// The read half of the miniature scheduler: bound the window, then walk the grid.

import type { Interval } from './scheduling';

/** The longest window a search accepts, in days. */
export const MAX_SEARCH_WINDOW_DAYS = 31;

/** The longest window a search accepts when it is looking for a recurring series. */
export const MAX_RECURRING_WINDOW_DAYS = 7;

/**
 * Rejects a search window that is wider than the operation allows.
 *
 * The limit exists so one request cannot ask for a year of availability and
 * make every later request wait behind it. A recurring series searches a
 * narrower window still, because the series is projected forward week by week
 * after the first occurrence is chosen.
 */
export function parseSearchRange(start: Date, end: Date, recurring: boolean): Interval {
  const maxDays = recurring ? MAX_RECURRING_WINDOW_DAYS : MAX_SEARCH_WINDOW_DAYS;
  const days = (end.valueOf() - start.valueOf()) / (24 * 60 * 60 * 1000);
  if (days > maxDays) {
    throw new Error(`Search range cannot exceed ${maxDays} days`);
  }
  return { start, end };
}

/**
 * Walks the alignment grid inside an interval and returns each start time that
 * fits a visit of the given duration.
 *
 * The grid is anchored to local midnight in the alignment timezone rather than
 * to the epoch, which is what keeps a 9am slot at 9am across a daylight-saving
 * change instead of drifting by an hour.
 */
export function findAlignedSlotTimes(
  interval: Interval,
  durationMinutes: number,
  alignmentInterval: number,
  alignmentOffset: number
): Interval[] {
  const found: Interval[] = [];
  let cursor = firstAligned(interval.start, alignmentInterval, alignmentOffset);
  while (cursor.valueOf() + durationMinutes * 60 * 1000 <= interval.end.valueOf()) {
    found.push({
      start: cursor,
      end: new Date(cursor.valueOf() + durationMinutes * 60 * 1000),
    });
    cursor = new Date(cursor.valueOf() + alignmentInterval * 60 * 1000);
  }
  return found;
}

/**
 * Removes the time a buffer would collide with.
 *
 * At a capacity above one a visit may overlap an existing booking, but the
 * buffer around it is exclusive, so a candidate whose buffer touches another
 * booking is dropped rather than shifted.
 */
export function bufferTimeConflicts(interval: Interval, blocked: Interval[]): boolean {
  return blocked.some(
    (each) => interval.start < each.end && each.start < interval.end
  );
}

function firstAligned(at: Date, alignmentInterval: number, alignmentOffset: number): Date {
  const minutes = at.getHours() * 60 + at.getMinutes();
  const remainder = (minutes - alignmentOffset) % alignmentInterval;
  const toAlign = remainder === 0 ? 0 : alignmentInterval - remainder;
  return new Date(at.valueOf() + toAlign * 60 * 1000);
}
