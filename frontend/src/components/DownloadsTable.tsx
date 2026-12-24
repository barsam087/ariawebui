import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent } from 'react';
import {
  ArrowUpDown,
  Check,
  ChevronLeft,
  ChevronRight,
  Columns3,
  GripVertical,
  HardDriveDownload,
  LoaderCircle,
  Play,
  Plus,
  RotateCcw,
  Square,
  Trash2,
  X,
} from 'lucide-react';
import { ApiError, api } from '../api';
import { mapWithConcurrency, planBulkStart, planBulkStop } from '../bulkActions';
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
import { useMediaQuery } from '../useMediaQuery';
import { DownloadCard, DownloadRow } from './DownloadRow';
import { useToast } from './Toasts';

const COLUMN_LABEL = Object.fromEntries(COLUMNS.map((c) => [c.id, c.label])) as Record<ColumnId, string>;

type BulkAction = 'start' | 'stop' | 'delete';

function isUnauthorized(reason: unknown): boolean {
  return reason instanceof ApiError && reason.status === 401;
}

function errorText(reason: unknown): string {
  return reason instanceof ApiError ? reason.message : 'Network error';
}

/** Count fulfilled calls and remember the first failure from settled results. */
function summarizeOutcomes<T>(outcomes: PromiseSettledResult<T>[]) {
  let ok = 0;
  let firstError: unknown = null;
  let unauthorized = false;
  for (const outcome of outcomes) {
    if (outcome.status === 'fulfilled') {
      ok += 1;
    } else {
      if (firstError === null) firstError = outcome.reason;
      if (isUnauthorized(outcome.reason)) unauthorized = true;
    }
  }
  return { ok, failed: outcomes.length - ok, firstError, unauthorized };
}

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
  const isDesktop = useMediaQuery('(min-width: 1024px)');

  const [columns, setColumns] = useState<ColumnId[]>(() => loadColumnOrder());
  const [dragId, setDragId] = useState<ColumnId | null>(null);
  const [overId, setOverId] = useState<ColumnId | null>(null);
  const [menu, setMenu] = useState<'columns' | 'sort' | null>(null);
  const [reordering, setReordering] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);

  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [bulkPending, setBulkPending] = useState<BulkAction | null>(null);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [bulkDeleteFiles, setBulkDeleteFiles] = useState(false);
  const selectedRef = useRef(selected);
  const lastSelectedIdRef = useRef<string | null>(null);
  const selectAllRef = useRef<HTMLInputElement>(null);
  const bulkPendingRef = useRef(false);
  selectedRef.current = selected;
  bulkPendingRef.current = bulkPending !== null;

  const orderedJobs = useMemo(() => sortJobs(jobs), [jobs]);
  const orderedJobsRef = useRef<Job[]>(orderedJobs);
  orderedJobsRef.current = orderedJobs;
  const queuedJobs = useMemo(() => orderedJobs.filter((j) => j.status === 'queued'), [orderedJobs]);
  const queuedIds = useMemo(() => new Set(queuedJobs.map((j) => j.id)), [queuedJobs]);
  const queuedRef = useRef<Job[]>(queuedJobs);
  queuedRef.current = queuedJobs;
  const reorderingRef = useRef(reordering);
  reorderingRef.current = reordering;

  const hasScheduled = useMemo(() => orderedJobs.some((j) => j.status === 'scheduled'), [orderedJobs]);
  const now = useNow(hasScheduled);

  const selectedJobs = useMemo(
    () => orderedJobs.filter((j) => selected.has(j.id)),
    [orderedJobs, selected],
  );
  const selectedCount = selectedJobs.length;
  const allSelected = orderedJobs.length > 0 && selectedCount === orderedJobs.length;
  const someSelected = selectedCount > 0 && !allSelected;
  const startPlan = useMemo(() => planBulkStart(selectedJobs), [selectedJobs]);
  const stopPlan = useMemo(() => planBulkStop(selectedJobs), [selectedJobs]);
  const bulkBusy = bulkPending !== null;
  const islandOpen = selectedCount > 0;

  // Drop IDs that disappeared (deleted, moved to another queue) or no longer belong to this queue.
  useEffect(() => {
    const visible = new Set(orderedJobs.map((j) => j.id));
    const current = selectedRef.current;
    if ([...current].every((id) => visible.has(id))) return;
    const next = new Set([...current].filter((id) => visible.has(id)));
    selectedRef.current = next;
    setSelected(next);
  }, [orderedJobs]);

  useEffect(() => {
    if (selectedCount === 0) {
      setConfirmingDelete(false);
      setBulkDeleteFiles(false);
    }
  }, [selectedCount]);

  useEffect(() => {
    if (selectAllRef.current) selectAllRef.current.indeterminate = someSelected;
  }, [someSelected, orderedJobs.length]);

  // Keep bottom-right toasts clear of the floating bulk-action island.
  useEffect(() => {
    const root = document.documentElement;
    if (islandOpen) root.dataset.bulkBar = 'open';
    else delete root.dataset.bulkBar;
    return () => {
      delete root.dataset.bulkBar;
    };
  }, [islandOpen]);

  useEffect(() => {
    if (!confirmingDelete) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !bulkPendingRef.current) {
        setConfirmingDelete(false);
        setBulkDeleteFiles(false);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [confirmingDelete]);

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

  const commitSelected = useCallback((next: Set<string>) => {
    selectedRef.current = next;
    setSelected(next);
  }, []);

  const toggleSelected = useCallback(
    (jobId: string, shiftKey: boolean) => {
      if (bulkPendingRef.current) return;
      const jobsNow = orderedJobsRef.current;
      const targetIndex = jobsNow.findIndex((j) => j.id === jobId);
      if (targetIndex < 0) return;
      const current = selectedRef.current;
      const next = new Set(current);
      const anchorId = lastSelectedIdRef.current;
      const anchorIndex = anchorId ? jobsNow.findIndex((j) => j.id === anchorId) : -1;
      if (shiftKey && anchorIndex >= 0) {
        // Apply the checkbox's new state to the whole range from the last anchor.
        const shouldSelect = !current.has(jobId);
        const from = Math.min(anchorIndex, targetIndex);
        const to = Math.max(anchorIndex, targetIndex);
        for (let i = from; i <= to; i += 1) {
          if (shouldSelect) next.add(jobsNow[i].id);
          else next.delete(jobsNow[i].id);
        }
      } else {
        if (current.has(jobId)) next.delete(jobId);
        else next.add(jobId);
        lastSelectedIdRef.current = jobId;
      }
      commitSelected(next);
      setConfirmingDelete(false);
      setBulkDeleteFiles(false);
    },
    [commitSelected],
  );

  const toggleAll = useCallback(() => {
    if (bulkPendingRef.current) return;
    const jobsNow = orderedJobsRef.current;
    const all = jobsNow.length > 0 && jobsNow.every((j) => selectedRef.current.has(j.id));
    lastSelectedIdRef.current = null;
    commitSelected(all ? new Set() : new Set(jobsNow.map((j) => j.id)));
    setConfirmingDelete(false);
    setBulkDeleteFiles(false);
  }, [commitSelected]);

  const clearSelection = useCallback(() => {
    if (bulkPendingRef.current) return;
    lastSelectedIdRef.current = null;
    commitSelected(new Set());
    setConfirmingDelete(false);
    setBulkDeleteFiles(false);
  }, [commitSelected]);

  const bulkStart = async () => {
    if (bulkPendingRef.current || startPlan.length === 0) return;
    bulkPendingRef.current = true;
    setBulkPending('start');
    try {
      const outcomes = await mapWithConcurrency(startPlan, 4, ({ job, action }) =>
        api.action(job.id, action),
      );
      const { ok, failed, firstError, unauthorized } = summarizeOutcomes(outcomes);
      if (failed === 0) {
        push(`Started ${ok} selected download${ok === 1 ? '' : 's'}.`, 'success');
      } else if (ok === 0) {
        push(
          `Start failed for ${failed} selected download${failed === 1 ? '' : 's'}: ${errorText(firstError)}`,
          'error',
        );
      } else {
        push(
          `Started ${ok} of ${outcomes.length} selected downloads. ${failed} failed: ${errorText(firstError)}`,
          'error',
        );
      }
      if (unauthorized) return;
      if (failed > 0) void refresh();
    } finally {
      bulkPendingRef.current = false;
      setBulkPending(null);
    }
  };

  const bulkStop = async () => {
    if (bulkPendingRef.current || stopPlan.length === 0) return;
    bulkPendingRef.current = true;
    setBulkPending('stop');
    try {
      const outcomes = await mapWithConcurrency(stopPlan, 4, ({ job, action }) =>
        api.action(job.id, action),
      );
      const { ok, failed, firstError, unauthorized } = summarizeOutcomes(outcomes);
      if (failed === 0) {
        push(`Stopped ${ok} selected download${ok === 1 ? '' : 's'}.`, 'success');
      } else if (ok === 0) {
        push(
          `Stop failed for ${failed} selected download${failed === 1 ? '' : 's'}: ${errorText(firstError)}`,
          'error',
        );
      } else {
        push(
          `Stopped ${ok} of ${outcomes.length} selected downloads. ${failed} failed: ${errorText(firstError)}`,
          'error',
        );
      }
      if (unauthorized) return;
      if (failed > 0) void refresh();
    } finally {
      bulkPendingRef.current = false;
      setBulkPending(null);
    }
  };

  const bulkDelete = async () => {
    if (bulkPendingRef.current || selectedJobs.length === 0) return;
    const targets = selectedJobs;
    const deleteFiles = bulkDeleteFiles;
    bulkPendingRef.current = true;
    setBulkPending('delete');
    try {
      const outcomes = await mapWithConcurrency(targets, 4, (job) =>
        api.deleteJob(job.id, deleteFiles),
      );
      const removedIds: string[] = [];
      let ok = 0;
      let files = 0;
      let failed = 0;
      let firstError: unknown = null;
      let unauthorized = false;
      outcomes.forEach((outcome, index) => {
        if (outcome.status === 'fulfilled') {
          ok += 1;
          files += outcome.value.filesDeleted.length;
          removedIds.push(targets[index].id);
        } else {
          failed += 1;
          if (firstError === null) firstError = outcome.reason;
          if (isUnauthorized(outcome.reason)) unauthorized = true;
        }
      });

      if (removedIds.length > 0) {
        const removed = new Set(removedIds);
        if (lastSelectedIdRef.current && removed.has(lastSelectedIdRef.current)) {
          lastSelectedIdRef.current = null;
        }
        const next = new Set(selectedRef.current);
        for (const id of removedIds) next.delete(id);
        commitSelected(next);
      }

      if (failed === 0) {
        if (deleteFiles) {
          push(
            files > 0
              ? `Deleted ${ok} selected download${ok === 1 ? '' : 's'} and removed ${files} file${files === 1 ? '' : 's'}.`
              : `Deleted ${ok} selected download${ok === 1 ? '' : 's'}. Files kept on disk (shared with another job, missing, or outside downloads).`,
            files > 0 ? 'success' : 'info',
          );
        } else {
          push(
            `Deleted ${ok} selected download${ok === 1 ? '' : 's'}. Files kept on disk.`,
            'success',
          );
        }
        setConfirmingDelete(false);
        setBulkDeleteFiles(false);
      } else {
        const fileNote = deleteFiles && files > 0 ? ` and removed ${files} file${files === 1 ? '' : 's'}` : '';
        push(
          ok > 0
            ? `Deleted ${ok} of ${targets.length} selected downloads${fileNote}. ${failed} failed: ${errorText(firstError)}`
            : `Delete failed for ${failed} selected download${failed === 1 ? '' : 's'}: ${errorText(firstError)}`,
          'error',
        );
        if (!unauthorized) void refresh();
      }
    } finally {
      bulkPendingRef.current = false;
      setBulkPending(null);
    }
  };

  const stickyActions = columns[columns.length - 1] === 'actions';
  const activeQueueName = activeQueue?.name ?? 'this queue';
  const downloading = orderedJobs.filter((j) => j.status === 'downloading').length;
  const waiting = orderedJobs.filter((j) => j.status === 'queued' || j.status === 'scheduled').length;
  const finished = orderedJobs.filter(
    (j) => j.status === 'completed' || j.status === 'failed' || j.status === 'canceled',
  ).length;

  return (
    <section className={`panel ${islandOpen ? 'mb-28 sm:mb-20' : ''}`} aria-label="Downloads">
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-line px-3.5 py-3 sm:px-5 sm:py-3.5">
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
          <p className="mt-0.5 hidden text-[11px] leading-4 text-muted sm:block">
            Showing <span className="font-medium text-ink-2">{activeQueueName}</span>. Start, stop and inspect
            downloads here.
          </p>
        </div>

        <div ref={menuRef} className="relative ml-auto flex items-center gap-2">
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
            <div className="absolute top-full right-0 z-20 mt-2 w-60 max-w-[calc(100vw-2rem)] rounded-xl border border-line-strong bg-[#0d141d] p-2 shadow-[0_24px_60px_-12px_rgba(0,0,0,0.9)]">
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
            <div className="absolute top-full right-0 z-20 mt-2 w-72 max-w-[calc(100vw-2rem)] rounded-xl border border-line-strong bg-[#0d141d] p-2 shadow-[0_24px_60px_-12px_rgba(0,0,0,0.9)]">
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

      {isDesktop ? (
        <div className={`overflow-x-auto ${orderedJobs.length > 0 ? 'rounded-b-xl' : ''}`}>
          <table className="w-full min-w-[1120px] table-fixed border-collapse text-left">
            <colgroup>
              <col style={{ width: 40 }} />
              {columns.map((id) => {
                const width = COLUMNS.find((c) => c.id === id)?.width;
                return <col key={id} style={width ? { width } : undefined} />;
              })}
            </colgroup>
            <thead>
              <tr className="border-b border-line bg-[#0c131c]">
                <th
                  scope="col"
                  className="sticky left-0 z-10 w-10 bg-[#0c131c] px-2 py-2.5 shadow-[14px_0_18px_-16px_rgba(0,0,0,0.95)]"
                >
                  <span className="flex items-center justify-center">
                    <input
                      ref={selectAllRef}
                      type="checkbox"
                      checked={allSelected}
                      disabled={orderedJobs.length === 0 || bulkBusy}
                      onChange={toggleAll}
                      aria-label={
                        allSelected ? 'Clear selection' : `Select all ${orderedJobs.length} downloads`
                      }
                      title={allSelected ? 'Clear selection' : 'Select all downloads in this queue'}
                      className="h-4 w-4 cursor-pointer accent-cobalt disabled:cursor-not-allowed disabled:opacity-40"
                    />
                  </span>
                </th>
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
                    selected={selected.has(job.id)}
                    selectionDisabled={bulkBusy}
                    onToggleSelected={toggleSelected}
                    onMoveQueued={moveQueued}
                  />
                );
              })}
            </tbody>
          </table>
        </div>
      ) : orderedJobs.length > 0 ? (
        <div className="rounded-b-xl">
          <div className="flex items-center justify-between gap-2 border-b border-line/70 bg-white/[0.015] px-3.5 py-2 text-[11px] leading-4 text-muted">
            <label className="flex cursor-pointer items-center gap-2">
              <input
                ref={selectAllRef}
                type="checkbox"
                checked={allSelected}
                disabled={orderedJobs.length === 0 || bulkBusy}
                onChange={toggleAll}
                aria-label={allSelected ? 'Clear selection' : `Select all ${orderedJobs.length} downloads`}
                className="h-4 w-4 cursor-pointer accent-cobalt disabled:cursor-not-allowed disabled:opacity-40"
              />
              Select all
            </label>
            {selectedCount > 0 && <span className="text-cobalt">{selectedCount} selected</span>}
          </div>
          {orderedJobs.map((job) => {
            const qIndex = queuedIds.has(job.id) ? queuedJobs.findIndex((j) => j.id === job.id) : -1;
            return (
              <DownloadCard
                key={job.id}
                job={job}
                columns={columns}
                queues={queues}
                queueName={queueNames[job.queueId]}
                now={now}
                canMoveUp={qIndex > 0}
                canMoveDown={qIndex >= 0 && qIndex < queuedJobs.length - 1}
                reordering={reordering}
                selected={selected.has(job.id)}
                selectionDisabled={bulkBusy}
                onToggleSelected={toggleSelected}
                onMoveQueued={moveQueued}
              />
            );
          })}
        </div>
      ) : null}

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

      {islandOpen && (
        <div
          role="region"
          aria-label="Bulk actions for selected downloads"
          className="fixed right-3 bottom-3 left-3 z-20 sm:right-6 sm:bottom-6 sm:left-auto"
        >
          {confirmingDelete ? (
            <div className="sheet-in flex w-full max-w-[calc(100vw-1.5rem)] flex-wrap items-center gap-x-2.5 gap-y-2 rounded-2xl border border-berry/40 bg-[#160e15]/95 p-2 pr-2 pl-3 shadow-[0_24px_70px_-12px_rgba(0,0,0,0.95)] ring-1 ring-white/[0.03] backdrop-blur-xl sm:w-auto">
              <span className="grid h-7 w-7 shrink-0 place-items-center rounded-full border border-berry/30 bg-berry/10 text-berry">
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
              </span>
              <div className="min-w-0">
                <div className="text-xs leading-4 font-semibold text-ink">
                  Delete {selectedCount} selected download{selectedCount === 1 ? '' : 's'}?
                </div>
                <label
                  className="mt-1 flex cursor-pointer items-center gap-1.5 text-[11px] leading-4 text-muted"
                  title="Files are only removed when they are inside the downloads folder and not shared with another download."
                >
                  <input
                    type="checkbox"
                    className="h-3.5 w-3.5 cursor-pointer accent-berry disabled:cursor-not-allowed disabled:opacity-40"
                    checked={bulkDeleteFiles}
                    disabled={bulkBusy}
                    onChange={(e) => setBulkDeleteFiles(e.target.checked)}
                  />
                  Also delete files from disk
                </label>
              </div>
              <div className="ml-auto flex w-full items-center gap-1.5 sm:w-auto">
                <button
                  type="button"
                  className="btn btn-sm btn-ghost flex-1 sm:flex-none"
                  disabled={bulkBusy}
                  onClick={() => {
                    setConfirmingDelete(false);
                    setBulkDeleteFiles(false);
                  }}
                >
                  Cancel
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-danger flex-1 whitespace-nowrap sm:flex-none"
                  disabled={bulkBusy}
                  onClick={() => void bulkDelete()}
                >
                  {bulkPending === 'delete' ? (
                    <LoaderCircle className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  ) : (
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  {bulkPending === 'delete' ? 'Deleting…' : 'Delete'}
                </button>
              </div>
            </div>
          ) : (
            <div className="sheet-in flex w-full max-w-[calc(100vw-1.5rem)] flex-wrap items-center gap-x-1.5 gap-y-2 rounded-2xl border border-line-strong bg-[#0d141d]/95 p-2 pl-3 shadow-[0_24px_70px_-12px_rgba(0,0,0,0.95)] ring-1 ring-white/[0.03] backdrop-blur-xl sm:w-auto">
              <div className="mr-1 flex items-center gap-2">
                <span className="grid h-6 w-6 shrink-0 place-items-center rounded-full border border-cobalt/30 bg-cobalt/15 text-cobalt">
                  <Check className="h-3.5 w-3.5" aria-hidden="true" />
                </span>
                <span
                  aria-live="polite"
                  className="text-xs leading-4 font-semibold whitespace-nowrap text-ink tabular-nums"
                >
                  {selectedCount} selected
                </span>
                <button
                  type="button"
                  className="icon-btn h-6 w-6 rounded-md"
                  aria-label="Clear selection"
                  title="Clear selection"
                  disabled={bulkBusy}
                  onClick={clearSelection}
                >
                  <X className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
              </div>
              <span aria-hidden="true" className="hidden h-6 w-px bg-line-strong sm:block" />
              <div className="flex w-full items-center gap-1.5 sm:w-auto">
                <button
                  type="button"
                  disabled={bulkBusy || startPlan.length === 0}
                  onClick={() => void bulkStart()}
                  title={
                    startPlan.length > 0
                      ? `Start ${startPlan.length} selected download${startPlan.length === 1 ? '' : 's'}`
                      : 'Selected downloads are already running or finished'
                  }
                  className="inline-flex h-8 flex-1 cursor-pointer items-center justify-center gap-1.5 rounded-lg border border-go/30 bg-go/10 px-2.5 text-xs leading-4 font-semibold whitespace-nowrap text-go transition-colors hover:border-go/50 hover:bg-go/15 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-go disabled:cursor-not-allowed disabled:opacity-35 disabled:hover:border-go/30 disabled:hover:bg-go/10 sm:flex-none"
                >
                  {bulkPending === 'start' ? (
                    <LoaderCircle className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  ) : (
                    <Play className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  {bulkPending === 'start' ? 'Starting…' : 'Start'}
                </button>
                <button
                  type="button"
                  disabled={bulkBusy || stopPlan.length === 0}
                  onClick={() => void bulkStop()}
                  title={
                    stopPlan.length > 0
                      ? `Stop ${stopPlan.length} selected download${stopPlan.length === 1 ? '' : 's'} (pause running, cancel queued)`
                      : 'Selected downloads have nothing to stop'
                  }
                  className="inline-flex h-8 flex-1 cursor-pointer items-center justify-center gap-1.5 rounded-lg border border-signal/30 bg-signal/10 px-2.5 text-xs leading-4 font-semibold whitespace-nowrap text-signal transition-colors hover:border-signal/50 hover:bg-signal/15 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-signal disabled:cursor-not-allowed disabled:opacity-35 disabled:hover:border-signal/30 disabled:hover:bg-signal/10 sm:flex-none"
                >
                  {bulkPending === 'stop' ? (
                    <LoaderCircle className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  ) : (
                    <Square className="h-3 w-3" aria-hidden="true" />
                  )}
                  {bulkPending === 'stop' ? 'Stopping…' : 'Stop'}
                </button>
                <button
                  type="button"
                  disabled={bulkBusy}
                  onClick={() => {
                    setBulkDeleteFiles(false);
                    setConfirmingDelete(true);
                  }}
                  title={`Delete ${selectedCount} selected download${selectedCount === 1 ? '' : 's'}`}
                  className="inline-flex h-8 flex-1 cursor-pointer items-center justify-center gap-1.5 rounded-lg border border-berry/30 bg-berry/10 px-2.5 text-xs leading-4 font-semibold whitespace-nowrap text-berry transition-colors hover:border-berry/50 hover:bg-berry/15 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-berry disabled:cursor-not-allowed disabled:opacity-35 disabled:hover:border-berry/30 disabled:hover:bg-berry/10 sm:flex-none"
                >
                  <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  Delete
                </button>
              </div>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
