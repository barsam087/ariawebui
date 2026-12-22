import { useEffect, useMemo, useState } from 'react';
import { ApiError, api } from '../api';
import { serverNow } from '../format';
import { useApp } from '../store';
import type { Job, Queue } from '../types';
import { JobRow } from './JobRow';
import { useToast } from './Toasts';

/** Ticks once a second, but only while a scheduled job is actually visible. */
function useNow(active: boolean): number {
  const [now, setNow] = useState(() => serverNow());
  useEffect(() => {
    if (!active) return;
    setNow(serverNow());
    const timer = window.setInterval(() => setNow(serverNow()), 1000);
    return () => window.clearInterval(timer);
  }, [active]);
  return now;
}

export function QueueTab({
  queued,
  scheduled,
  queues,
  queueNames,
  selectedQueueId,
}: {
  queued: Job[];
  scheduled: Job[];
  queues: Queue[];
  queueNames: Record<string, string>;
  selectedQueueId: string;
}) {
  const { refresh } = useApp();
  const push = useToast();
  const [reordering, setReordering] = useState(false);
  const now = useNow(scheduled.length > 0);

  const queueOrder = useMemo(() => new Map(queues.map((q) => [q.id, q.position])), [queues]);
  const queue = useMemo(
    () =>
      [...queued].sort(
        (a, b) =>
          (queueOrder.get(a.queueId) ?? 0) - (queueOrder.get(b.queueId) ?? 0) ||
          a.position - b.position ||
          a.createdAt - b.createdAt,
      ),
    [queued, queueOrder],
  );
  const upcoming = useMemo(
    () =>
      [...scheduled].sort(
        (a, b) => (a.scheduledAt ?? 0) - (b.scheduledAt ?? 0) || a.createdAt - b.createdAt,
      ),
    [scheduled],
  );

  const canReorder = selectedQueueId !== 'all';

  const move = async (index: number, delta: number) => {
    const target = index + delta;
    if (reordering || !canReorder || target < 0 || target >= queue.length) return;
    const ids = queue.map((j) => j.id);
    const moved = ids[index];
    ids[index] = ids[target];
    ids[target] = moved;
    setReordering(true);
    try {
      await api.reorderQueueJobs(selectedQueueId, ids);
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`Reorder failed: ${message}`, 'error');
      void refresh();
    } finally {
      setReordering(false);
    }
  };

  if (queue.length === 0 && upcoming.length === 0) {
    return (
      <div className="px-5 py-12 text-center">
        <p className="font-display text-lg font-bold text-ink">The queue is empty</p>
        <p className="mx-auto mt-1.5 max-w-md text-sm leading-6 text-muted">
          Queued jobs wait here for a free download slot. Scheduled jobs count down to their start time
          and move to the queue when due.
        </p>
      </div>
    );
  }

  return (
    <div>
      <section>
        <header className="flex items-baseline justify-between gap-3 border-b border-line-strong bg-paper px-4 py-2 sm:px-5">
          <h3 className="font-display text-sm font-bold tracking-wide text-ink uppercase">Queued</h3>
          <span className="font-mono text-xs text-muted tabular-nums">
            {queue.length} waiting
            {!canReorder && queue.length > 1 ? ' · pick a queue above to reorder' : ''}
          </span>
        </header>
        {queue.length === 0 ? (
          <p className="border-b border-line px-5 py-5 text-sm text-muted">
            No jobs waiting for a slot.
          </p>
        ) : (
          <ul className="list-none p-0" aria-busy={reordering}>
            {queue.map((job, index) => (
              <JobRow
                key={job.id}
                job={job}
                now={0}
                queues={queues}
                queueName={queueNames[job.queueId]}
                canMoveUp={canReorder && index > 0 && !reordering}
                canMoveDown={canReorder && index < queue.length - 1 && !reordering}
                onMoveUp={canReorder ? () => void move(index, -1) : undefined}
                onMoveDown={canReorder ? () => void move(index, 1) : undefined}
              />
            ))}
          </ul>
        )}
      </section>

      <section>
        <header className="flex items-baseline justify-between gap-3 border-b border-line-strong bg-paper px-4 py-2 sm:px-5">
          <h3 className="font-display text-sm font-bold tracking-wide text-ink uppercase">Scheduled</h3>
          <span className="font-mono text-xs text-muted tabular-nums">{upcoming.length} upcoming</span>
        </header>
        {upcoming.length === 0 ? (
          <p className="px-5 py-5 text-sm text-muted">Nothing scheduled.</p>
        ) : (
          <ul className="list-none p-0">
            {upcoming.map((job) => (
              <JobRow
                key={job.id}
                job={job}
                now={now}
                queues={queues}
                queueName={queueNames[job.queueId]}
              />
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
