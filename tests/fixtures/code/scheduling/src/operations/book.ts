// SPDX-License-Identifier: Apache-2.0
// The write half of the miniature scheduler: validate a booking, then write it.

import type { Appointment, HealthcareService, Schedule, Slot } from './types';
import type { SchedulingParameters } from './scheduling';
import { applyExistingSlots, intervalsExceedingCapacity, resolveAvailability } from './scheduling';

export interface BookOptions {
  appointment: Appointment;
  healthcareService: HealthcareService;
  schedules: Schedule[];
}

/**
 * Books a proposed appointment, or refuses it.
 *
 * Every proposed slot is re-derived from configuration and compared with what
 * the client sent, so a proposal and its validation cannot drift: a wrong
 * duration, an off-grid start, or a missing buffer slot fails here rather than
 * landing in the store. Booking is all-or-nothing, so the slots and the
 * appointment are written inside a single serializable transaction.
 */
export async function createProposedAppointments(options: BookOptions): Promise<Appointment> {
  const parameters = await resolveParameters(options.schedules);
  const slots = buildAppointmentSlots(options.appointment, parameters);
  assertAllBookable(slots, options.schedules, parameters);
  return writeTransaction(options.appointment, slots);
}

/**
 * Builds the slots a booking occupies: the visit itself plus the buffers held
 * either side of it.
 *
 * The buffers are written as slots of their own rather than folded into the
 * visit's span, because they are exclusive even when the visit is not: two
 * appointments may share a time when the schedule allows concurrent visits, but
 * they may never share the preparation time between them.
 */
export function buildAppointmentSlots(
  appointment: Appointment,
  parameters: SchedulingParameters
): Slot[] {
  const start = new Date(appointment.start);
  const slots: Slot[] = [
    { start, end: addMinutes(start, parameters.duration), status: 'busy' },
  ];
  if (parameters.bufferBefore > 0) {
    slots.push({
      start: addMinutes(start, -parameters.bufferBefore),
      end: start,
      status: 'busy-unavailable',
    });
  }
  const end = addMinutes(start, parameters.duration);
  if (parameters.bufferAfter > 0) {
    slots.push({ start: end, end: addMinutes(end, parameters.bufferAfter), status: 'busy-unavailable' });
  }
  return slots;
}
