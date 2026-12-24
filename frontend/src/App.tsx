import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  CirclePause,
  Clock3,
  Download,
  EllipsisVertical,
  LoaderCircle,
  Menu,
  PauseCircle,
  Play,
  Plus,
  Square,
  Trash2,
  WifiOff,
} from 'lucide-react';
import { ApiError, api } from './api';
import { AddDownloadForm } from './components/AddDownloadForm';
import { DownloadsTable } from './components/DownloadsTable';
import { Modal } from './components/Modal';
import { QueueManager } from './components/QueueManager';
import { SettingsDialog } from './components/SettingsDialog';
import { Sidebar } from './components/Sidebar';
import { ToastProvider, useToast } from './components/Toasts';
import { toLocalString } from './format';
import { StoreProvider, useApp } from './store';
import type { Queue } from './types';

type Dialog = 'add' | 'settings' | 'queues' | 'clear-completed' | null;

function QueueStatusPill({ queue }: { queue: Queue }) {
  if (queue.paused) {
    return (
      <span className="badge shrink-0 border-signal/30 bg-signal/10 text-signal">
        <PauseCircle className="h-3 w-3" aria-hidden="true" />
        <span className="sr-only sm:not-sr-only">Stopped</span>
      </span>
    );
  }
  if (queue.openNow) {
    return (
      <span className="badge shrink-0 border-go/30 bg-go/10 text-go">
        <LoaderCircle className="h-3 w-3 animate-spin" aria-hidden="true" />
        <span className="sr-only sm:not-sr-only">Running</span>
      </span>
    );
  }
  return (
    <span className="badge shrink-0 border-signal/30 bg-signal/10 text-signal">
      <Clock3 className="h-3 w-3" aria-hidden="true" />
      <span className="sr-only sm:not-sr-only">Closed now</span>
    </span>
  );
}

