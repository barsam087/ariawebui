import { useCallback, useMemo, useState } from 'react';
import { ApiError, api } from './api';
import { ActiveTab } from './components/ActiveTab';
import { AddDownloadForm } from './components/AddDownloadForm';
import { Header } from './components/Header';
import { HistoryTab } from './components/HistoryTab';
import { LoginScreen } from './components/LoginScreen';
import { QueueTab } from './components/QueueTab';
import { SettingsTab } from './components/SettingsTab';
import { ToastProvider, useToast } from './components/Toasts';
import { StoreProvider, useApp } from './store';

type Tab = 'active' | 'queue' | 'history' | 'settings';

const PANEL_ID = 'main-tabpanel';

function Splash() {
  return (
    <div className="flex min-h-screen items-center justify-center px-4">
      <div className="flex items-center gap-3 text-muted">
        <span
          aria-hidden="true"
          className="h-2.5 w-2.5 animate-pulse rounded-full bg-cobalt"
        />
        <span className="font-display text-lg font-semibold tracking-tight text-ink">
          Connecting to AriaWebUI…
        </span>
      </div>
    </div>
  );
}

function Shell() {
  const { state, refresh, logout } = useApp();
  const push = useToast();
  const [tab, setTab] = useState<Tab>('active');
  const [queuePending, setQueuePending] = useState(false);

  const { overview, connected, auth } = state;

  const jobs = useMemo(() => Object.values(state.jobs), [state.jobs]);
  const active = useMemo(
    () => jobs.filter((j) => j.status === 'downloading' || j.status === 'paused'),
    [jobs],
  );
  const queued = useMemo(() => jobs.filter((j) => j.status === 'queued'), [jobs]);
  const scheduled = useMemo(() => jobs.filter((j) => j.status === 'scheduled'), [jobs]);
  const history = useMemo(
    () =>
      jobs.filter(
        (j) => j.status === 'completed' || j.status === 'failed' || j.status === 'canceled',
      ),
    [jobs],
  );

  const setQueuePaused = useCallback(
    async (pause: boolean) => {
      if (queuePending) return;
      setQueuePending(true);
      try {
        await (pause ? api.pauseQueue() : api.resumeQueue());
      } catch (err) {
        const message = err instanceof ApiError ? err.message : 'Network error';
        push(`${pause ? 'Pause' : 'Resume'} queue failed: ${message}`, 'error');
        if (!(err instanceof ApiError && err.status === 401)) void refresh();
      } finally {
        setQueuePending(false);
      }
    },
    [queuePending, push, refresh],
  );

  const openSettings = useCallback(() => {
    setTab('settings');
    window.scrollTo({ top: 0, behavior: 'smooth' });
  }, []);

  if (auth === 'loading') return <Splash />;
  if (auth === 'needsLogin') return <LoginScreen />;

  const tabs: { id: Tab; label: string; count?: number }[] = [
    { id: 'active', label: 'Active', count: active.length },
    { id: 'queue', label: 'Queue', count: queued.length + scheduled.length },
    { id: 'history', label: 'History', count: history.length },
    { id: 'settings', label: 'Settings' },
  ];

  return (
    <div className="min-h-screen">
      <div className="mx-auto max-w-5xl px-3 py-4 sm:px-6 sm:py-7">
        <Header
          overview={overview}
          connected={connected}
          onPauseQueue={() => void setQueuePaused(true)}
          onResumeQueue={() => void setQueuePaused(false)}
          onOpenSettings={openSettings}
          onLogout={() => void logout()}
        />

        {(!connected || overview.queuePaused) && (
          <div className="mt-3 space-y-2">
            {!connected && (
              <div
                role="status"
                className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-[4px] border border-signal/45 bg-[#fff5ee] px-4 py-2.5 text-[13px] leading-5 text-[#7c3412]"
              >
                <span
                  aria-hidden="true"
                  className="inline-block h-2 w-2 shrink-0 animate-pulse rounded-full bg-signal"
                />
                <span>
                  <strong className="font-semibold">Live connection lost.</strong> Trying to
                  reconnect — the view refreshes automatically when the stream is back.
                </span>
              </div>
            )}
            {overview.queuePaused && (
              <div
                role="status"
                className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 rounded-[4px] border border-signal/55 bg-[#fff1e6] px-4 py-2.5 text-[13px] leading-5 text-[#7c3412]"
              >
                <span className="flex items-center gap-2.5">
                  <span
                    aria-hidden="true"
                    className="grid h-5 w-5 shrink-0 place-items-center rounded-full bg-signal text-[10px] font-bold text-white"
                  >
                    ❚❚
                  </span>
                  <span>
                    <strong className="font-semibold">Queue paused.</strong> Running downloads
                    continue; no new job starts until you resume.
                  </span>
                </span>
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  disabled={queuePending}
                  onClick={() => void setQueuePaused(false)}
                >
                  {queuePending ? 'Resuming…' : 'Resume queue'}
                </button>
              </div>
            )}
          </div>
        )}

        <main className="mt-5 space-y-5">
          <AddDownloadForm />

          <section className="rounded-[5px] border border-line bg-sheet shadow-[0_1px_0_rgba(20,34,45,0.04)]">
            <div
              role="tablist"
              aria-label="Downloads and settings"
              className="flex flex-wrap items-center gap-x-1 gap-y-1 border-b border-line px-3 pt-2 sm:px-4"
            >
              {tabs.map((t) => {
                const selected = tab === t.id;
                return (
                  <button
                    key={t.id}
                    id={`tab-${t.id}`}
                    type="button"
                    role="tab"
                    aria-selected={selected}
                    aria-controls={t.id === tab ? PANEL_ID : undefined}
                    onClick={() => setTab(t.id)}
                    className={`relative -mb-px inline-flex cursor-pointer items-center gap-1.5 rounded-t-[3px] border-b-2 px-3.5 py-2.5 text-sm leading-5 font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-cobalt ${
                      selected
                        ? 'border-cobalt text-ink'
                        : 'border-transparent text-muted hover:border-line-strong hover:text-ink'
                    }`}
                  >
                    {t.label}
                    {t.count !== undefined && (
                      <span
                        className={`inline-block min-w-5 rounded-full px-1.5 py-0.5 text-center font-mono text-[11px] leading-4 tabular-nums ${
                          selected ? 'bg-cobalt text-white' : 'bg-mist text-muted'
                        }`}
                      >
                        {t.count}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>

            <div
              id={PANEL_ID}
              role="tabpanel"
              aria-labelledby={`tab-${tab}`}
              className="min-h-[12rem]"
            >
              {tab === 'active' && <ActiveTab jobs={active} />}
              {tab === 'queue' && <QueueTab queued={queued} scheduled={scheduled} />}
              {tab === 'history' && <HistoryTab jobs={history} />}
              {tab === 'settings' && <SettingsTab />}
            </div>
          </section>
        </main>

        <footer className="mt-5 flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-1 pb-2 text-[11px] leading-4 text-muted">
          <span>AriaWebUI — SQLite owns the queue, aria2 does the downloads.</span>
          <span className="font-mono">
            {jobs.length} job{jobs.length === 1 ? '' : 's'} known ·{' '}
            {connected ? 'live updates on' : 'reconnecting'}
          </span>
        </footer>
      </div>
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
