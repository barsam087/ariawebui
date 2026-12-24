import { memo, useState, type ComponentType, type ReactNode } from 'react';
import {
  ArrowDown,
  ArrowUp,
  ChevronDown,
  ChevronUp,
  Clock3,
  FileArchive,
  FileStack,
  FileText,
  Folder,
  Globe,
  Link2,
  LoaderCircle,
  Magnet,
  Play,
  Square,
  TriangleAlert,
  Trash2,
} from 'lucide-react';
import { useJobActions } from '../actions';
import { ApiError, api } from '../api';
import type { ColumnId } from '../columns';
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
import type { Job, Kind, Queue, Repeat, Status } from '../types';
import { useToast } from './Toasts';

export interface DownloadRowProps {
  job: Job;
  /** Current column order (stable unless the user reorders columns). */
  columns: ColumnId[];
  queues: Queue[];
  queueName?: string;
  /** UTC epoch seconds, ticking only while a scheduled job is visible. */
  now: number;
  canMoveUp: boolean;
  canMoveDown: boolean;
  reordering: boolean;
  /** Keep the actions column visible when the table scrolls horizontally. */
  stickyActions?: boolean;
  selected: boolean;
  selectionDisabled: boolean;
  onToggleSelected: (jobId: string, shiftKey: boolean) => void;
  onMoveQueued: (jobId: string, delta: -1 | 1) => void;
}

interface KindMeta {
  label: string;
  Icon: ComponentType<{ className?: string; 'aria-hidden'?: boolean | 'true' | 'false' }>;
  badge: string;
  icon: string;
}

const KIND_META: Record<Kind, KindMeta> = {
  magnet: {
    label: 'Magnet',
    Icon: Magnet,
    badge: 'border-fuchsia-400/25 bg-fuchsia-400/10 text-fuchsia-300',
    icon: 'text-fuchsia-300',
  },
  uri: {
    label: 'Direct',
    Icon: Globe,
    badge: 'border-cobalt/25 bg-cobalt/10 text-cobalt',
    icon: 'text-cobalt',
  },
  torrent: {
    label: 'Torrent',
    Icon: FileArchive,
    badge: 'border-go/25 bg-go/10 text-go',
    icon: 'text-go',
  },
  metalink: {
    label: 'Metalink',
    Icon: FileStack,
    badge: 'border-violet-400/25 bg-violet-400/10 text-violet-300',
    icon: 'text-violet-300',
  },
};

const STATUS_META: Record<Status, { label: string; dot: string; text: string }> = {
  downloading: { label: 'Downloading', dot: 'animate-pulse bg-cobalt', text: 'text-cobalt' },
  paused: { label: 'Paused', dot: 'bg-signal', text: 'text-signal' },
  queued: { label: 'Queued', dot: 'bg-slate-400', text: 'text-muted' },
  scheduled: { label: 'Scheduled', dot: 'bg-violet-400', text: 'text-violet-300' },
  completed: { label: 'Completed', dot: 'bg-go', text: 'text-go' },
  failed: { label: 'Failed', dot: 'bg-berry', text: 'text-berry' },
  canceled: { label: 'Canceled', dot: 'bg-slate-500', text: 'text-muted' },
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
    case 'scheduled':
      return 'bg-violet-400/70';
    default:
      return 'bg-line-strong';
  }
}

function sourceInfo(job: Job): { text: string; full: string; icon: ReactNode } {
  const first = job.uris?.[0];
  if (first) {
    const isMagnet = first.toLowerCase().startsWith('magnet:');
    return {
      text: first,
      full: job.uris && job.uris.length > 1 ? `${first} (+${job.uris.length - 1} more)` : first,
      icon: isMagnet ? (
        <Magnet className="h-3.5 w-3.5 shrink-0 text-fuchsia-300" aria-hidden="true" />
      ) : (
        <Link2 className="h-3.5 w-3.5 shrink-0 text-cobalt" aria-hidden="true" />
      ),
    };
  }
  const uploadLabel =
    job.kind === 'torrent' ? 'Uploaded .torrent file' : job.kind === 'metalink' ? 'Uploaded .metalink file' : 'No source link';
  return {
    text: uploadLabel,
    full: uploadLabel,
    icon: <FileText className="h-3.5 w-3.5 shrink-0 text-muted" aria-hidden="true" />,
  };
}

