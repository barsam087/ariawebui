/** Sorting helpers for queued jobs (persisted through the queue reorder API). */

import { jobDisplayName } from './format';
import type { Job } from './types';

export type QueueSortField = 'name' | 'created' | 'size' | 'progress';
export type QueueSortDirection = 'asc' | 'desc';

export interface QueueSortOption {
  id: string;
  label: string;
  field: QueueSortField;
  direction: QueueSortDirection;
}

export const QUEUE_SORT_OPTIONS: QueueSortOption[] = [
  { id: 'name-asc', label: 'Name (A–Z)', field: 'name', direction: 'asc' },
  { id: 'name-desc', label: 'Name (Z–A)', field: 'name', direction: 'desc' },
  { id: 'created-asc', label: 'Oldest added first', field: 'created', direction: 'asc' },
  { id: 'created-desc', label: 'Newest added first', field: 'created', direction: 'desc' },
  { id: 'size-asc', label: 'Smallest first', field: 'size', direction: 'asc' },
  { id: 'size-desc', label: 'Largest first', field: 'size', direction: 'desc' },
  { id: 'progress-asc', label: 'Least progress first', field: 'progress', direction: 'asc' },
  { id: 'progress-desc', label: 'Most progress first', field: 'progress', direction: 'desc' },
];

function progressOf(job: Job): number {
  return job.totalLength > 0 ? job.completedLength / job.totalLength : 0;
}

function compareField(a: Job, b: Job, field: QueueSortField): number {
  switch (field) {
    case 'name':
      return jobDisplayName(a).localeCompare(jobDisplayName(b), undefined, {
        numeric: true,
        sensitivity: 'base',
      });
    case 'created':
      return a.createdAt - b.createdAt;
    case 'size':
      return a.totalLength - b.totalLength;
    case 'progress':
      return progressOf(a) - progressOf(b);
  }
}

/**
 * Return a sorted copy of the queue. Equal keys keep their existing queue order
 * so sorting is deterministic and doesn't jumble tied items.
 */
export function sortQueueJobs(
  jobs: Job[],
  field: QueueSortField,
  direction: QueueSortDirection,
): Job[] {
  const factor = direction === 'asc' ? 1 : -1;
  return [...jobs].sort((a, b) => {
    const primary = compareField(a, b, field);
    if (primary !== 0) return primary * factor;
    return (
      a.position - b.position ||
      a.createdAt - b.createdAt ||
      a.id.localeCompare(b.id)
    );
  });
}
