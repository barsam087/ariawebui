import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent } from 'react';
import {
  ArrowUpDown,
  ChevronLeft,
  ChevronRight,
  Columns3,
  GripVertical,
  HardDriveDownload,
  Plus,
  RotateCcw,
} from 'lucide-react';
import { ApiError, api } from '../api';
import {
  COLUMNS,
  DEFAULT_COLUMN_ORDER,
  loadColumnOrder,
  moveColumn,
  saveColumnOrder,
  shiftColumn,
  type ColumnId,
} from '../columns';
import { serverNow } from '../format';
import { QUEUE_SORT_OPTIONS, sortQueueJobs, type QueueSortOption } from '../queueSort';
import { useApp } from '../store';
import type { Job, Queue, Status } from '../types';
import { DownloadRow } from './DownloadRow';
import { useToast } from './Toasts';

const COLUMN_LABEL = Object.fromEntries(COLUMNS.map((c) => [c.id, c.label])) as Record<ColumnId, string>;

const STATUS_RANK: Record<Status, number> = {
  downloading: 0,
  paused: 1,
  queued: 2,
  scheduled: 3,
  failed: 4,
  canceled: 5,
  completed: 6,
};

function sortJobs(jobs: Job[]): Job[] {
  return [...jobs].sort((a, b) => {
    const rank = STATUS_RANK[a.status] - STATUS_RANK[b.status];
    if (rank !== 0) return rank;
    if (a.status === 'scheduled') {
      return (a.scheduledAt ?? 0) - (b.scheduledAt ?? 0) || a.createdAt - b.createdAt;
    }
    if (a.status === 'failed' || a.status === 'canceled' || a.status === 'completed') {
      return (b.finishedAt ?? b.createdAt) - (a.finishedAt ?? a.createdAt) || b.createdAt - a.createdAt;
    }
    return a.position - b.position || (a.startedAt ?? a.createdAt) - (b.startedAt ?? b.createdAt);
  });
}

/** Ticks once a second, but only while a scheduled job is visible. */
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

interface DownloadsTableProps {
  jobs: Job[];
  queues: Queue[];
  activeQueue: Queue | null;
  queueNames: Record<string, string>;
  onAddDownload: () => void;
}