const CELL_CLASS: Record<ColumnId, string> = {
  type: 'overflow-hidden px-3 py-3 align-middle',
  name: 'overflow-hidden px-3 py-3 align-middle',
  progress: 'overflow-hidden px-3 py-3 align-middle',
  source: 'overflow-hidden px-3 py-3 align-middle',
  download: 'overflow-hidden px-3 py-3 align-middle',
  upload: 'overflow-hidden px-3 py-3 align-middle',
  actions: 'px-2 py-3 align-middle',
};

function renderCell(
  column: ColumnId,
  ctx: {
    job: Job;
    name: string;
    now: number;
    expanded: boolean;
    onToggleExpanded: () => void;
  },
): ReactNode {
  const { job, name, now, expanded, onToggleExpanded } = ctx;
  const status = job.status;
  const statusMeta = STATUS_META[status];

  switch (column) {
    case 'type': {
      const meta = KIND_META[job.kind];
      const Icon = meta.Icon;
      return (
        <span className={`badge ${meta.badge}`}>
          <Icon className="h-3 w-3" aria-hidden="true" />
          {meta.label}
        </span>
      );
    }
    case 'name': {
      return (
        <div className="min-w-0">
          <button
            type="button"
            onClick={onToggleExpanded}
            title={name}
            aria-expanded={expanded}
            className={`block max-w-full cursor-pointer truncate rounded text-left text-[13px] leading-5 font-semibold transition-colors hover:text-cobalt focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-cobalt ${
              status === 'canceled' ? 'text-muted line-through decoration-line-strong' : 'text-ink'
            }`}
          >
            {name}
          </button>
          <div className="mt-1 flex min-w-0 items-center gap-1.5 text-[11px] leading-4">
            <span aria-hidden="true" className={`h-1.5 w-1.5 shrink-0 rounded-full ${statusMeta.dot}`} />
            <span className={`shrink-0 font-medium ${statusMeta.text}`}>{statusMeta.label}</span>
            {status === 'scheduled' && job.scheduledAt !== null && (
              <span className="truncate text-muted">· {countdown(job.scheduledAt, now)}</span>
            )}
          </div>
        </div>
      );
    }
    case 'progress': {
      const total = job.totalLength;
      const done = job.completedLength;
      const pct = total > 0 ? Math.min(100, Math.max(0, (done / total) * 100)) : 0;
      const indeterminate = status === 'downloading' && total <= 0;
      return (
        <div className="min-w-0">
          <div className="flex items-center justify-between gap-2">
            <span className="font-mono text-xs leading-4 font-semibold text-ink tabular-nums">
              {total > 0 ? formatPct(done, total) : '—'}
            </span>
            {status === 'downloading' && total > 0 && done < total && (
              <span className="truncate font-mono text-[10px] leading-4 text-muted tabular-nums">
                ETA {formatEta(total - done, job.downloadSpeed)}
              </span>
            )}
          </div>
          <div
            className="mt-1.5 h-1.5 w-full overflow-hidden rounded-full bg-mist"
            role="progressbar"
            aria-label={`${name} progress`}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={total > 0 ? Math.round(pct) : undefined}
          >
            {indeterminate ? (
              <div className="progress-indeterminate h-full w-full" />
            ) : (
              <div
                className={`h-full rounded-full ${barTone(status)} ${
                  status === 'downloading' && total > 0 ? 'progress-stripes' : ''
                }`}
                style={{ width: `${total > 0 ? pct : 0}%` }}
              />
            )}
          </div>
        </div>
      );
    }
    case 'source': {
      const info = sourceInfo(job);
      return (
        <span className="flex min-w-0 items-center gap-1.5 text-muted" title={info.full}>
          {info.icon}
          <span className="truncate font-mono text-[11px] leading-4">{info.text}</span>
        </span>
      );
    }
    case 'download': {
      const speed = status === 'downloading' || status === 'paused' ? job.downloadSpeed : undefined;
      return (
        <span
          className={`font-mono text-xs tabular-nums ${
            speed && speed > 0 ? 'font-medium text-ink' : 'text-muted/60'
          }`}
        >
          {speed && speed > 0 ? formatSpeed(speed) : '—'}
        </span>
      );
    }
    case 'upload': {
      const speed = job.uploadSpeed;
      return (
        <span
          className={`font-mono text-xs tabular-nums ${
            speed && speed > 0 ? 'font-medium text-go' : 'text-muted/60'
          }`}
        >
          {speed && speed > 0 ? formatSpeed(speed) : '—'}
        </span>
      );
    }
    case 'actions':
      return null;
  }
}

