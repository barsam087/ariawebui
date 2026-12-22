import { memo, useState } from 'react';
import { ApiError, api } from '../api';
import { useJobActions } from '../actions';
import {
  countdown,
  durationBetween,
  epochToLocalInputValue,
  formatBytes,
  formatEta,
  formatPct,
  formatSpeed,
  jobDisplayName,
  localInputValueToEpoch,
  localTimeZone,
  toLocalString,
} from '../format';
import type { Job, Queue, Repeat, Status } from '../types';
import { useToast } from './Toasts';

export interface JobRowProps {
  job: Job;
  /** Current UTC epoch seconds; only used to tick the countdown of scheduled jobs. */
  now: number;
  /** Stable queue list (only changes on queue SSE frames, not on progress ticks). */
  queues?: Queue[];
  queueName?: string;
  canMoveUp?: boolean;
  canMoveDown?: boolean;
  onMoveUp?: () => void;
  onMoveDown?: () => void;
}

const STATUS_LABEL: Record<Status, string> = {
  scheduled: 'Scheduled',
  queued: 'Queued',
  downloading: 'Downloading',
  paused: 'Paused',
  completed: 'Completed',
  failed: 'Failed',
  canceled: 'Canceled',
};

const STATUS_BADGE: Record<Status, string> = {
  downloading: 'border-cobalt bg-cobalt text-white',
  paused: 'border-signal/50 bg-signal/12 text-[#9c431a]',
  queued: 'border-line-strong bg-mist text-ink',
  scheduled: 'border-ink bg-ink text-paper',
  completed: 'border-go/35 bg-go/10 text-go',
  failed: 'border-berry/35 bg-berry/10 text-berry',
  canceled: 'border-line-strong bg-transparent text-muted',
};

const KIND_LABEL: Record<Job['kind'], string> = {
  uri: 'URI',
  magnet: 'MAGNET',
  torrent: 'TORRENT',
  metalink: 'METALINK',
};

function barTone(status: Status): string {
  switch (status) {
    case 'downloading':
      return 'bg-cobalt';
    case 'paused':
      return 'bg-signal';
    case 'completed':
      return 'bg-go';
    case 'failed':
      return 'bg-berry/80';
    default:
      return 'bg-line-strong';
  }
}