export function DownloadsTable({ jobs, queues, activeQueue, queueNames, onAddDownload }: DownloadsTableProps) {
  const { refresh } = useApp();
  const push = useToast();

  const [columns, setColumns] = useState<ColumnId[]>(() => loadColumnOrder());
  const [dragId, setDragId] = useState<ColumnId | null>(null);
  const [overId, setOverId] = useState<ColumnId | null>(null);
  const [menu, setMenu] = useState<'columns' | 'sort' | null>(null);
  const [reordering, setReordering] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);

  const orderedJobs = useMemo(() => sortJobs(jobs), [jobs]);
  const queuedJobs = useMemo(() => orderedJobs.filter((j) => j.status === 'queued'), [orderedJobs]);
  const queuedIds = useMemo(() => new Set(queuedJobs.map((j) => j.id)), [queuedJobs]);
  const queuedRef = useRef<Job[]>(queuedJobs);
  queuedRef.current = queuedJobs;
  const reorderingRef = useRef(reordering);
  reorderingRef.current = reordering;

  const hasScheduled = useMemo(() => orderedJobs.some((j) => j.status === 'scheduled'), [orderedJobs]);
  const now = useNow(hasScheduled);

  // Close the open popover on outside click or Escape.
  useEffect(() => {
    if (!menu) return;
    const onPointerDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setMenu(null);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setMenu(null);
    };
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [menu]);

  const applyColumnOrder = useCallback((next: ColumnId[]) => {
    setColumns(next);
    saveColumnOrder(next);
  }, []);

  const handleDrop = (target: ColumnId) => {
    const source = dragId;
    setDragId(null);
    setOverId(null);
    if (!source || source === target) return;
    const next = moveColumn(columns, source, target);
    if (next !== columns) applyColumnOrder(next);
  };

  const clearDrag = () => {
    setDragId(null);
    setOverId(null);
  };

  const onDragStart = (e: DragEvent<HTMLTableCellElement>, id: ColumnId) => {
    setDragId(id);
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', id);
  };

  const onDragOver = (e: DragEvent<HTMLTableCellElement>, id: ColumnId) => {
    if (!dragId) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'move';
    if (overId !== id) setOverId(id);
  };

  const moveQueued = useCallback(
    async (jobId: string, delta: -1 | 1) => {
      const queue = queuedRef.current;
      const queueId = activeQueue?.id;
      if (!queueId || reorderingRef.current) return;
      const index = queue.findIndex((j) => j.id === jobId);
      const target = index + delta;
      if (index < 0 || target < 0 || target >= queue.length) return;
      const ids = queue.map((j) => j.id);
      [ids[index], ids[target]] = [ids[target], ids[index]];
      reorderingRef.current = true;
      setReordering(true);
      try {
        await api.reorderQueueJobs(queueId, ids);
      } catch (err) {
        const message = err instanceof ApiError ? err.message : 'Network error';
        push(`Reorder failed: ${message}`, 'error');
        void refresh();
      } finally {
        reorderingRef.current = false;
        setReordering(false);
      }
    },
    [activeQueue?.id, push, refresh],
  );

  const sortQueued = useCallback(
    async (option: QueueSortOption) => {
      const queue = queuedRef.current;
      const queueId = activeQueue?.id;
      setMenu(null);
      if (!queueId || reorderingRef.current || queue.length < 2) return;
      const sorted = sortQueueJobs(queue, option.field, option.direction);
      const ids = sorted.map((j) => j.id);
      if (ids.every((id, index) => id === queue[index].id)) return;
      reorderingRef.current = true;
      setReordering(true);
      try {
        await api.reorderQueueJobs(queueId, ids);
        push(`Queue sorted: ${option.label}.`, 'success');
      } catch (err) {
        const message = err instanceof ApiError ? err.message : 'Network error';
        push(`Sort failed: ${message}`, 'error');
        void refresh();
      } finally {
        reorderingRef.current = false;
        setReordering(false);
      }
    },
    [activeQueue?.id, push, refresh],
  );

  const stickyActions = columns[columns.length - 1] === 'actions';
  const activeQueueName = activeQueue?.name ?? 'this queue';
  const downloading = orderedJobs.filter((j) => j.status === 'downloading').length;
  const waiting = orderedJobs.filter((j) => j.status === 'queued' || j.status === 'scheduled').length;
  const finished = orderedJobs.filter(
    (j) => j.status === 'completed' || j.status === 'failed' || j.status === 'canceled',
  ).length;

  return (
    <section className="panel" aria-label="Downloads">
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-line px-4 py-3.5 sm:px-5">
        <div className="min-w-0">
          <div className="flex flex-wrap items-baseline gap-x-2.5 gap-y-1">
            <h2 className="font-display text-[15px] leading-6 font-semibold tracking-tight text-ink">Downloads</h2>
            <span className="font-mono text-[11px] leading-4 text-muted tabular-nums">
              {orderedJobs.length} total
              {downloading > 0 ? ` · ${downloading} downloading` : ''}
              {waiting > 0 ? ` · ${waiting} waiting` : ''}
              {finished > 0 ? ` · ${finished} finished` : ''}
            </span>
          </div>
          <p className="mt-0.5 text-[11px] leading-4 text-muted">
            Showing <span className="font-medium text-ink-2">{activeQueueName}</span>. Start, stop and inspect
            downloads here.
          </p>
        </div>

        <div ref={menuRef} className="relative flex items-center gap-2">
          <span className="hidden items-center gap-1.5 text-[11px] leading-4 text-muted xl:inline-flex">
            <GripVertical className="h-3.5 w-3.5" aria-hidden="true" />
            Drag headers to reorder
          </span>
          <button
            type="button"
            className={`btn btn-sm ${menu === 'sort' ? 'border-cobalt/50 bg-cobalt/10 text-cobalt' : ''}`}
            aria-haspopup="true"
            aria-expanded={menu === 'sort'}
            disabled={queuedJobs.length < 2 || reordering}
            title={
              queuedJobs.length < 2
                ? 'Add at least two queued downloads to sort the queue'
                : 'Sort queued downloads in this queue'
            }
            onClick={() => setMenu((v) => (v === 'sort' ? null : 'sort'))}
          >
            <ArrowUpDown className="h-3.5 w-3.5" aria-hidden="true" />
            Sort queue
          </button>
          <button
            type="button"
            className={`btn btn-sm ${menu === 'columns' ? 'border-cobalt/50 bg-cobalt/10 text-cobalt' : ''}`}
            aria-haspopup="true"
            aria-expanded={menu === 'columns'}
            onClick={() => setMenu((v) => (v === 'columns' ? null : 'columns'))}
          >
            <Columns3 className="h-3.5 w-3.5" aria-hidden="true" />
            Columns
          </button>

          {menu === 'sort' && (
            <div className="absolute top-full right-0 z-20 mt-2 w-60 rounded-xl border border-line-strong bg-[#0d141d] p-2 shadow-[0_24px_60px_-12px_rgba(0,0,0,0.9)]">
              <div className="px-2 pt-1 pb-2 text-[10px] font-semibold tracking-[0.14em] text-muted uppercase">
                Sort queued downloads
              </div>
              <ul className="space-y-0.5">
                {QUEUE_SORT_OPTIONS.map((option) => (
                  <li key={option.id}>
                    <button
                      type="button"
                      disabled={reordering}
                      onClick={() => void sortQueued(option)}
                      className="flex w-full cursor-pointer items-center rounded-lg px-2 py-1.5 text-left text-xs leading-5 text-ink-2 transition-colors hover:bg-white/[0.04] hover:text-ink focus-visible:outline-2 focus-visible:outline-cobalt disabled:cursor-not-allowed disabled:opacity-40"
                    >
                      {option.label}
                    </button>
                  </li>
                ))}
              </ul>
              <p className="px-2 pt-2 pb-1 text-[10px] leading-4 text-muted">
                Rewrites the dispatch order of {queuedJobs.length} queued download
                {queuedJobs.length === 1 ? '' : 's'} in {activeQueueName}.
              </p>
            </div>
          )}

          {menu === 'columns' && (
            <div className="absolute top-full right-0 z-20 mt-2 w-72 rounded-xl border border-line-strong bg-[#0d141d] p-2 shadow-[0_24px_60px_-12px_rgba(0,0,0,0.9)]">
              <div className="flex items-center justify-between gap-2 px-2 pt-1 pb-2">
                <span className="text-[10px] font-semibold tracking-[0.14em] text-muted uppercase">
                  Column order
                </span>
                <button
                  type="button"
                  className="inline-flex cursor-pointer items-center gap-1 rounded-md px-1.5 py-1 text-[11px] font-medium text-muted transition-colors hover:bg-white/[0.04] hover:text-ink focus-visible:outline-2 focus-visible:outline-cobalt"
                  onClick={() => applyColumnOrder([...DEFAULT_COLUMN_ORDER])}
                >
                  <RotateCcw className="h-3 w-3" aria-hidden="true" />
                  Reset
                </button>
              </div>
              <ul className="space-y-0.5">
                {columns.map((id, index) => {
                  const label = COLUMN_LABEL[id];
                  return (
                    <li
                      key={id}
                      className="flex items-center gap-2 rounded-lg px-2 py-1 text-xs leading-5 text-ink-2 transition-colors hover:bg-white/[0.03]"
                    >
                      <GripVertical className="h-3.5 w-3.5 shrink-0 text-muted/60" aria-hidden="true" />
                      <span className="min-w-0 flex-1 truncate">{label}</span>
                      <button
                        type="button"
                        aria-label={`Move ${label} column left`}
                        title="Move left"
                        disabled={index === 0}
                        onClick={() => applyColumnOrder(shiftColumn(columns, id, -1))}
                        className="grid h-7 w-7 cursor-pointer place-items-center rounded-md border border-transparent text-muted transition-colors hover:border-line-strong hover:bg-mist hover:text-ink focus-visible:outline-2 focus-visible:outline-cobalt disabled:cursor-not-allowed disabled:opacity-25 disabled:hover:border-transparent disabled:hover:bg-transparent"
                      >
                        <ChevronLeft className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                      <button
                        type="button"
                        aria-label={`Move ${label} column right`}
                        title="Move right"
                        disabled={index === columns.length - 1}
                        onClick={() => applyColumnOrder(shiftColumn(columns, id, 1))}
                        className="grid h-7 w-7 cursor-pointer place-items-center rounded-md border border-transparent text-muted transition-colors hover:border-line-strong hover:bg-mist hover:text-ink focus-visible:outline-2 focus-visible:outline-cobalt disabled:cursor-not-allowed disabled:opacity-25 disabled:hover:border-transparent disabled:hover:bg-transparent"
                      >
                        <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    </li>
                  );
                })}
              </ul>
              <p className="px-2 pt-2 pb-1 text-[10px] leading-4 text-muted">
                Drag table headers or use the arrows. Saved in a cookie for this browser.
              </p>
            </div>
          )}
        </div>
      </div>

      <div className={`overflow-x-auto ${orderedJobs.length > 0 ? 'rounded-b-xl' : ''}`}>
        <table className="w-full min-w-[1000px] table-fixed border-collapse text-left">
          <colgroup>
            {columns.map((id) => {
              const width = COLUMNS.find((c) => c.id === id)?.width;
              return <col key={id} style={width ? { width } : undefined} />;
            })}
          </colgroup>
          <thead>
            <tr className="border-b border-line bg-[#0c131c]">
              {columns.map((id) => {
                const label = COLUMN_LABEL[id];
                const isActions = id === 'actions';
                const sticky = isActions && stickyActions;
                return (
                  <th
                    key={id}
                    scope="col"
                    draggable
                    onDragStart={(e) => onDragStart(e, id)}
                    onDragOver={(e) => onDragOver(e, id)}
                    onDrop={(e) => {
                      e.preventDefault();
                      handleDrop(id);
                    }}
                    onDragEnd={clearDrag}
                    title="Drag to reorder column"
                    className={`group cursor-grab px-3 py-2.5 text-[10px] leading-4 font-semibold tracking-[0.13em] text-muted uppercase select-none active:cursor-grabbing ${
                      isActions ? 'text-right' : ''
                    } ${
                      sticky
                        ? 'sticky right-0 z-10 bg-[#0c131c] shadow-[-14px_0_18px_-16px_rgba(0,0,0,0.95)]'
                        : ''
                    } ${dragId === id ? 'opacity-40' : ''} ${overId === id && dragId !== id ? 'drag-over bg-cobalt/[0.04]' : ''}`}
                  >
                    <span
                      className={`inline-flex items-center gap-1.5 whitespace-nowrap ${
                        isActions ? 'flex-row-reverse' : ''
                      }`}
                    >
                      <GripVertical
                        className="h-3 w-3 text-muted/45 transition-opacity group-hover:text-muted"
                        aria-hidden="true"
                      />
                      {label}
                    </span>
                  </th>
                );
              })}
            </tr>
          </thead>
          <tbody>
            {orderedJobs.map((job) => {
              const qIndex = queuedIds.has(job.id) ? queuedJobs.findIndex((j) => j.id === job.id) : -1;
              return (
                <DownloadRow
                  key={job.id}
                  job={job}
                  columns={columns}
                  queues={queues}
                  queueName={queueNames[job.queueId]}
                  now={now}
                  canMoveUp={qIndex > 0}
                  canMoveDown={qIndex >= 0 && qIndex < queuedJobs.length - 1}
                  reordering={reordering}
                  stickyActions={stickyActions}
                  onMoveQueued={moveQueued}
                />
              );
            })}
          </tbody>
        </table>
      </div>

      {orderedJobs.length === 0 && (
        <div className="flex flex-col items-center justify-center px-6 py-16 text-center">
          <span className="grid h-14 w-14 place-items-center rounded-2xl border border-line-strong bg-[#0c131c] text-muted">
            <HardDriveDownload className="h-6 w-6" aria-hidden="true" />
          </span>
          <h3 className="mt-4 font-display text-base font-semibold text-ink">
            No downloads in {activeQueueName}
          </h3>
          <p className="mt-1 max-w-md text-[13px] leading-6 text-muted">
            Paste a magnet link or a direct server link, or upload a .torrent / .metalink file. New
            downloads appear here as soon as they are added.
          </p>
          <button type="button" className="btn btn-primary mt-4" onClick={onAddDownload}>
            <Plus className="h-4 w-4" aria-hidden="true" />
            Add download
          </button>
        </div>
      )}
    </section>
  );
}
