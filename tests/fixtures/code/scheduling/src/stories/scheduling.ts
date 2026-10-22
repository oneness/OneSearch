// SPDX-License-Identifier: Apache-2.0
//
// A storybook story for the scheduling screens. It is a fixture: nothing it
// declares ships, and every prop name repeats the domain's vocabulary. It is
// here because a real repository is full of files like this, and they must not
// outrank the code a question is actually about.

import type { StoryObj } from '@storybook/react';

export interface SchedulingStoryProps {
  /** Availability windows to render. */
  availability: { dayOfWeek: number; startTime: string; endTime: string }[];
  /** How long the visit runs, in minutes. */
  duration: number;
  /** Minutes held before the visit. */
  bufferBefore: number;
  /** Minutes held after the visit. */
  bufferAfter: number;
  /** How many visits may be held at the same time. */
  slotCapacity: number;
  /** Whether this schedule allows overbooking of a time. */
  overbooking: boolean;
}

const availability = [{ dayOfWeek: 1, startTime: '09:00', endTime: '17:00' }];

export const Default: StoryObj<SchedulingStoryProps> = {
  args: {
    availability,
    duration: 30,
    bufferBefore: 5,
    bufferAfter: 5,
    slotCapacity: 1,
    overbooking: false,
  },
};

export const Overbooked: StoryObj<SchedulingStoryProps> = {
  args: {
    availability,
    duration: 30,
    bufferBefore: 0,
    bufferAfter: 0,
    slotCapacity: 3,
    overbooking: true,
  },
};

/** The availability editor with nothing configured yet. */
export const EmptyAvailability: StoryObj<SchedulingStoryProps> = {
  args: { availability: [], duration: 15, bufferBefore: 0, bufferAfter: 0, slotCapacity: 1, overbooking: false },
};