function JobRowImpl({
  job,
  now,
  queues,
  queueName,
  canMoveUp,
  canMoveDown,
  onMoveUp,
  onMoveDown,
}: JobRowProps) {
  const actions = useJobActions();
  const push = useToast();
  const [pending, setPending] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleteFiles, setDeleteFiles] = useState(false);
  const [editAt, setEditAt] = useState('');
  const [editRepeat, setEditRepeat] = useState<'' | Repeat>('');
  const [editQueueId, setEditQueueId] = useState(job.queueId);
  const [moving, setMoving] = useState(false);
  const [moveQueueId, setMoveQueueId] = useState(job.queueId);

  const runAction = async (key: string, fn: () => Promise<boolean>) => {
    if (pending) return;
    setPending(key);
    try {
      await fn();
    } finally {
      setPending(null);
    }
  };

  const handleDelete = async () => {
    if (pending) return;
    setPending('delete');
    try {
      const res = await api.deleteJob(job.id, deleteFiles);
      if (deleteFiles) {
        const n = res.filesDeleted.length;
        push(
          n > 0
            ? `Job deleted and ${n} file${n === 1 ? '' : 's'} removed.`
            : 'Job deleted. Files kept (shared with another job, missing, or outside downloads).',
          n > 0 ? 'success' : 'info',
        );
      } else {
        push('Job deleted. Files kept on disk.', 'success');
      }
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`Delete failed: ${message}`, 'error');
      if (!(err instanceof ApiError && err.status === 401)) {
        setConfirmDelete(false);
      }
    } finally {
      setPending(null);
    }
  };

  const openEditor = () => {
    setEditAt(job.scheduledAt ? epochToLocalInputValue(job.scheduledAt) : '');
    setEditRepeat(job.repeat ?? '');
    setEditQueueId(job.queueId);
    setEditing(true);
    setConfirmDelete(false);
    setMoving(false);
  };

  const saveSchedule = async () => {
    const epoch = localInputValueToEpoch(editAt);
    if (epoch === null) {
      push('Pick a valid start date and time.', 'error');
      return;
    }
    const nowSec = Math.floor(Date.now() / 1000);
    if (editRepeat !== '' && epoch <= nowSec) {
      push('A repeating job needs a start time in the future.', 'error');
      return;
    }
    const patch: Record<string, unknown> = {
      scheduledAt: epoch,
      repeat: editRepeat === '' ? null : editRepeat,
      timezone: localTimeZone(),
    };
    if (editQueueId && editQueueId !== job.queueId) patch.queueId = editQueueId;
    const ok = await actions.run('Update schedule failed', () => api.patchJob(job.id, patch));
    if (ok) {
      push(epoch <= nowSec ? 'Start time is in the past — job queued now.' : 'Schedule updated.', 'success');
      setEditing(false);
    }
  };

  const saveMove = async () => {
    if (pending) return;
    if (!moveQueueId || moveQueueId === job.queueId) {
      setMoving(false);
      return;
    }
    setPending('move');
    try {
      await api.patchJob(job.id, { queueId: moveQueueId });
      push('Job moved to another queue.', 'success');
      setMoving(false);
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`Move failed: ${message}`, 'error');
    } finally {
      setPending(null);
    }
  };

  const status = job.status;
  const total = job.totalLength;
  const done = job.completedLength;
  const pct = total > 0 ? Math.min(100, Math.max(0, (done / total) * 100)) : 0;
  const showBar = status !== 'queued' && status !== 'scheduled';
  const name = jobDisplayName(job);
  const busy = (key: string) => pending === key;
  const anyPending = pending !== null;
  const outName = typeof job.options.out === 'string' && job.options.out ? job.options.out : null;

  let startLine: string | null = null;
  if (status === 'scheduled' && job.scheduledAt) {
    const browserTz = localTimeZone();
    const tzLabel = job.timezone === browserTz ? 'local' : job.timezone;
    startLine = `starts ${toLocalString(job.scheduledAt, job.timezone)} (${tzLabel}) · ${countdown(job.scheduledAt, now)}`;
  }

  return (
    <li className="rail-row grid-cols-1 items-start gap-x-5 md:grid-cols-[minmax(0,1fr)_auto]">
      <div className="min-w-0">
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <span className="rounded-[2px] border border-line-strong bg-paper px-1.5 py-px font-mono text-[10px] leading-4 font-semibold tracking-wide text-muted">
            {KIND_LABEL[job.kind]}
          </span>
          <span className={`badge ${STATUS_BADGE[status]}`}>{STATUS_LABEL[status]}</span>
          {queueName && (
            <span
              className="badge border-line-strong bg-paper text-muted"
              title="Queue"
            >
              {queueName}
            </span>
          )}
          <h3
            className={`min-w-0 truncate text-[15px] leading-6 font-semibold text-ink ${
              status === 'canceled' ? 'text-muted line-through decoration-line-strong' : ''
            }`}
            title={name}
          >
            {name}
          </h3>
        </div>

        {(job.dir || outName || startLine || status === 'failed') && (
          <div className="mt-1.5 flex flex-wrap items-center gap-x-2.5 gap-y-1 text-xs leading-5 text-muted">
            {startLine && <span className="font-medium text-ink">{startLine}</span>}
            {job.dir && (
              <span className="inline-flex items-center gap-1 rounded-[2px] bg-mist px-1.5 font-mono text-[11px] text-ink-2">
                <span aria-hidden="true">/</span>
                {job.dir}
              </span>
            )}
            {outName && (
              <span className="font-mono text-[11px]">
                out: <span className="text-ink-2">{outName}</span>
              </span>
            )}
            {status === 'failed' && (
              <span className="font-medium text-berry">
                {job.errorCode !== null ? `aria2 error ${job.errorCode}: ` : ''}
                {job.errorMessage ?? 'Download failed'}
              </span>
            )}
          </div>
        )}

        {showBar && (
          <div className="mt-2.5 flex items-center gap-3">
            <div
              className="h-2 min-w-0 flex-1 overflow-hidden rounded-full bg-mist"
              role="progressbar"
              aria-label={`${name} progress`}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={total > 0 ? Math.round(pct) : undefined}
            >
              {status === 'downloading' && total <= 0 ? (
                <div className="progress-indeterminate h-full w-full bg-cobalt/70" />
              ) : (
                <div
                  className={`h-full rounded-full ${barTone(status)} ${
                    status === 'downloading' && total > 0 ? 'progress-stripes' : ''
                  }`}
                  style={{ width: `${total > 0 ? pct : 0}%` }}
                />
              )}
            </div>
            <span className="w-14 shrink-0 text-right font-mono text-xs tabular-nums text-muted">
              {total > 0 ? formatPct(done, total) : status === 'downloading' ? '…' : '—'}
            </span>
          </div>
        )}

        {showBar && (
          <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 font-mono text-xs leading-4 text-muted tabular-nums">
            {total > 0 ? (
              <span>
                <span className="text-ink">{formatBytes(done)}</span> / {formatBytes(total)}
              </span>
            ) : status === 'downloading' ? (
              <span>Fetching metadata…</span>
            ) : (
              <span className="font-sans">No size reported</span>
            )}
            {status === 'downloading' && (
              <>
                <span className="inline-flex items-center gap-1">
                  <span aria-hidden="true" className="font-sans font-bold text-cobalt">
                    ↓
                  </span>
                  {formatSpeed(job.downloadSpeed)}
                </span>
                {total > 0 && done < total && (
                  <span>ETA {formatEta(total - done, job.downloadSpeed)}</span>
                )}
                {job.connections !== undefined && <span>{job.connections} conn</span>}
                {job.seeder === true && <span className="text-go">seeding</span>}
              </>
            )}
            {status === 'paused' && <span>Paused in aria2</span>}
            {status === 'completed' && job.finishedAt && job.startedAt && (
              <span className="font-sans">took {durationBetween(job.startedAt, job.finishedAt)}</span>
            )}
          </div>
        )}
      </div>

      <div className="flex flex-wrap items-center gap-1.5 md:justify-end">
        {status === 'downloading' && (
          <>
            <button
              type="button"
              className="btn btn-sm"
              disabled={anyPending}
              onClick={() => runAction('pause', () => actions.pause(job.id))}
            >
              {busy('pause') ? 'Pausing…' : 'Pause'}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-danger"
              disabled={anyPending}
              onClick={() => runAction('cancel', () => actions.cancel(job.id))}
            >
              {busy('cancel') ? 'Canceling…' : 'Cancel'}
            </button>
          </>
        )}

        {status === 'paused' && (
          <>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={anyPending}
              onClick={() => runAction('resume', () => actions.resume(job.id))}
            >
              {busy('resume') ? 'Resuming…' : 'Resume'}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-danger"
              disabled={anyPending}
              onClick={() => runAction('cancel', () => actions.cancel(job.id))}
            >
              {busy('cancel') ? 'Canceling…' : 'Cancel'}
            </button>
          </>
        )}

        {status === 'queued' && (
          <>
            {onMoveUp && onMoveDown && (
              <span className="inline-flex overflow-hidden rounded-[3px] border border-line-strong">
                <button
                  type="button"
                  aria-label="Move up in queue"
                  title="Move up"
                  className="cursor-pointer px-2 py-1 text-xs text-ink hover:bg-mist disabled:cursor-not-allowed disabled:opacity-35 disabled:hover:bg-transparent"
                  disabled={!canMoveUp || anyPending}
                  onClick={onMoveUp}
                >
                  ↑
                </button>
                <button
                  type="button"
                  aria-label="Move down in queue"
                  title="Move down"
                  className="cursor-pointer border-l border-line-strong px-2 py-1 text-xs text-ink hover:bg-mist disabled:cursor-not-allowed disabled:opacity-35 disabled:hover:bg-transparent"
                  disabled={!canMoveDown || anyPending}
                  onClick={onMoveDown}
                >
                  ↓
                </button>
              </span>
            )}
            <button
              type="button"
              className="btn btn-sm"
              disabled={anyPending}
              onClick={() => runAction('start', () => actions.startNow(job.id))}
            >
              {busy('start') ? 'Starting…' : 'Start now'}
            </button>
            {queues && queues.length > 1 && (
              <button
                type="button"
                className={`btn btn-sm ${moving ? 'border-ink bg-mist' : ''}`}
                disabled={anyPending}
                onClick={() => {
                  setMoving((v) => !v);
                  setMoveQueueId(job.queueId);
                }}
              >
                Move
              </button>
            )}
            <button
              type="button"
              className="btn btn-sm btn-danger"
              disabled={anyPending}
              onClick={() => runAction('cancel', () => actions.cancel(job.id))}
            >
              {busy('cancel') ? 'Canceling…' : 'Cancel'}
            </button>
          </>
        )}

        {status === 'scheduled' && (
          <>
            <button
              type="button"
              className={`btn btn-sm ${editing ? 'border-ink bg-mist' : ''}`}
              disabled={anyPending}
              onClick={() => (editing ? setEditing(false) : openEditor())}
            >
              {editing ? 'Close' : 'Edit schedule'}
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={anyPending}
              onClick={() => runAction('start', () => actions.startNow(job.id))}
            >
              {busy('start') ? 'Starting…' : 'Start now'}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-danger"
              disabled={anyPending}
              onClick={() => runAction('cancel', () => actions.cancel(job.id))}
            >
              {busy('cancel') ? 'Canceling…' : 'Cancel'}
            </button>
          </>
        )}

        {(status === 'completed' || status === 'failed' || status === 'canceled') && (
          <>
            {(status === 'failed' || status === 'canceled') && (
              <button
                type="button"
                className="btn btn-sm btn-primary"
                disabled={anyPending}
                onClick={() => runAction('retry', () => actions.retry(job.id))}
              >
                {busy('retry') ? 'Retrying…' : 'Retry'}
              </button>
            )}
            <button
              type="button"
              className={`btn btn-sm ${confirmDelete ? 'border-berry bg-berry/10 text-berry' : 'btn-danger'}`}
              disabled={anyPending}
              onClick={() => {
                setConfirmDelete((v) => !v);
                setEditing(false);
              }}
            >
              Delete
            </button>
          </>
        )}
      </div>

      {moving && status === 'queued' && queues && (
        <div className="mt-3 flex flex-wrap items-end gap-2 rounded-[3px] border border-line-strong bg-paper px-3.5 py-3 md:col-span-2">
          <div>
            <label className="label" htmlFor={`move-queue-${job.id}`}>
              Move to queue
            </label>
            <select
              id={`move-queue-${job.id}`}
              className="field text-[13px]"
              value={moveQueueId}
              onChange={(e) => setMoveQueueId(e.target.value)}
              disabled={anyPending}
            >
              {queues.map((q) => (
                <option key={q.id} value={q.id}>
                  {q.name}
                </option>
              ))}
            </select>
          </div>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={anyPending}
            onClick={() => void saveMove()}
          >
            {busy('move') ? 'Moving…' : 'Move'}
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            disabled={anyPending}
            onClick={() => setMoving(false)}
          >
            Cancel
          </button>
          <p className="w-full text-[11px] leading-4 text-muted">
            The job is appended to the end of the target queue.
          </p>
        </div>
      )}

      {confirmDelete && (
        <div className="mt-3 flex flex-wrap items-center gap-x-4 gap-y-2 rounded-[3px] border border-berry/25 bg-berry/5 px-3 py-2 text-[13px] md:col-span-2">
          <span className="font-semibold text-ink">Delete this job?</span>
          <label className="flex cursor-pointer items-center gap-1.5 text-muted">
            <input
              type="checkbox"
              className="accent-berry"
              checked={deleteFiles}
              onChange={(e) => setDeleteFiles(e.target.checked)}
            />
            Also delete files from disk
          </label>
          <div className="ml-auto flex items-center gap-1.5">
            <button
              type="button"
              className="btn btn-sm btn-danger"
              disabled={anyPending}
              onClick={handleDelete}
            >
              {busy('delete') ? 'Deleting…' : 'Delete'}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              disabled={anyPending}
              onClick={() => setConfirmDelete(false)}
            >
              Keep
            </button>
          </div>
        </div>
      )}

      {editing && status === 'scheduled' && (
        <div className="mt-3 rounded-[3px] border border-line-strong bg-paper px-3.5 py-3 md:col-span-2">
          <div className="grid gap-3 sm:grid-cols-[minmax(0,1fr)_11rem_minmax(0,11rem)_auto] sm:items-end">
            <div>
              <label className="label" htmlFor={`edit-at-${job.id}`}>
                Start time (local)
              </label>
              <input
                id={`edit-at-${job.id}`}
                type="datetime-local"
                className="field font-mono"
                value={editAt}
                onChange={(e) => setEditAt(e.target.value)}
              />
            </div>
            <div>
              <label className="label" htmlFor={`edit-repeat-${job.id}`}>
                Repeat
              </label>
              <select
                id={`edit-repeat-${job.id}`}
                className="field"
                value={editRepeat}
                onChange={(e) => setEditRepeat(e.target.value as '' | Repeat)}
              >
                <option value="">Once</option>
                <option value="daily">Daily</option>
                <option value="weekly">Weekly</option>
              </select>
            </div>
            {queues && queues.length > 0 && (
              <div>
                <label className="label" htmlFor={`edit-queue-${job.id}`}>
                  Queue
                </label>
                <select
                  id={`edit-queue-${job.id}`}
                  className="field"
                  value={editQueueId}
                  onChange={(e) => setEditQueueId(e.target.value)}
                >
                  {queues.map((q) => (
                    <option key={q.id} value={q.id}>
                      {q.name}
                    </option>
                  ))}
                </select>
              </div>
            )}
            <div className="flex items-center gap-1.5 sm:pb-px">
              <button
                type="button"
                className="btn btn-primary"
                disabled={anyPending}
                onClick={saveSchedule}
              >
                Save
              </button>
              <button
                type="button"
                className="btn btn-ghost"
                disabled={anyPending}
                onClick={() => setEditing(false)}
              >
                Cancel
              </button>
            </div>
          </div>
          <p className="mt-2 text-xs leading-5 text-muted">
            Times use your browser timezone ({localTimeZone()}) and are stored as UTC. A start time in the
            past queues the job immediately. Repeating jobs fire once and reschedule to the next occurrence
            (same local wall-clock time).
          </p>
        </div>
      )}
    </li>
  );
}

/**
 * Only re-render when the job payload (or queue position buttons) changed.
 * `now` ticks once a second in the Queue tab, but only scheduled rows care.
 */
export const JobRow = memo(JobRowImpl, (prev, next) => {
  if (prev.canMoveUp !== next.canMoveUp || prev.canMoveDown !== next.canMoveDown) {
    return false;
  }
  if (prev.queueName !== next.queueName || prev.queues !== next.queues) {
    return false;
  }
  if (prev.job !== next.job && JSON.stringify(prev.job) !== JSON.stringify(next.job)) {
    return false;
  }
  if (next.job.status === 'scheduled' && prev.now !== next.now) {
    return false;
  }
  return true;
});