function Shell() {
  const { state, refresh } = useApp();
  const push = useToast();
  const { overview, connected, queues } = state;

  const [dialog, setDialog] = useState<Dialog>(null);
  const [selectedQueueId, setSelectedQueueId] = useState<string | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [queueMenuOpen, setQueueMenuOpen] = useState(false);
  const queueMenuRef = useRef<HTMLDivElement>(null);
  const [queuePending, setQueuePending] = useState(false);
  const [stopAllPending, setStopAllPending] = useState(false);
  const [globalPending, setGlobalPending] = useState(false);
  const [reorderingQueues, setReorderingQueues] = useState(false);
  const [clearPending, setClearPending] = useState(false);
  const [clearDeleteFiles, setClearDeleteFiles] = useState(false);

  useEffect(() => {
    if (dialog) setQueueMenuOpen(false);
  }, [dialog]);

  // Close the phone overflow menu on outside click or Escape.
  useEffect(() => {
    if (!queueMenuOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      if (queueMenuRef.current && !queueMenuRef.current.contains(e.target as Node)) {
        setQueueMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setQueueMenuOpen(false);
    };
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [queueMenuOpen]);

  const orderedQueues = useMemo(
    () => [...queues].sort((a, b) => a.position - b.position || a.id.localeCompare(b.id)),
    [queues],
  );

  // Pick the default queue first, then the first queue; fall back if the selected one is deleted.
  useEffect(() => {
    if (orderedQueues.length === 0) {
      if (selectedQueueId !== null) setSelectedQueueId(null);
      return;
    }
    if (!selectedQueueId || !orderedQueues.some((q) => q.id === selectedQueueId)) {
      const fallback = orderedQueues.find((q) => q.id === 'default') ?? orderedQueues[0];
      setSelectedQueueId(fallback.id);
    }
  }, [orderedQueues, selectedQueueId]);

  const activeQueue = useMemo(
    () => orderedQueues.find((q) => q.id === selectedQueueId) ?? null,
    [orderedQueues, selectedQueueId],
  );
  const queueNames = useMemo(() => {
    const map: Record<string, string> = {};
    for (const q of queues) map[q.id] = q.name;
    return map;
  }, [queues]);
  const jobs = useMemo(() => {
    const all = Object.values(state.jobs);
    if (!activeQueue) return [];
    return all.filter((j) => j.queueId === activeQueue.id);
  }, [state.jobs, activeQueue]);

  const toggleActiveQueue = useCallback(async () => {
    if (!activeQueue || queuePending) return;
    const stopping = !activeQueue.paused;
    setQueuePending(true);
    try {
      await (stopping ? api.pauseQueueById(activeQueue.id) : api.resumeQueueById(activeQueue.id));
      push(
        stopping
          ? `“${activeQueue.name}” stopped — queued downloads wait unless started individually.`
          : `“${activeQueue.name}” started — queued downloads can now start.`,
        'success',
      );
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`${stopping ? 'Stop' : 'Start'} queue failed: ${message}`, 'error');
      if (!(err instanceof ApiError && err.status === 401)) void refresh();
    } finally {
      setQueuePending(false);
    }
  }, [activeQueue, queuePending, push, refresh]);

  const stopAllInActiveQueue = useCallback(async () => {
    if (!activeQueue || stopAllPending) return;
    setStopAllPending(true);
    try {
      const res = await api.stopAllInQueue(activeQueue.id);
      push(
        res.stopped > 0
          ? `Stopped ${res.stopped} active download${res.stopped === 1 ? '' : 's'} in “${activeQueue.name}” — queue stopped.`
          : `“${activeQueue.name}” stopped — nothing was downloading.`,
        'success',
      );
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`Stop all failed: ${message}`, 'error');
      if (!(err instanceof ApiError && err.status === 401)) void refresh();
    } finally {
      setStopAllPending(false);
    }
  }, [activeQueue, stopAllPending, push, refresh]);

  const reorderQueues = useCallback(
    async (ids: string[]) => {
      if (reorderingQueues) return;
      setReorderingQueues(true);
      try {
        await api.reorderQueues(ids);
      } catch (err) {
        const message = err instanceof ApiError ? err.message : 'Network error';
        push(`Reorder queues failed: ${message}`, 'error');
        if (!(err instanceof ApiError && err.status === 401)) void refresh();
      } finally {
        setReorderingQueues(false);
      }
    },
    [reorderingQueues, push, refresh],
  );

  const completedCount = useMemo(
    () => jobs.filter((j) => j.status === 'completed').length,
    [jobs],
  );
  const activeDownloadCount = useMemo(
    () => jobs.filter((j) => j.status === 'downloading').length,
    [jobs],
  );

  const openClearCompleted = useCallback(() => {
    setClearDeleteFiles(false);
    setDialog('clear-completed');
  }, []);

  const clearCompleted = useCallback(async () => {
    if (!activeQueue || clearPending) return;
    setClearPending(true);
    try {
      const res = await api.clearCompleted(activeQueue.id, clearDeleteFiles);
      const removed = res.removed;
      const files = res.filesDeleted.length;
      if (clearDeleteFiles) {
        push(
          files > 0
            ? `Removed ${removed} completed download${removed === 1 ? '' : 's'} and ${files} file${files === 1 ? '' : 's'}.`
            : `Removed ${removed} completed download${removed === 1 ? '' : 's'}. Files kept on disk (shared with another job, missing, or outside downloads).`,
          files > 0 ? 'success' : 'info',
        );
      } else {
        push(
          `Removed ${removed} completed download${removed === 1 ? '' : 's'}. Files kept on disk.`,
          'success',
        );
      }
      setDialog(null);
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`Clear completed failed: ${message}`, 'error');
      if (!(err instanceof ApiError && err.status === 401)) void refresh();
    } finally {
      setClearPending(false);
    }
  }, [activeQueue, clearPending, clearDeleteFiles, push, refresh]);

  const resumeGlobalQueue = useCallback(async () => {
    if (globalPending) return;
    setGlobalPending(true);
    try {
      await api.resumeQueue();
      push('Global queue resumed.', 'success');
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`Resume global queue failed: ${message}`, 'error');
      if (!(err instanceof ApiError && err.status === 401)) void refresh();
    } finally {
      setGlobalPending(false);
    }
  }, [globalPending, push, refresh]);

  const activeQueueIsPaused = activeQueue?.paused ?? false;

  return (
    <div className="min-h-screen">
      <Sidebar
        overview={overview}
        queues={orderedQueues}
        selectedQueueId={selectedQueueId}
        connected={connected}
        open={sidebarOpen}
        onClose={() => setSidebarOpen(false)}
        onSelectQueue={setSelectedQueueId}
        onAddQueue={() => setDialog('queues')}
        onOpenSettings={() => setDialog('settings')}
        onReorderQueues={(ids) => void reorderQueues(ids)}
        reorderingQueues={reorderingQueues}
      />

      <div className="flex min-h-screen min-w-0 flex-col xl:pl-64">
        <header className="sticky top-0 z-20 border-b border-line bg-[#080c12]/90 backdrop-blur-xl">
          <div className="flex items-center gap-2 px-3 py-2.5 sm:gap-4 sm:px-5 sm:py-3 lg:px-6">
            <button
              type="button"
              className="icon-btn border-line-strong bg-[#0d141d] text-ink xl:hidden"
              aria-label="Open sidebar"
              onClick={() => setSidebarOpen(true)}
            >
              <Menu className="h-4 w-4" aria-hidden="true" />
            </button>

            <div className="min-w-0 flex-1">
              <div className="flex min-w-0 items-center gap-2 sm:gap-2.5">
                <h1 className="truncate font-display text-base leading-6 font-semibold tracking-tight text-ink sm:text-xl sm:leading-7">
                  {activeQueue?.name ?? 'No queue selected'}
                </h1>
                {activeQueue && <QueueStatusPill queue={activeQueue} />}
              </div>
              <p className="mt-0.5 truncate text-[11px] leading-4 text-muted sm:text-xs sm:leading-5">
                {activeQueue ? (
                  <>
                    {activeQueue.stats.active} active · {activeQueue.stats.waiting} waiting
                    <span className="hidden sm:inline">
                      {activeQueue.schedule && activeQueue.nextChangeAt !== null
                        ? ` · next window change ${toLocalString(activeQueue.nextChangeAt, activeQueue.schedule.timezone)}`
                        : ' · always open'}
                    </span>
                  </>
                ) : (
                  <>
                    <span className="sm:hidden">Open the menu to pick a queue.</span>
                    <span className="hidden sm:inline">Create a queue with the + button in the sidebar.</span>
                  </>
                )}
              </p>
            </div>

            {/* Phone: compact icon actions, secondary queue actions in the overflow menu. */}
            <div className="flex shrink-0 items-center gap-1.5 sm:hidden">
              <button
                type="button"
                className={`icon-btn h-9 w-9 border ${
                  activeQueueIsPaused
                    ? 'border-cobalt bg-cobalt text-[#04141a] hover:border-[#67e8f9] hover:bg-[#67e8f9] hover:text-[#04141a]'
                    : 'border-line-strong bg-[#141d29] text-ink'
                }`}
                disabled={!activeQueue || queuePending}
                onClick={() => void toggleActiveQueue()}
                aria-label={activeQueueIsPaused ? 'Start queue' : 'Stop queue'}
                title={activeQueue ? (activeQueueIsPaused ? 'Start the active queue' : 'Stop the active queue') : undefined}
              >
                {queuePending ? (
                  <LoaderCircle className="h-4 w-4 animate-spin" aria-hidden="true" />
                ) : activeQueueIsPaused ? (
                  <Play className="h-4 w-4" aria-hidden="true" />
                ) : (
                  <Square className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </button>
              <button
                type="button"
                className="icon-btn h-9 w-9 border border-cobalt bg-cobalt text-[#04141a] hover:border-[#67e8f9] hover:bg-[#67e8f9] hover:text-[#04141a]"
                onClick={() => setDialog('add')}
                aria-label="Add download"
                title="Add a download to the active queue"
              >
                <Plus className="h-4 w-4" aria-hidden="true" />
              </button>
              <div ref={queueMenuRef} className="relative">
                <button
                  type="button"
                  className="icon-btn h-9 w-9 border border-line-strong bg-[#141d29] text-ink"
                  aria-label="More queue actions"
                  aria-haspopup="true"
                  aria-expanded={queueMenuOpen}
                  onClick={() => setQueueMenuOpen((v) => !v)}
                >
                  <EllipsisVertical className="h-4 w-4" aria-hidden="true" />
                </button>
                {queueMenuOpen && (
                  <div className="absolute top-full right-0 z-30 mt-2 w-56 rounded-xl border border-line-strong bg-[#0d141d] p-1.5 shadow-[0_24px_60px_-12px_rgba(0,0,0,0.9)]">
                    <button
                      type="button"
                      disabled={!activeQueue || completedCount === 0}
                      onClick={() => {
                        setQueueMenuOpen(false);
                        openClearCompleted();
                      }}
                      className="flex w-full cursor-pointer items-center gap-2 rounded-lg px-2.5 py-2 text-left text-xs leading-5 font-medium text-ink-2 transition-colors hover:bg-white/[0.04] hover:text-ink disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-transparent disabled:hover:text-ink-2"
                    >
                      <Trash2 className="h-3.5 w-3.5 shrink-0 text-muted" aria-hidden="true" />
                      Clear completed{completedCount > 0 ? ` (${completedCount})` : ''}
                    </button>
                    <button
                      type="button"
                      disabled={!activeQueue || stopAllPending || (activeDownloadCount === 0 && activeQueueIsPaused)}
                      onClick={() => {
                        setQueueMenuOpen(false);
                        void stopAllInActiveQueue();
                      }}
                      className="flex w-full cursor-pointer items-center gap-2 rounded-lg px-2.5 py-2 text-left text-xs leading-5 font-medium text-ink-2 transition-colors hover:bg-white/[0.04] hover:text-ink disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-transparent disabled:hover:text-ink-2"
                    >
                      {stopAllPending ? (
                        <LoaderCircle className="h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden="true" />
                      ) : (
                        <Square className="h-3.5 w-3.5 shrink-0 text-muted" aria-hidden="true" />
                      )}
                      Stop all{activeDownloadCount > 0 ? ` (${activeDownloadCount})` : ''}
                    </button>
                  </div>
                )}
              </div>
            </div>

            {/* Tablet and desktop: labeled actions stay visible. */}
            <div className="hidden flex-wrap items-center gap-2 sm:flex">
              <button
                type="button"
                className="btn btn-danger"
                disabled={!activeQueue || completedCount === 0}
                onClick={openClearCompleted}
                title={
                  activeQueue
                    ? `Remove completed downloads from “${activeQueue.name}”`
                    : 'No active queue'
                }
              >
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                Clear completed{completedCount > 0 ? ` (${completedCount})` : ''}
              </button>
              <button
                type="button"
                className={`btn ${activeQueueIsPaused ? 'btn-primary' : ''}`}
                disabled={!activeQueue || queuePending}
                onClick={() => void toggleActiveQueue()}
                title={activeQueue ? (activeQueueIsPaused ? 'Start the active queue' : 'Stop the active queue') : undefined}
              >
                {queuePending ? (
                  <LoaderCircle className="h-4 w-4 animate-spin" aria-hidden="true" />
                ) : activeQueueIsPaused ? (
                  <Play className="h-4 w-4" aria-hidden="true" />
                ) : (
                  <Square className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                {queuePending ? 'Updating…' : activeQueueIsPaused ? 'Start queue' : 'Stop queue'}
              </button>
              <button
                type="button"
                className="btn"
                disabled={!activeQueue || stopAllPending || (activeDownloadCount === 0 && activeQueueIsPaused)}
                onClick={() => void stopAllInActiveQueue()}
                title={
                  activeQueue
                    ? `Stop all ${activeDownloadCount > 0 ? `${activeDownloadCount} active ` : ''}downloads in “${activeQueue.name}” instantly and stop the queue`
                    : 'No active queue'
                }
              >
                {stopAllPending ? (
                  <LoaderCircle className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                ) : (
                  <Square className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                {stopAllPending ? 'Stopping…' : `Stop all${activeDownloadCount > 0 ? ` (${activeDownloadCount})` : ''}`}
              </button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => setDialog('add')}
                title="Add a download to the active queue"
              >
                <Plus className="h-4 w-4" aria-hidden="true" />
                Add download
              </button>
            </div>
          </div>
        </header>

        <main className="mx-auto w-full max-w-[1560px] flex-1 px-3 py-3.5 sm:px-5 sm:py-5 lg:px-6">
          {(!connected || overview.queuePaused || activeQueueIsPaused) && (
            <div className="mb-3 space-y-2 sm:mb-4 sm:space-y-2.5">
              {!connected && (
                <div
                  role="status"
                  className="flex items-start gap-2.5 rounded-xl border border-signal/30 bg-signal/[0.07] px-3.5 py-2.5 text-xs leading-5 text-amber-200 sm:gap-3 sm:px-4 sm:py-3 sm:text-[13px]"
                >
                  <WifiOff className="mt-0.5 h-4 w-4 shrink-0 text-signal" aria-hidden="true" />
                  <span>
                    <strong className="font-semibold text-amber-100">Live connection lost.</strong> Reconnecting
                    — the view refreshes automatically when the stream is back.
                  </span>
                </div>
              )}
              {overview.queuePaused && (
                <div
                  role="status"
                  className="flex flex-wrap items-center justify-between gap-2.5 rounded-xl border border-signal/30 bg-signal/[0.07] px-3.5 py-2.5 text-xs leading-5 text-amber-200 sm:gap-3 sm:px-4 sm:py-3 sm:text-[13px]"
                >
                  <span className="flex min-w-0 flex-1 items-start gap-2.5 sm:gap-3">
                    <CirclePause className="mt-0.5 h-4 w-4 shrink-0 text-signal" aria-hidden="true" />
                    <span>
                      <strong className="font-semibold text-amber-100">Global queue paused.</strong> Running
                      downloads continue; no new download starts in any queue until you resume.
                    </span>
                  </span>
                  <button
                    type="button"
                    className="btn btn-sm shrink-0"
                    disabled={globalPending}
                    onClick={() => void resumeGlobalQueue()}
                  >
                    {globalPending ? (
                      <LoaderCircle className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                    ) : (
                      <Play className="h-3.5 w-3.5" aria-hidden="true" />
                    )}
                    {globalPending ? 'Resuming…' : 'Resume all'}
                  </button>
                </div>
              )}
              {activeQueueIsPaused && activeQueue && !overview.queuePaused && (
                <div
                  role="status"
                  className="flex items-start gap-2.5 rounded-xl border border-line-strong bg-white/[0.03] px-3.5 py-2.5 text-xs leading-5 text-ink-2 sm:gap-3 sm:px-4 sm:py-3 sm:text-[13px]"
                >
                  <PauseCircle className="mt-0.5 h-4 w-4 shrink-0 text-signal" aria-hidden="true" />
                  <span>
                    <strong className="font-semibold text-ink">“{activeQueue.name}” is stopped.</strong>{' '}
                    Queued downloads wait until you start the queue, or run any one with its play button.
                  </span>
                </div>
              )}
            </div>
          )}

          <DownloadsTable
            jobs={jobs}
            queues={orderedQueues}
            activeQueue={activeQueue}
            queueNames={queueNames}
            onAddDownload={() => setDialog('add')}
          />

          <footer className="mt-5 flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-1 pb-2 text-[11px] leading-4 text-muted">
            <span>AriaWebUI — SQLite owns the queue, aria2 does the downloads.</span>
            <span className="font-mono tabular-nums">
              {Object.keys(state.jobs).length} download{Object.keys(state.jobs).length === 1 ? '' : 's'} known ·{' '}
              {connected ? 'live updates on' : 'reconnecting'}
            </span>
          </footer>
        </main>
      </div>

      <Modal
        open={dialog === 'add'}
        onClose={() => setDialog(null)}
        title="Add download"
        description={
          activeQueue
            ? `New downloads are added to “${activeQueue.name}” unless you pick another queue.`
            : 'Paste links or upload a torrent / metalink file.'
        }
        icon={<Download className="h-4 w-4" aria-hidden="true" />}
        size="3xl"
      >
        <AddDownloadForm defaultQueueId={activeQueue?.id} embedded />
      </Modal>

      <Modal
        open={dialog === 'clear-completed'}
        onClose={() => {
          if (!clearPending) setDialog(null);
        }}
        title="Clear completed downloads?"
        description={
          activeQueue
            ? `Remove completed downloads from “${activeQueue.name}”. Other downloads are not affected.`
            : undefined
        }
        icon={<Trash2 className="h-4 w-4" aria-hidden="true" />}
        size="md"
      >
        <div className="space-y-4 p-5">
          <p className="text-[13px] leading-5 text-ink-2">
            This will remove{' '}
            <strong className="font-semibold text-ink">
              {completedCount} completed download{completedCount === 1 ? '' : 's'}
            </strong>{' '}
            from {activeQueue ? <strong className="font-semibold text-ink">“{activeQueue.name}”</strong> : 'this queue'}.
            This cannot be undone.
          </p>
          <div className="rounded-lg border border-berry/30 bg-berry/[0.06] px-3.5 py-3">
            <label className="flex cursor-pointer items-center gap-2 text-[13px] leading-5 font-medium text-ink">
              <input
                type="checkbox"
                className="accent-berry"
                checked={clearDeleteFiles}
                onChange={(e) => setClearDeleteFiles(e.target.checked)}
                disabled={clearPending}
              />
              Also delete the files from disk
            </label>
            <p className="mt-1.5 pl-5 text-[11px] leading-4 text-muted">
              Files are only deleted when they are inside the downloads folder and not shared with another
              download.
            </p>
          </div>
          <div className="flex flex-wrap items-center justify-end gap-2">
            <button
              type="button"
              className="btn btn-ghost"
              disabled={clearPending}
              onClick={() => setDialog(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-danger"
              disabled={clearPending || !activeQueue || completedCount === 0}
              onClick={() => void clearCompleted()}
            >
              {clearPending ? (
                <LoaderCircle className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              ) : (
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              {clearPending ? 'Removing…' : 'Remove completed'}
            </button>
          </div>
        </div>
      </Modal>

      <SettingsDialog open={dialog === 'settings'} onClose={() => setDialog(null)} />

      <QueueManager open={dialog === 'queues'} onClose={() => setDialog(null)} />
    </div>
  );
}

export default function App() {
  return (
    <ToastProvider>
      <StoreProvider>
        <Shell />
      </StoreProvider>
    </ToastProvider>
  );
}
