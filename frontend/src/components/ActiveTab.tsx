import { useMemo } from 'react';
import type { Job } from '../types';
import { JobRow } from './JobRow';

export function ActiveTab({ jobs }: { jobs: Job[] }) {
  const rows = useMemo(() => {
    const rank = (s: Job['status']) => (s === 'downloading' ? 0 : 1);
    return [...jobs].sort(
      (a, b) =>
        rank(a.status) - rank(b.status) ||
        a.position - b.position ||
        (a.startedAt ?? a.createdAt) - (b.startedAt ?? b.createdAt),
    );
  }, [jobs]);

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
        <JobRow key={job.id} job={job} now={0} />
      ))}
    </ul>
  );
}
