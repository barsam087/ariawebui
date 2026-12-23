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

type Dialog = 'add' | 'settings' | 'queues' | null;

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
  const [globalPending, setGlobalPending] = useState(false);
  const [reorderingQueues, setReorderingQueues] = useState(false);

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
