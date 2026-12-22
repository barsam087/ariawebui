import { useMemo } from 'react';
import type { Job, Queue } from '../types';
import { JobRow } from './JobRow';

export function HistoryTab({
  jobs,
  queues,
  queueNames,
}: {
  jobs: Job[];
  queues: Queue[];
  queueNames: Record<string, string>;
}) {
  const rows = useMemo(
    () =>
      [...jobs].sort(
        (a, b) =>
          (b.finishedAt ?? b.createdAt) - (a.finishedAt ?? a.createdAt) || b.createdAt - a.createdAt,
      ),
    [jobs],
  );

  if (rows.length === 0) {
    return (
      <div className="px-5 py-12 text-center">
        <p className="font-display text-lg font-bold text-ink">No history yet</p>
        <p className="mx-auto mt-1.5 max-w-md text-sm leading-6 text-muted">
          Completed, failed and canceled downloads land here. Failed jobs keep aria2's error text so you
          can see what went wrong and retry.
        </p>
      </div>
    );
  }

  return (
    <ul className="list-none p-0">
      {rows.map((job) => (
        <JobRow
          key={job.id}
          job={job}
          now={0}
          queues={queues}
          queueName={queueNames[job.queueId]}
        />
      ))}
    </ul>
  );
}