/** All per-row state and handlers, shared by the desktop table row and mobile card. */
function useDownloadController({
  job,
  columns,
  queues,
  queueName,
  now,
  canMoveUp,
  canMoveDown,
  reordering,
  stickyActions = false,
  selected,
  selectionDisabled,
  onToggleSelected,
  onMoveQueued,
}: DownloadRowProps) {
  const actions = useJobActions();
  const push = useToast();

  const [pending, setPending] = useState<string | null>(null);
  const [expanded, setExpanded] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleteFiles, setDeleteFiles] = useState(false);
  const [editing, setEditing] = useState(false);
  const [editAt, setEditAt] = useState('');
  const [editRepeat, setEditRepeat] = useState<'' | Repeat>('');
  const [editQueueId, setEditQueueId] = useState(job.queueId);
  const [moveQueueId, setMoveQueueId] = useState(job.queueId);

  const status = job.status;
  const anyPending = pending !== null;
  const busy = (key: string) => pending === key;
  const name = jobDisplayName(job);
  const total = job.totalLength;
  const done = job.completedLength;
  const kindMeta = KIND_META[job.kind];
  const source = sourceInfo(job);
  const outName = typeof job.options.out === 'string' && job.options.out ? job.options.out : null;

  const startMode: 'resume' | 'start-now' | 'retry' | null =
    status === 'paused'
      ? 'resume'
      : status === 'queued' || status === 'scheduled'
        ? 'start-now'
        : status === 'failed' || status === 'canceled'
          ? 'retry'
          : null;
  const stopMode: 'pause' | 'cancel' | null =
    status === 'downloading' ? 'pause' : status === 'queued' || status === 'scheduled' ? 'cancel' : null;

  const runPending = async (key: string, fn: () => Promise<boolean>) => {
    if (anyPending) return;
    setPending(key);
    try {
      await fn();
    } finally {
      setPending(null);
    }
  };

  const handleStart = () => {
    if (!startMode) return;
    void runPending('start', () =>
      startMode === 'resume'
        ? actions.resume(job.id)
        : startMode === 'retry'
          ? actions.retry(job.id)
          : actions.startNow(job.id),
    );
  };

  const handleStop = () => {
    if (!stopMode) return;
    void runPending('stop', () =>
      stopMode === 'pause' ? actions.pause(job.id) : actions.cancel(job.id),
    );
  };

  const toggleExpanded = () => {
    const next = !expanded;
    setExpanded(next);
    if (!next) {
      setConfirmDelete(false);
      setEditing(false);
    }
  };

  const handleDelete = async () => {
    if (anyPending) return;
    setPending('delete');
    try {
      const res = await api.deleteJob(job.id, deleteFiles);
      if (deleteFiles) {
        const n = res.filesDeleted.length;
        push(
          n > 0
            ? `Download deleted and ${n} file${n === 1 ? '' : 's'} removed.`
            : 'Download deleted. Files kept (shared with another job, missing, or outside downloads).',
          n > 0 ? 'success' : 'info',
        );
      } else {
        push('Download deleted. Files kept on disk.', 'success');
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
    setPending('schedule');
    try {
      const ok = await actions.run('Update schedule failed', () => api.patchJob(job.id, patch));
      if (ok) {
        push(
          epoch <= nowSec ? 'Start time is in the past — job queued now.' : 'Schedule updated.',
          'success',
        );
        setEditing(false);
      }
    } finally {
      setPending(null);
    }
  };

  const saveMove = async () => {
    if (anyPending) return;
    if (!moveQueueId || moveQueueId === job.queueId) {
      push('Choose a different queue first.', 'info');
      return;
    }
    setPending('move');
    try {
      await api.patchJob(job.id, { queueId: moveQueueId });
      push('Download moved to another queue.', 'success');
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`Move failed: ${message}`, 'error');
    } finally {
      setPending(null);
    }
  };

  const startTitle =
    startMode === 'resume'
      ? 'Resume download'
      : startMode === 'start-now'
        ? 'Start now (runs even if the queue is stopped)'
        : startMode === 'retry'
          ? 'Retry download'
          : 'Already running';
  const stopTitle = stopMode
    ? stopMode === 'pause'
      ? 'Stop download (pause)'
      : 'Stop and cancel'
    : 'Nothing to stop';

  const detailColSpan = Math.max(columns.length + 1, 1);
  const hasControls = status === 'queued' || status === 'scheduled';
  const browserTz = localTimeZone();
  const tzLabel = job.timezone === browserTz ? 'local' : job.timezone;
  const startLine =
    status === 'scheduled' && job.scheduledAt !== null
      ? `Starts ${toLocalString(job.scheduledAt, job.timezone)} (${tzLabel}) · ${countdown(job.scheduledAt, now)}`
      : null;

  return {
    job,
    columns,
    queues,
    queueName,
    now,
    canMoveUp,
    canMoveDown,
    reordering,
    stickyActions,
    selected,
    selectionDisabled,
    onToggleSelected,
    onMoveQueued,
    pending,
    expanded,
    setExpanded,
    confirmDelete,
    setConfirmDelete,
    deleteFiles,
    setDeleteFiles,
    editing,
    setEditing,
    editAt,
    setEditAt,
    editRepeat,
    setEditRepeat,
    editQueueId,
    setEditQueueId,
    moveQueueId,
    setMoveQueueId,
    status,
    anyPending,
    busy,
    name,
    total,
    done,
    kindMeta,
    source,
    outName,
    startMode,
    stopMode,
    startTitle,
    stopTitle,
    toggleExpanded,
    handleStart,
    handleStop,
    handleDelete,
    openEditor,
    saveSchedule,
    saveMove,
    detailColSpan,
    hasControls,
    browserTz,
    tzLabel,
    startLine,
  };
}

