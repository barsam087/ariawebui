import { useMemo } from 'react';
import type { Job, Queue } from '../types';
import { JobRow } from './JobRow';

export function ActiveTab({
  jobs,
  queues,
  queueNames,
}: {
  jobs: Job[];
  queues: Queue[];
  queueNames: Record<string, string>;
}) {
  const rows = useMemo(() => {
    const rank = (s: Job['status']) => (s === 'downloading' ? 0 : 1);
    const qpos = new Map(queues.map((q) => [q.id, q.position]));
    return [...jobs].sort(
      (a, b) =>
        rank(a.status) - rank(b.status) ||
        (qpos.get(a.queueId) ?? 0) - (qpos.get(b.queueId) ?? 0) ||
        a.position - b.position ||
        (a.startedAt ?? a.createdAt) - (b.startedAt ?? b.createdAt),
    );
  }, [jobs, queues]);

  if (rows.length === 0) {
    return (
      <div className="px-5 py-12 text-center">
        <p className="font-display text-lg font-bold text-ink">Nothing downloading right now</p>
        <p className="mx-auto mt-1.5 max-w-md text-sm leading-6 text-muted">
          Paste a link or magnet in the box above, or release a paused job. Active downloads show live
          speed, progress and ETA here.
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
