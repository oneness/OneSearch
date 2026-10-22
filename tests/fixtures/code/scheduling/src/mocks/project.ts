// SPDX-License-Identifier: Apache-2.0
// Mock data for the scheduling tests: the domain's nouns in bulk.

import type { HealthcareService, Schedule } from '../operations/types';

export const TestPractitioner = {
  resourceType: 'Practitioner',
  id: 'practitioner-1',
  name: [{ given: ['Alice'], family: 'Smith' }],
};

export const TestSchedulingParameters = {
  url: 'https://example.test/SchedulingParameters',
  extension: [
    { url: 'duration', valueDuration: { value: 30, unit: 'min' } },
    { url: 'bufferBefore', valueDuration: { value: 5, unit: 'min' } },
    { url: 'bufferAfter', valueDuration: { value: 5, unit: 'min' } },
    { url: 'slotCapacity', valuePositiveInt: 1 },
    { url: 'alignmentInterval', valuePositiveInt: 60 },
    { url: 'alignmentOffset', valuePositiveInt: 0 },
  ],
  availability: [
    { dayOfWeek: 1, startTime: '09:00', endTime: '17:00' },
    { dayOfWeek: 2, startTime: '09:00', endTime: '17:00' },
  ],
};

export const TestService: HealthcareService = {
  resourceType: 'HealthcareService',
  id: 'service-1',
  name: 'Office Visit',
  extension: [TestSchedulingParameters],
};

export const TestSchedule: Schedule = {
  resourceType: 'Schedule',
  id: 'schedule-1',
  actor: [{ reference: 'Practitioner/practitioner-1' }],
  serviceType: [{ text: 'Office Visit' }],
};