type Controller = ReturnType<typeof useDownloadController>;

function RowActions({
  ctl,
  large = false,
  hideDisabled = false,
}: {
  ctl: Controller;
  large?: boolean;
  hideDisabled?: boolean;
}) {
  const {
    job,
    name,
    status,
    canMoveUp,
    canMoveDown,
    anyPending,
    reordering,
    onMoveQueued,
    startMode,
    startTitle,
    handleStart,
    stopMode,
    stopTitle,
    handleStop,
    busy,
    expanded,
    toggleExpanded,
    setConfirmDelete,
    setExpanded,
    setEditing,
  } = ctl;
  const size = large ? 'h-8 w-8' : 'h-7 w-7';
  const icon = large ? 'h-4 w-4' : 'h-3.5 w-3.5';

  return (
    <div className="flex shrink-0 items-center justify-end gap-0.5">
      {status === 'queued' && (
        <>
          <button
            type="button"
            title="Move up in queue"
            aria-label={`Move up in queue: ${name}`}
            disabled={!canMoveUp || anyPending || reordering}
            onClick={() => onMoveQueued(job.id, -1)}
            className={`icon-btn ${size}`}
          >
            <ArrowUp className={icon} aria-hidden="true" />
          </button>
          <button
            type="button"
            title="Move down in queue"
            aria-label={`Move down in queue: ${name}`}
            disabled={!canMoveDown || anyPending || reordering}
            onClick={() => onMoveQueued(job.id, 1)}
            className={`icon-btn ${size}`}
          >
            <ArrowDown className={icon} aria-hidden="true" />
          </button>
        </>
      )}
      {(!hideDisabled || startMode) && (
        <button
          type="button"
          title={startTitle}
          aria-label={`${startTitle}: ${name}`}
          disabled={!startMode || anyPending}
          onClick={handleStart}
          className={`icon-btn ${size} text-go hover:bg-go/10 hover:text-go focus-visible:outline-go`}
        >
          {busy('start') ? (
            <LoaderCircle className="h-4 w-4 animate-spin" aria-hidden="true" />
          ) : (
            <Play className={large ? 'h-4.5 w-4.5' : 'h-4 w-4'} aria-hidden="true" />
          )}
        </button>
      )}
      {(!hideDisabled || stopMode) && (
        <button
          type="button"
          title={stopTitle}
          aria-label={`${stopTitle}: ${name}`}
          disabled={!stopMode || anyPending}
          onClick={handleStop}
          className={`icon-btn ${size} text-signal hover:bg-signal/10 hover:text-signal focus-visible:outline-signal`}
        >
          {busy('stop') ? (
            <LoaderCircle className="h-4 w-4 animate-spin" aria-hidden="true" />
          ) : (
            <Square className={icon} aria-hidden="true" />
          )}
        </button>
      )}
      <button
        type="button"
        title="Delete download"
        aria-label={`Delete download: ${name}`}
        disabled={anyPending}
        onClick={() => {
          setConfirmDelete((v) => !v);
          setExpanded(true);
          setEditing(false);
        }}
        className={`icon-btn ${size} hover:bg-berry/10 hover:text-berry focus-visible:outline-berry`}
      >
        {busy('delete') ? (
          <LoaderCircle className="h-4 w-4 animate-spin" aria-hidden="true" />
        ) : (
          <Trash2 className="h-4 w-4" aria-hidden="true" />
        )}
      </button>
      <button
        type="button"
        title={expanded ? 'Hide details' : 'Show details'}
        aria-label={`${expanded ? 'Hide' : 'Show'} details: ${name}`}
        aria-expanded={expanded}
        onClick={toggleExpanded}
        className={`icon-btn ${size}`}
      >
        {expanded ? (
          <ChevronUp className="h-4 w-4" aria-hidden="true" />
        ) : (
          <ChevronDown className="h-4 w-4" aria-hidden="true" />
        )}
      </button>
    </div>
  );
}

