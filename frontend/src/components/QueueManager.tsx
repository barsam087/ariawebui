import { useEffect, useMemo, useState, type FormEvent } from 'react';
import { X } from 'lucide-react';
import { ApiError, api } from '../api';
import { formatWindow, minutesToTime, timeToMinutes, toLocalString } from '../format';
import { useApp } from '../store';
import type { Queue, QueueScheduleInput } from '../types';
import {
  ScheduleFields,
  TimezoneDatalist,
  defaultScheduleDraft,
  type ScheduleDraft,
} from './ScheduleFields';
import { useToast } from './Toasts';

/** One setTimeout per queue at its nextChangeAt, then refetch the snapshot (no interval). */
function useBoundaryRefresh(nextChangeAt: number | null, refresh: () => Promise<void>) {
  useEffect(() => {
    if (nextChangeAt === null) return;
    const delay = Math.max(0, nextChangeAt * 1000 - Date.now()) + 300;
    const timer = window.setTimeout(() => {
      void refresh();
    }, Math.min(delay, 2147483000));
    return () => window.clearTimeout(timer);
  }, [nextChangeAt, refresh]);
}

interface SchedulePayloadResult {
  schedule?: QueueScheduleInput;
  error?: string;
}

function scheduleFromDraft(draft: ScheduleDraft): SchedulePayloadResult {
  const startMinute = timeToMinutes(draft.start);
  const endMinute = timeToMinutes(draft.end);
  if (startMinute === null || endMinute === null) {
    return { error: 'Use HH:MM times (00:00–24:00, e.g. 22:00 and 02:00).' };
  }
  if (startMinute === endMinute) {
    return { error: 'Start and end time must differ.' };
  }
  if (draft.days.length === 0) {
    return { error: 'Pick at least one day.' };
  }
  const tz = draft.timezone.trim() || 'UTC';
  return {
    schedule: {
      startMinute,
      endMinute,
      days: [...draft.days].sort((a, b) => a - b),
      timezone: tz,
    },
  };
}

function draftFromQueue(q: Queue): ScheduleDraft {
  if (!q.schedule) return defaultScheduleDraft();
  return {
    start: minutesToTime(q.schedule.startMinute),
    end: minutesToTime(q.schedule.endMinute),
    days: [...q.schedule.days],
    timezone: q.schedule.timezone,
  };
}

