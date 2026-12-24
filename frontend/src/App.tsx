import { useCallback, useEffect, useMemo, useState } from 'react';
import {
  CirclePause,
  Clock3,
  Download,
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
import { LoginScreen } from './components/LoginScreen';
import { Modal } from './components/Modal';
import { QueueManager } from './components/QueueManager';
import { SettingsDialog } from './components/SettingsDialog';
import { Sidebar } from './components/Sidebar';
import { ToastProvider, useToast } from './components/Toasts';
import { toLocalString } from './format';
import { StoreProvider, useApp } from './store';
import type { Queue } from './types';

type Dialog = 'add' | 'settings' | 'queues' | 'clear-completed' | null;

function Splash() {
  return (
    <div className="flex min-h-screen items-center justify-center px-4">
      <div className="flex items-center gap-3 text-muted">
        <LoaderCircle className="h-5 w-5 animate-spin text-cobalt" aria-hidden="true" />
        <span className="font-display text-base font-semibold tracking-tight text-ink">
          Connecting to AriaWebUI…
        </span>
      </div>
    </div>
  );
}

function QueueStatusPill({ queue }: { queue: Queue }) {
  if (queue.paused) {
    return (
      <span className="badge border-signal/30 bg-signal/10 text-signal">
        <PauseCircle className="h-3 w-3" aria-hidden="true" />
        Stopped
      </span>
    );
  }
  if (queue.openNow) {
    return (
      <span className="badge border-go/30 bg-go/10 text-go">
        <LoaderCircle className="h-3 w-3 animate-spin" aria-hidden="true" />
        Running
      </span>
    );
  }
  return (
    <span className="badge border-signal/30 bg-signal/10 text-signal">
      <Clock3 className="h-3 w-3" aria-hidden="true" />
      Closed now
    </span>
  );
}

function Shell() {
  const { state, refresh, logout } = useApp();
  const push = useToast();
  const { overview, connected, auth, queues } = state;

  const [dialog, setDialog] = useState<Dialog>(null);
  const [selectedQueueId, setSelectedQueueId] = useState<string | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [queuePending, setQueuePending] = useState(false);
  const [stopAllPending, setStopAllPending] = useState(false);
  const [globalPending, setGlobalPending] = useState(false);
  const [reorderingQueues, setReorderingQueues] = useState(false);
  const [clearPending, setClearPending] = useState(false);
  const [clearDeleteFiles, setClearDeleteFiles] = useState(false);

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

  if (auth === 'loading') return <Splash />;
  if (auth === 'needsLogin') return <LoginScreen />;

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
        onLogout={() => void logout()}
        onReorderQueues={(ids) => void reorderQueues(ids)}
        reorderingQueues={reorderingQueues}
      />

      <div className="flex min-h-screen min-w-0 flex-col xl:pl-64">
        <header className="sticky top-0 z-20 border-b border-line bg-[#080c12]/85 backdrop-blur-xl">
          <div className="flex flex-wrap items-center gap-x-4 gap-y-3 px-4 py-3 sm:px-5 lg:px-6">
            <button
              type="button"
              className="icon-btn -ml-1.5 border-line-strong bg-[#0d141d] text-ink xl:hidden"
              aria-label="Open sidebar"
              onClick={() => setSidebarOpen(true)}
            >
              <Menu className="h-4 w-4" aria-hidden="true" />
            </button>

            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
                <h1 className="truncate font-display text-xl leading-7 font-semibold tracking-tight text-ink">
                  {activeQueue?.name ?? 'No queue selected'}
                </h1>
                {activeQueue && <QueueStatusPill queue={activeQueue} />}
              </div>
              <p className="mt-0.5 truncate text-xs leading-5 text-muted">
                {activeQueue ? (
                  <>
                    {activeQueue.stats.active} active · {activeQueue.stats.waiting} waiting
                    {activeQueue.schedule && activeQueue.nextChangeAt !== null
                      ? ` · next window change ${toLocalString(activeQueue.nextChangeAt, activeQueue.schedule.timezone)}`
                      : ' · always open'}
                  </>
                ) : (
                  'Create a queue with the + button in the sidebar.'
                )}
              </p>
            </div>

            <div className="flex flex-wrap items-center gap-2">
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

        <main className="mx-auto w-full max-w-[1560px] flex-1 px-4 py-5 sm:px-5 lg:px-6">
          {(!connected || overview.queuePaused || activeQueueIsPaused) && (
            <div className="mb-4 space-y-2.5">
              {!connected && (
                <div
                  role="status"
                  className="flex items-start gap-3 rounded-xl border border-signal/30 bg-signal/[0.07] px-4 py-3 text-[13px] leading-5 text-amber-200"
                >
                  <WifiOff className="mt-0.5 h-4 w-4 shrink-0 text-signal" aria-hidden="true" />
                  <span>
                    <strong className="font-semibold text-amber-100">Live connection lost.</strong> Trying to
                    reconnect — the view refreshes automatically when the stream is back.
                  </span>
                </div>
              )}
              {overview.queuePaused && (
                <div
                  role="status"
                  className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-signal/30 bg-signal/[0.07] px-4 py-3 text-[13px] leading-5 text-amber-200"
                >
                  <span className="flex items-start gap-3">
                    <CirclePause className="mt-0.5 h-4 w-4 shrink-0 text-signal" aria-hidden="true" />
                    <span>
                      <strong className="font-semibold text-amber-100">Global queue paused.</strong> Running
                      downloads continue; no new download starts in any queue until you resume.
                    </span>
                  </span>
                  <button
                    type="button"
                    className="btn btn-sm"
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
              {activeQueueIsPaused && activeQueue && (
                <div
                  role="status"
                  className="flex items-start gap-3 rounded-xl border border-line-strong bg-white/[0.03] px-4 py-3 text-[13px] leading-5 text-ink-2"
                >
                  <PauseCircle className="mt-0.5 h-4 w-4 shrink-0 text-signal" aria-hidden="true" />
                  <span>
                    <strong className="font-semibold text-ink">“{activeQueue.name}” is stopped.</strong> Queued
                    downloads wait until you start the queue, but you can still run any single download
                    with its play button — it only occupies a slot while running.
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