function DownloadDetails({ ctl }: { ctl: Controller }) {
  const {
    job,
    status,
    total,
    done,
    kindMeta,
    source,
    outName,
    confirmDelete,
    setConfirmDelete,
    deleteFiles,
    setDeleteFiles,
    editing,
    setEditing,
    editAt,
    setEditAt,
    editRepeat,
    setEditRepeat,
    editQueueId,
    setEditQueueId,
    moveQueueId,
    setMoveQueueId,
    queues,
    queueName,
    canMoveUp,
    canMoveDown,
    anyPending,
    busy,
    reordering,
    onMoveQueued,
    handleDelete,
    openEditor,
    saveSchedule,
    saveMove,
    hasControls,
    browserTz,
    tzLabel,
    startLine,
  } = ctl;

  return (
    <div
      className={`grid gap-x-8 gap-y-4 ${
        hasControls ? 'lg:grid-cols-[minmax(0,1.15fr)_minmax(0,1fr)]' : ''
      }`}
    >
      <div className="min-w-0 space-y-3">
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 font-mono text-[11px] leading-4 text-muted tabular-nums">
          {total > 0 && (
            <span>
              <span className="text-ink-2">{formatBytes(done)}</span> / {formatBytes(total)}
            </span>
          )}
          {status === 'downloading' && total > 0 && done < total && (
            <span>ETA {formatEta(total - done, job.downloadSpeed)}</span>
          )}
          {job.connections !== undefined && <span>{job.connections} connections</span>}
          {job.seeder === true && <span className="text-go">seeding</span>}
          {status === 'paused' && <span>Paused in aria2</span>}
          {status === 'completed' && job.finishedAt && job.startedAt && (
            <span>took {durationBetween(job.startedAt, job.finishedAt)}</span>
          )}
          {status === 'scheduled' && startLine && (
            <span className="font-sans font-medium text-violet-300">{startLine}</span>
          )}
        </div>

        <div className="min-w-0">
          <div className="text-[10px] font-semibold tracking-[0.14em] text-muted uppercase">Source</div>
          {job.uris && job.uris.length > 0 ? (
            <div className="mt-1 max-h-24 space-y-0.5 overflow-y-auto pr-1">
              {job.uris.map((uri) => (
                <div key={uri} className="font-mono text-[11px] leading-4 break-all text-ink-2">
                  {uri}
                </div>
              ))}
            </div>
          ) : (
            <div className="mt-1 text-xs leading-5 text-ink-2">{source.full}</div>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 text-[11px] leading-4 text-muted">
          <span className="inline-flex min-w-0 items-center gap-1.5">
            <Folder className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span className="truncate font-mono text-ink-2">{job.dir || 'downloads root'}</span>
          </span>
          {outName && (
            <span className="font-mono">
              out: <span className="text-ink-2">{outName}</span>
            </span>
          )}
          <span className="inline-flex items-center gap-1.5">
            <kindMeta.Icon className="h-3.5 w-3.5" aria-hidden="true" />
            {kindMeta.label}
          </span>
        </div>

        {status === 'failed' && (
          <div className="flex items-start gap-2 rounded-lg border border-berry/25 bg-berry/[0.07] px-3 py-2 text-xs leading-5 text-berry">
            <TriangleAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            <span className="min-w-0 break-words">
              {job.errorCode !== null ? `aria2 error ${job.errorCode}: ` : ''}
              {job.errorMessage ?? 'Download failed'}
            </span>
          </div>
        )}

        {confirmDelete && (
          <div className="rounded-lg border border-berry/30 bg-berry/[0.06] px-3.5 py-3">
            <p className="text-[13px] leading-5 font-semibold text-ink">Delete this download?</p>
            <label className="mt-2 flex cursor-pointer items-center gap-2 text-xs leading-5 text-muted">
              <input
                type="checkbox"
                className="accent-berry"
                checked={deleteFiles}
                onChange={(e) => setDeleteFiles(e.target.checked)}
              />
              Also delete files from disk
            </label>
            <div className="mt-3 flex flex-wrap items-center gap-2">
              <button
                type="button"
                className="btn btn-sm btn-danger"
                disabled={anyPending}
                onClick={() => void handleDelete()}
              >
                {busy('delete') ? (
                  <LoaderCircle className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                ) : (
                  <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                {busy('delete') ? 'Deleting…' : 'Delete'}
              </button>
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                disabled={anyPending}
                onClick={() => setConfirmDelete(false)}
              >
                Keep download
              </button>
            </div>
          </div>
        )}
      </div>

      {hasControls && (
        <div className="min-w-0 space-y-3 rounded-xl border border-line bg-white/[0.018] px-3.5 py-3">
          {status === 'queued' && (
            <>
              <div>
                <div className="text-[10px] font-semibold tracking-[0.14em] text-muted uppercase">
                  Queue position
                </div>
                <div className="mt-1.5 flex flex-wrap items-center gap-2">
                  <div className="inline-flex overflow-hidden rounded-lg border border-line-strong">
                    <button
                      type="button"
                      aria-label="Move up in queue"
                      title="Move up in queue"
                      disabled={!canMoveUp || anyPending || reordering}
                      onClick={() => onMoveQueued(job.id, -1)}
                      className="inline-flex h-8 w-8 cursor-pointer items-center justify-center text-ink-2 transition-colors hover:bg-mist hover:text-ink disabled:cursor-not-allowed disabled:opacity-30 disabled:hover:bg-transparent"
                    >
                      <ArrowUp className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                    <button
                      type="button"
                      aria-label="Move down in queue"
                      title="Move down in queue"
                      disabled={!canMoveDown || anyPending || reordering}
                      onClick={() => onMoveQueued(job.id, 1)}
                      className="inline-flex h-8 w-8 cursor-pointer items-center justify-center border-l border-line-strong text-ink-2 transition-colors hover:bg-mist hover:text-ink disabled:cursor-not-allowed disabled:opacity-30 disabled:hover:bg-transparent"
                    >
                      <ArrowDown className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  </div>
                  <span className="text-[11px] leading-4 text-muted">
                    Moves this job earlier or later in {queueName ?? 'this queue'}.
                  </span>
                </div>
              </div>

              {queues.length > 1 && (
                <div>
                  <label
                    className="text-[10px] font-semibold tracking-[0.14em] text-muted uppercase"
                    htmlFor={`move-queue-${job.id}`}
                  >
                    Move to queue
                  </label>
                  <div className="mt-1.5 flex flex-wrap items-center gap-2">
                    <select
                      id={`move-queue-${job.id}`}
                      className="field w-auto min-w-36 py-1.5 text-xs"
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
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      disabled={anyPending || moveQueueId === job.queueId}
                      onClick={() => void saveMove()}
                    >
                      {busy('move') ? 'Moving…' : 'Move'}
                    </button>
                  </div>
                  <p className="mt-1.5 text-[11px] leading-4 text-muted">
                    The job is appended to the end of the target queue.
                  </p>
                </div>
              )}
            </>
          )}

          {status === 'scheduled' && (
            <>
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="min-w-0">
                  <div className="text-[10px] font-semibold tracking-[0.14em] text-muted uppercase">
                    Schedule
                  </div>
                  <p className="mt-1 flex items-start gap-1.5 text-xs leading-5 text-ink-2">
                    <Clock3 className="mt-0.5 h-3.5 w-3.5 shrink-0 text-violet-300" aria-hidden="true" />
                    <span>
                      {job.scheduledAt !== null ? toLocalString(job.scheduledAt, job.timezone) : '—'}
                      {job.repeat ? ` · repeats ${job.repeat}` : ' · once'} ({tzLabel})
                    </span>
                  </p>
                </div>
                {!editing && (
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={anyPending}
                    onClick={openEditor}
                  >
                    Edit schedule
                  </button>
                )}
              </div>

              {editing && (
                <div className="space-y-2.5 border-t border-line pt-3">
                  <div className="grid gap-2.5 sm:grid-cols-2">
                    <div>
                      <label className="label" htmlFor={`edit-at-${job.id}`}>
                        Start time (local)
                      </label>
                      <input
                        id={`edit-at-${job.id}`}
                        type="datetime-local"
                        className="field py-1.5 font-mono text-xs"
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
                        className="field py-1.5 text-xs"
                        value={editRepeat}
                        onChange={(e) => setEditRepeat(e.target.value as '' | Repeat)}
                      >
                        <option value="">Once</option>
                        <option value="daily">Daily</option>
                        <option value="weekly">Weekly</option>
                      </select>
                    </div>
                  </div>
                  {queues.length > 0 && (
                    <div>
                      <label className="label" htmlFor={`edit-queue-${job.id}`}>
                        Queue
                      </label>
                      <select
                        id={`edit-queue-${job.id}`}
                        className="field py-1.5 text-xs"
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
                  <div className="flex items-center gap-1.5">
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      disabled={anyPending}
                      onClick={() => void saveSchedule()}
                    >
                      {busy('schedule') ? 'Saving…' : 'Save'}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      disabled={anyPending}
                      onClick={() => setEditing(false)}
                    >
                      Cancel
                    </button>
                  </div>
                  <p className="text-[11px] leading-4 text-muted">
                    Times use your browser timezone ({browserTz}) and are stored as UTC. A start
                    time in the past queues the job immediately. Repeating jobs fire once and
                    reschedule to the next occurrence.
                  </p>
                </div>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}

function DownloadRowImpl(props: DownloadRowProps) {
  const ctl = useDownloadController(props);
  const { job, columns, name, now, selected, selectionDisabled, stickyActions, expanded, toggleExpanded } =
    ctl;

  return (
    <>
      <tr
        className={`group border-b border-line/70 transition-colors ${
          selected ? 'bg-[#0e1c28] hover:bg-[#112533]' : 'hover:bg-white/[0.02]'
        }`}
      >
        <td
          className={`sticky left-0 z-10 w-10 px-2 py-3 align-middle shadow-[14px_0_18px_-16px_rgba(0,0,0,0.95)] ${
            selected ? 'bg-[#0e1c28] group-hover:bg-[#112533]' : 'bg-sheet group-hover:bg-[#131c27]'
          }`}
        >
          <span className="flex items-center justify-center">
            <input
              type="checkbox"
              checked={selected}
              disabled={selectionDisabled}
              onChange={(e) => ctl.onToggleSelected(job.id, (e.nativeEvent as MouseEvent).shiftKey)}
              aria-label={`${selected ? 'Deselect' : 'Select'} download: ${name}`}
              title={selected ? 'Deselect download' : 'Select download (Shift-click for a range)'}
              className="h-4 w-4 cursor-pointer accent-cobalt disabled:cursor-not-allowed disabled:opacity-40"
            />
          </span>
        </td>
        {columns.map((column) => (
          <td
            key={column}
            className={`${CELL_CLASS[column]} ${
              column === 'actions' && stickyActions
                ? `sticky right-0 z-10 shadow-[-14px_0_18px_-16px_rgba(0,0,0,0.95)] ${
                    selected
                      ? 'bg-[#0e1c28] group-hover:bg-[#112533]'
                      : 'bg-sheet group-hover:bg-[#131c27]'
                  }`
                : ''
            }`}
          >
            {column === 'actions' ? (
              <RowActions ctl={ctl} />
            ) : (
              renderCell(column, { job, name, now, expanded, onToggleExpanded: toggleExpanded })
            )}
          </td>
        ))}
      </tr>

      {expanded && (
        <tr className="border-b border-line/70 bg-[#0a1119]">
          <td colSpan={ctl.detailColSpan} className="px-4 py-4 sm:px-5">
            <DownloadDetails ctl={ctl} />
          </td>
        </tr>
      )}
    </>
  );
}

function DownloadCardImpl(props: DownloadRowProps) {
  const ctl = useDownloadController(props);
  const { job, name, now, selected, selectionDisabled, status, expanded, toggleExpanded, total, done, kindMeta } =
    ctl;
  const statusMeta = STATUS_META[status];
  const downloading = status === 'downloading' || status === 'paused';
  const dlSpeed = (downloading ? job.downloadSpeed : 0) ?? 0;
  const ulSpeed = job.uploadSpeed ?? 0;

  return (
    <div
      className={`border-b border-line/70 transition-colors last:border-b-0 ${
        selected ? 'bg-[#0e1c28]' : ''
      }`}
    >
      <div className="px-3.5 py-3">
        <div className="flex items-start gap-2.5">
          <input
            type="checkbox"
            checked={selected}
            disabled={selectionDisabled}
            onChange={(e) => ctl.onToggleSelected(job.id, (e.nativeEvent as MouseEvent).shiftKey)}
            aria-label={`${selected ? 'Deselect' : 'Select'} download: ${name}`}
            title={selected ? 'Deselect download' : 'Select download'}
            className="mt-0.5 h-4 w-4 shrink-0 cursor-pointer accent-cobalt disabled:cursor-not-allowed disabled:opacity-40"
          />
          <div className="min-w-0 flex-1">
            <button
              type="button"
              onClick={toggleExpanded}
              title={name}
              aria-expanded={expanded}
              className={`block w-full cursor-pointer truncate rounded text-left text-[13px] leading-5 font-semibold transition-colors hover:text-cobalt focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-cobalt ${
                status === 'canceled' ? 'text-muted line-through decoration-line-strong' : 'text-ink'
              }`}
            >
              {name}
            </button>
            <div className="mt-0.5 flex min-w-0 items-center gap-1.5 text-[11px] leading-4">
              <span aria-hidden="true" className={`h-1.5 w-1.5 shrink-0 rounded-full ${statusMeta.dot}`} />
              <span className={`shrink-0 font-medium ${statusMeta.text}`}>{statusMeta.label}</span>
              {status === 'scheduled' && job.scheduledAt !== null && (
                <span className="truncate text-muted">· {countdown(job.scheduledAt, now)}</span>
              )}
              <span className="ml-auto inline-flex shrink-0 items-center gap-1 text-muted">
                <kindMeta.Icon className="h-3 w-3" aria-hidden="true" />
                {kindMeta.label}
              </span>
            </div>

            {(total > 0 || status === 'downloading') && (
              <div className="mt-2">
                {renderCell('progress', {
                  job,
                  name,
                  now,
                  expanded,
                  onToggleExpanded: toggleExpanded,
                })}
              </div>
            )}

            <div className="mt-2 flex flex-wrap items-center justify-between gap-x-2 gap-y-1.5">
              <div className="min-w-0 flex-1 font-mono text-[11px] leading-4 text-muted tabular-nums">
                {total > 0 ? (
                  <span>
                    {formatBytes(done)} / {formatBytes(total)}
                  </span>
                ) : status === 'downloading' ? (
                  <span>Fetching metadata…</span>
                ) : null}
                {dlSpeed > 0 && <span className="ml-2 text-ink">↓ {formatSpeed(dlSpeed)}</span>}
                {ulSpeed > 0 && <span className="ml-2 text-go">↑ {formatSpeed(ulSpeed)}</span>}
              </div>
              <RowActions ctl={ctl} large hideDisabled />
            </div>
          </div>
        </div>
      </div>

      {expanded && (
        <div className="border-t border-line/70 bg-[#0a1119] px-3.5 py-3.5">
          <DownloadDetails ctl={ctl} />
        </div>
      )}
    </div>
  );
}

/** Re-render only when the job, column order, queue metadata, or schedule countdown changes. */
function sameRowProps(prev: DownloadRowProps, next: DownloadRowProps): boolean {
  if (prev.columns !== next.columns || prev.queueName !== next.queueName) return false;
  if (
    prev.queues !== next.queues ||
    prev.onMoveQueued !== next.onMoveQueued ||
    prev.onToggleSelected !== next.onToggleSelected ||
    prev.stickyActions !== next.stickyActions ||
    prev.selected !== next.selected ||
    prev.selectionDisabled !== next.selectionDisabled
  ) {
    return false;
  }
  if (
    prev.canMoveUp !== next.canMoveUp ||
    prev.canMoveDown !== next.canMoveDown ||
    prev.reordering !== next.reordering
  ) {
    return false;
  }
  if (prev.job !== next.job && JSON.stringify(prev.job) !== JSON.stringify(next.job)) {
    return false;
  }
  if (next.job.status === 'scheduled' && prev.now !== next.now) {
    return false;
  }
  return true;
}

export const DownloadRow = memo(DownloadRowImpl, sameRowProps);
export const DownloadCard = memo(DownloadCardImpl, sameRowProps);