function QueueItem({ queue, allQueues, index, count }: { queue: Queue; allQueues: Queue[]; index: number; count: number }) {
  const { refresh } = useApp();
  const push = useToast();
  useBoundaryRefresh(queue.nextChangeAt, refresh);

  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(queue.name);
  const [capMode, setCapMode] = useState<'inherit' | 'custom'>(queue.maxConcurrent === null ? 'inherit' : 'custom');
  const [cap, setCap] = useState(queue.maxConcurrent === null ? '' : String(queue.maxConcurrent));
  const [withSchedule, setWithSchedule] = useState(queue.schedule !== null);
  const [schedule, setSchedule] = useState<ScheduleDraft>(() => draftFromQueue(queue));
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [moveTo, setMoveTo] = useState('');
  const [pending, setPending] = useState<string | null>(null);

  useEffect(() => {
    if (editing) return;
    setName(queue.name);
    setCapMode(queue.maxConcurrent === null ? 'inherit' : 'custom');
    setCap(queue.maxConcurrent === null ? '' : String(queue.maxConcurrent));
    setWithSchedule(queue.schedule !== null);
    setSchedule(draftFromQueue(queue));
  }, [queue, editing]);

  const hasJobs = queue.stats.active + queue.stats.waiting + queue.stats.stopped > 0;
  const otherQueues = allQueues.filter((q) => q.id !== queue.id);

  const run = async (key: string, label: string, fn: () => Promise<unknown>): Promise<boolean> => {
    if (pending) return false;
    setPending(key);
    try {
      await fn();
      return true;
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`${label}: ${message}`, 'error');
      if (!(err instanceof ApiError && err.status === 401)) void refresh();
      return false;
    } finally {
      setPending(null);
    }
  };

  const save = async () => {
    const trimmed = name.trim();
    if (!trimmed) {
      push('Queue name must not be empty.', 'error');
      return;
    }
    let maxConcurrent: number | null = null;
    if (capMode === 'custom') {
      const n = Number(cap);
      if (!Number.isSafeInteger(n) || n < 1 || n > 64) {
        push('Per-queue cap must be a whole number from 1 to 64.', 'error');
        return;
      }
      maxConcurrent = n;
    }
    let schedulePayload: QueueScheduleInput | null = null;
    if (withSchedule) {
      const built = scheduleFromDraft(schedule);
      if (built.error || !built.schedule) {
        push(built.error ?? 'Invalid schedule.', 'error');
        return;
      }
      schedulePayload = built.schedule;
    }
    const ok = await run('save', 'Save queue failed', () =>
      api.patchQueue(queue.id, { name: trimmed, maxConcurrent, schedule: schedulePayload }),
    );
    if (ok) {
      push('Queue updated.', 'success');
      setEditing(false);
    }
  };

  const move = (delta: number) => {
    const target = index + delta;
    if (target < 0 || target >= count) return;
    const ids = allQueues.map((q) => q.id);
    const [id] = ids.splice(index, 1);
    ids.splice(target, 0, id);
    void run('move', 'Reorder queues failed', () => api.reorderQueues(ids));
  };

  const togglePause = () => {
    void run('pause', queue.paused ? 'Start queue failed' : 'Stop queue failed', () =>
      queue.paused ? api.resumeQueueById(queue.id) : api.pauseQueueById(queue.id),
    );
  };

  const remove = async () => {
    if (hasJobs && !moveTo) {
      push('Choose a queue to move the remaining jobs to.', 'error');
      return;
    }
    const ok = await run('delete', 'Delete queue failed', () =>
      api.deleteQueue(queue.id, hasJobs ? moveTo : undefined),
    );
    if (ok) {
      push(hasJobs ? 'Queue deleted; jobs moved.' : 'Queue deleted.', 'success');
    }
  };

  const isDefault = queue.id === 'default';

  return (
    <li className="border-b border-line px-4 py-3.5 last:border-b-0 sm:px-5">
      <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-display text-[15px] font-bold text-ink">{queue.name}</span>
            {isDefault && (
              <span className="badge border-line-strong bg-paper text-muted">default</span>
            )}
            {queue.paused ? (
              <span className="badge border-signal/40 bg-signal/10 text-signal">stopped</span>
            ) : queue.openNow ? (
              <span className="badge border-go/35 bg-go/10 text-go">running</span>
            ) : (
              <span className="badge border-line-strong bg-mist text-muted">closed</span>
            )}
          </div>
          <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-0.5 font-mono text-xs text-muted tabular-nums">
            <span>{queue.stats.active} active</span>
            <span>{queue.stats.waiting} waiting</span>
            <span>{queue.stats.stopped} finished</span>
            <span className="font-sans">
              cap: {queue.maxConcurrent === null ? 'global' : queue.maxConcurrent}
            </span>
          </div>
          <p className="mt-1 text-xs leading-5 text-muted">
            {queue.schedule
              ? `Window: ${formatWindow(
                  queue.schedule.startMinute,
                  queue.schedule.endMinute,
                  queue.schedule.days,
                  queue.schedule.timezone,
                )}`
              : 'Always open (no window)'}
            {queue.nextChangeAt !== null && (
              <>
                {' · '}next change {toLocalString(queue.nextChangeAt, queue.schedule?.timezone)}
              </>
            )}
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <span className="inline-flex overflow-hidden rounded-[3px] border border-line-strong">
            <button
              type="button"
              aria-label="Move queue earlier"
              title="Earlier in dispatch order"
              className="cursor-pointer px-2 py-1 text-xs text-ink hover:bg-mist disabled:cursor-not-allowed disabled:opacity-35 disabled:hover:bg-transparent"
              disabled={index === 0 || pending !== null}
              onClick={() => move(-1)}
            >
              ↑
            </button>
            <button
              type="button"
              aria-label="Move queue later"
              title="Later in dispatch order"
              className="cursor-pointer border-l border-line-strong px-2 py-1 text-xs text-ink hover:bg-mist disabled:cursor-not-allowed disabled:opacity-35 disabled:hover:bg-transparent"
              disabled={index === count - 1 || pending !== null}
              onClick={() => move(1)}
            >
              ↓
            </button>
          </span>
          <button type="button" className="btn btn-sm" disabled={pending !== null} onClick={togglePause}>
            {queue.paused ? 'Start' : 'Stop'}
          </button>
          <button
            type="button"
            className={`btn btn-sm ${editing ? 'border-ink bg-mist' : ''}`}
            disabled={pending !== null}
            onClick={() => {
              setEditing((v) => !v);
              setConfirmDelete(false);
            }}
          >
            {editing ? 'Close' : 'Edit'}
          </button>
          <button
            type="button"
            className="btn btn-sm btn-danger"
            disabled={pending !== null || isDefault}
            title={isDefault ? 'The default queue cannot be deleted' : undefined}
            onClick={() => {
              setConfirmDelete((v) => !v);
              setEditing(false);
            }}
          >
            Delete
          </button>
        </div>
      </div>

      {editing && (
        <div className="mt-3 rounded-[3px] border border-line-strong bg-paper px-3.5 py-3">
          <div className="grid gap-3">
            <div className="grid gap-x-4 gap-y-3 sm:grid-cols-[minmax(0,1fr)_11rem]">
              <div>
                <label className="label" htmlFor={`q-name-${queue.id}`}>
                  Name
                </label>
                <input
                  id={`q-name-${queue.id}`}
                  type="text"
                  className="field"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  disabled={pending !== null}
                  maxLength={64}
                />
              </div>
              <div>
                <label className="label" htmlFor={`q-cap-${queue.id}`}>
                  Concurrent limit
                </label>
                <div className="flex gap-2">
                  <select
                    className="field text-[13px]"
                    aria-label="Cap mode"
                    value={capMode}
                    onChange={(e) => setCapMode(e.target.value as 'inherit' | 'custom')}
                    disabled={pending !== null}
                  >
                    <option value="inherit">Use global</option>
                    <option value="custom">Custom</option>
                  </select>
                  {capMode === 'custom' && (
                    <input
                      id={`q-cap-${queue.id}`}
                      type="number"
                      min={1}
                      max={64}
                      step={1}
                      className="field w-20 font-mono"
                      value={cap}
                      onChange={(e) => setCap(e.target.value)}
                      disabled={pending !== null}
                    />
                  )}
                </div>
              </div>
            </div>

            <div className="rounded-[3px] border border-line bg-sheet px-3 py-2.5">
              <label className="flex cursor-pointer items-center gap-2 text-[13px] font-semibold text-ink">
                <input
                  type="checkbox"
                  className="accent-cobalt"
                  checked={withSchedule}
                  onChange={(e) => {
                    setWithSchedule(e.target.checked);
                    if (e.target.checked && !schedule) setSchedule(defaultScheduleDraft());
                  }}
                  disabled={pending !== null}
                />
                Limit starts to a recurring time window
              </label>
              {withSchedule && (
                <div className="mt-2.5">
                  <ScheduleFields
                    idPrefix={`q-sched-${queue.id}`}
                    value={schedule}
                    onChange={setSchedule}
                    disabled={pending !== null}
                  />
                </div>
              )}
            </div>

            <div className="flex items-center gap-1.5">
              <button type="button" className="btn btn-primary" disabled={pending !== null} onClick={() => void save()}>
                {pending === 'save' ? 'Saving…' : 'Save'}
              </button>
              <button type="button" className="btn btn-ghost" disabled={pending !== null} onClick={() => setEditing(false)}>
                Cancel
              </button>
            </div>
          </div>
        </div>
      )}

      {confirmDelete && !isDefault && (
        <div className="mt-3 space-y-2 rounded-[3px] border border-berry/30 bg-berry/5 px-3.5 py-3 text-[13px]">
          <p className="font-semibold text-ink">
            Delete “{queue.name}”?
            {hasJobs
              ? ` It still has ${hasJobs ? queue.stats.active + queue.stats.waiting + queue.stats.stopped : 0} job(s); choose where they should go.`
              : ' The queue is empty.'}
          </p>
          {hasJobs && (
            <div className="flex flex-wrap items-end gap-2">
              <div>
                <label className="label" htmlFor={`q-moveto-${queue.id}`}>
                  Move jobs to
                </label>
                <select
                  id={`q-moveto-${queue.id}`}
                  className="field text-[13px]"
                  value={moveTo}
                  onChange={(e) => setMoveTo(e.target.value)}
                  disabled={pending !== null}
                >
                  <option value="">Choose a queue…</option>
                  {otherQueues.map((q) => (
                    <option key={q.id} value={q.id}>
                      {q.name}
                    </option>
                  ))}
                </select>
              </div>
            </div>
          )}
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              className="btn btn-sm btn-danger"
              disabled={pending !== null || (hasJobs && !moveTo)}
              onClick={() => void remove()}
            >
              {pending === 'delete' ? 'Deleting…' : 'Delete queue'}
            </button>
            <button type="button" className="btn btn-sm btn-ghost" onClick={() => setConfirmDelete(false)}>
              Cancel
            </button>
          </div>
        </div>
      )}
    </li>
  );
}

