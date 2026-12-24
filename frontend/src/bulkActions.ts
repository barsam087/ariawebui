import type { Job, Status } from './types';

export type BulkStartAction = 'resume' | 'start-now' | 'retry';
export type BulkStopAction = 'pause' | 'cancel';

/** The single-job action that "Start" should use for a selected job, if any. */
export function bulkStartAction(status: Status): BulkStartAction | null {
  switch (status) {
    case 'paused':
      return 'resume';
    case 'queued':
    case 'scheduled':
      return 'start-now';
    case 'failed':
    case 'canceled':
      return 'retry';
    default:
      return null;
  }
}

/** The single-job action that "Stop" should use for a selected job, if any. */
export function bulkStopAction(status: Status): BulkStopAction | null {
  switch (status) {
    case 'downloading':
      return 'pause';
    case 'queued':
    case 'scheduled':
      return 'cancel';
    default:
      return null;
  }
}

export interface BulkPlan<T extends string> {
  job: Job;
  action: T;
}

export function planBulkStart(jobs: Job[]): BulkPlan<BulkStartAction>[] {
  const plan: BulkPlan<BulkStartAction>[] = [];
  for (const job of jobs) {
    const action = bulkStartAction(job.status);
    if (action) plan.push({ job, action });
  }
  return plan;
}

export function planBulkStop(jobs: Job[]): BulkPlan<BulkStopAction>[] {
  const plan: BulkPlan<BulkStopAction>[] = [];
  for (const job of jobs) {
    const action = bulkStopAction(job.status);
    if (action) plan.push({ job, action });
  }
  return plan;
}

/**
 * Run `worker` over every item with a bounded number of in-flight calls.
 * Results keep the input order, so callers can map settled outcomes back to items.
 */
export async function mapWithConcurrency<T, R>(
  items: readonly T[],
  limit: number,
  worker: (item: T, index: number) => Promise<R>,
): Promise<PromiseSettledResult<R>[]> {
  if (items.length === 0) return [];
  const results = new Array<PromiseSettledResult<R>>(items.length);
  let next = 0;
  const runWorker = async () => {
    while (next < items.length) {
      const index = next++;
      try {
        results[index] = { status: 'fulfilled', value: await worker(items[index], index) };
      } catch (reason) {
        results[index] = { status: 'rejected', reason };
      }
    }
  };
  const workers = Math.max(1, Math.min(Math.floor(limit) || 1, items.length));
  await Promise.all(Array.from({ length: workers }, () => runWorker()));
  return results;
}
