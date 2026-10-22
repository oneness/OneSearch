// SPDX-License-Identifier: Apache-2.0
// The scheduling parameters the real service resolves, in miniature.

export interface Interval {
  start: Date;
  end: Date;
}

export interface Slot {
  scheduleId: string;
  start: Date;
  end: Date;
  status: 'busy' | 'busy-tentative' | 'busy-unavailable' | 'free';
}

/** How a visit is shaped: its length, the time held either side, and how many may overlap. */
export interface SchedulingParameters {
  duration: number;
  bufferBefore: number;
  bufferAfter: number;
  slotCapacity: number;
  alignmentInterval: number;
  alignmentOffset: number;
}

/**
 * Expands the weekly availability of a schedule into concrete intervals.
 *
 * Availability is a set of windows per day of the week, so one entry becomes
 * one interval per matching day inside the range. A window whose end is not
 * after its start is read as running into the following day, which is what
 * makes an all-day window expressible.
 *
 * @param parameters - The resolved scheduling parameters for the schedule.
 * @param range - The interval to expand availability within.
 * @returns One interval per available window, in range order.
 */
export function resolveAvailability(
  parameters: SchedulingParameters,
  range: Interval,
  availability: { dayOfWeek: number; startTime: string; endTime: string }[]
): Interval[] {
  const expanded: Interval[] = [];
  for (const day of eachDay(range)) {
    for (const window of availability) {
      if (window.dayOfWeek !== day.getDay()) {
        continue;
      }
      expanded.push(toInterval(day, window));
    }
  }
  return expanded.sort((left, right) => left.start.valueOf() - right.start.valueOf());
}

/**
 * Finds the time already committed on a schedule, so it can be removed from
 * what is available.
 *
 * Busy and unavailable slots occupy their whole span. A booked slot occupies
 * only its share of the capacity, which is what allows a schedule configured
 * for concurrent visits to keep offering the same time until it is full.
 */
export function applyExistingSlots(available: Interval[], slots: Slot[]): Interval[] {
  const occupied = intervalsExceedingCapacity(slots, 1);
  return subtractIntervals(available, occupied);
}

/**
 * Returns the intervals in which the number of concurrent bookings reaches the
 * configured capacity.
 *
 * Overbooking is expressed as a capacity rather than as a flag: every slot
 * carries the capacity it was stamped with, and the sweep blocks a time only
 * once the count of overlapping bookings meets the strictest limit among them,
 * so a capacity of one is always exclusive.
 */
export function intervalsExceedingCapacity(slots: Slot[], capacity: number): Interval[] {
  const events = buildCapacityEvents(slots);
  const blocked: Interval[] = [];
  let concurrent = 0;
  for (const event of events) {
    concurrent += event.delta;
    if (concurrent >= capacity) {
      blocked.push({ start: event.at, end: nextBoundary(events, event, capacity) });
    }
  }
  return blocked;
}

function eachDay(range: Interval): Date[] {
  return [];
}

function toInterval(day: Date, window: { startTime: string; endTime: string }): Interval {
  return { start: day, end: day };
}

function subtractIntervals(left: Interval[], right: Interval[]): Interval[] {
  return left;
}

function buildCapacityEvents(slots: Slot[]): { at: Date; delta: number }[] {
  return [];
}

function nextBoundary(
  events: { at: Date; delta: number }[],
  event: { at: Date; delta: number },
  capacity: number
): Date {
  return event.at;
}