export function QueueManager({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { state, refresh } = useApp();
  const push = useToast();
  const queues = useMemo(
    () => [...state.queues].sort((a, b) => a.position - b.position || a.id.localeCompare(b.id)),
    [state.queues],
  );
  const [name, setName] = useState('');
  const [capMode, setCapMode] = useState<'inherit' | 'custom'>('inherit');
  const [cap, setCap] = useState('');
  const [withSchedule, setWithSchedule] = useState(false);
  const [schedule, setSchedule] = useState<ScheduleDraft>(() => defaultScheduleDraft());
  const [creating, setCreating] = useState(false);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open, onClose]);

  if (!open) return null;

  const create = async (e: FormEvent) => {
    e.preventDefault();
    if (creating) return;
    const trimmed = name.trim();
    if (!trimmed) {
      push('Queue name must not be empty.', 'error');
      return;
    }
    let maxConcurrent: number | null = null;
    if (capMode === 'custom') {
      const n = Number(cap);
      if (!Number.isSafeInteger(n) || n < 1 || n > 64) {
        push('Per-queue cap must be a whole number from 1 to 64.', 'error');
        return;
      }
      maxConcurrent = n;
    }
    let schedulePayload: QueueScheduleInput | null = null;
    if (withSchedule) {
      const built = scheduleFromDraft(schedule);
      if (built.error || !built.schedule) {
        push(built.error ?? 'Invalid schedule.', 'error');
        return;
      }
      schedulePayload = built.schedule;
    }
    setCreating(true);
    try {
      await api.createQueue({ name: trimmed, maxConcurrent, schedule: schedulePayload });
      push(`Queue “${trimmed}” created stopped — start it when you are ready.`, 'success');
      setName('');
      setCapMode('inherit');
      setCap('');
      setWithSchedule(false);
      setSchedule(defaultScheduleDraft());
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`Create queue failed: ${message}`, 'error');
      if (!(err instanceof ApiError && err.status === 401)) void refresh();
    } finally {
      setCreating(false);
    }
  };

  return (
    <div
      className="overlay-in fixed inset-0 z-50 flex items-start justify-center overflow-y-auto bg-black/70 px-3 py-6 backdrop-blur-sm sm:px-6 sm:py-10"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="queue-manager-title"
        className="sheet-in my-auto w-full max-w-3xl overflow-hidden rounded-2xl border border-line-strong/70 bg-sheet shadow-[0_30px_90px_-20px_rgba(0,0,0,0.85)]"
      >
        <div className="flex items-start justify-between gap-3 border-b border-line bg-[#0c131c] px-4 py-4 text-ink sm:px-5">
          <div>
            <h2 id="queue-manager-title" className="font-display text-lg font-bold tracking-tight">
              Queues
            </h2>
            <p className="mt-0.5 text-xs leading-5 text-muted">
              Dispatch order runs top to bottom. New queues start stopped. The global concurrency limit
              always wins, and individual jobs can still be started from the download list.
            </p>
          </div>
          <button type="button" className="icon-btn -mt-1 -mr-1" aria-label="Close queue manager" onClick={onClose}>
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>

        {queues.length === 0 ? (
          <p className="px-5 py-6 text-sm text-muted">No queues loaded yet.</p>
        ) : (
          <ul className="list-none p-0">
            {queues.map((q, index) => (
              <QueueItem key={q.id} queue={q} allQueues={queues} index={index} count={queues.length} />
            ))}
          </ul>
        )}

        <form onSubmit={create} noValidate className="border-t border-line bg-[#0b121a] px-4 py-4 sm:px-5">
          <h3 className="font-display text-sm font-bold tracking-wide text-ink uppercase">New queue</h3>
          <div className="mt-3 grid gap-3">
            <div className="grid gap-x-4 gap-y-3 sm:grid-cols-[minmax(0,1fr)_13rem]">
              <div>
                <label className="label" htmlFor="new-queue-name">
                  Name
                </label>
                <input
                  id="new-queue-name"
                  type="text"
                  className="field"
                  placeholder="e.g. Night"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  disabled={creating}
                  maxLength={64}
                />
              </div>
              <div>
                <label className="label" htmlFor="new-queue-cap">
                  Concurrent limit
                </label>
                <div className="flex gap-2">
                  <select
                    className="field text-[13px]"
                    aria-label="New queue cap mode"
                    value={capMode}
                    onChange={(e) => setCapMode(e.target.value as 'inherit' | 'custom')}
                    disabled={creating}
                  >
                    <option value="inherit">Use global</option>
                    <option value="custom">Custom</option>
                  </select>
                  {capMode === 'custom' && (
                    <input
                      id="new-queue-cap"
                      type="number"
                      min={1}
                      max={64}
                      step={1}
                      className="field w-20 font-mono"
                      value={cap}
                      onChange={(e) => setCap(e.target.value)}
                      disabled={creating}
                    />
                  )}
                </div>
              </div>
            </div>
            <div className="rounded-[3px] border border-line bg-sheet px-3 py-2.5">
              <label className="flex cursor-pointer items-center gap-2 text-[13px] font-semibold text-ink">
                <input
                  type="checkbox"
                  className="accent-cobalt"
                  checked={withSchedule}
                  onChange={(e) => setWithSchedule(e.target.checked)}
                  disabled={creating}
                />
                Limit starts to a recurring time window
              </label>
              {withSchedule && (
                <div className="mt-2.5">
                  <ScheduleFields
                    idPrefix="new-queue-sched"
                    value={schedule}
                    onChange={setSchedule}
                    disabled={creating}
                  />
                </div>
              )}
            </div>
            <div>
              <button type="submit" className="btn btn-primary" disabled={creating}>
                {creating ? 'Creating…' : 'Create queue'}
              </button>
            </div>
          </div>
        </form>
        <TimezoneDatalist />
      </div>
    </div>
  );
}
