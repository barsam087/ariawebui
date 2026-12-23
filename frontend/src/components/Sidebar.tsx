import { useMemo, useState, type DragEvent } from 'react';
import {
  ArrowDown,
  ArrowDownUp,
  ArrowUp,
  Clock3,
  LoaderCircle,
  LogOut,
  PauseCircle,
  Plus,
  Settings,
  X,
} from 'lucide-react';
import { formatSpeed } from '../format';
import type { Overview, Queue } from '../types';

interface SidebarProps {
  overview: Overview;
  queues: Queue[];
  selectedQueueId: string | null;
  connected: boolean;
  open: boolean;
  onClose: () => void;
  onSelectQueue: (id: string) => void;
  onAddQueue: () => void;
  onOpenSettings: () => void;
  onLogout: () => void;
  onReorderQueues: (ids: string[]) => void;
  reorderingQueues: boolean;
}

/** A queue is "running" when it is not paused and its window is open now. */
export function isQueueRunning(queue: Queue): boolean {
  return !queue.paused && queue.openNow;
}

function QueueStateIcon({ queue }: { queue: Queue }) {
  if (isQueueRunning(queue)) {
    return (
      <LoaderCircle
        className="h-4 w-4 shrink-0 animate-spin text-cobalt"
        aria-label="Running"
      />
    );
  }
  if (queue.paused) {
    return <PauseCircle className="h-4 w-4 shrink-0 text-signal" aria-label="Stopped" />;
  }
  return <Clock3 className="h-4 w-4 shrink-0 text-signal" aria-label="Outside schedule window" />;
}

export function Sidebar({
  overview,
  queues,
  selectedQueueId,
  connected,
  open,
  onClose,
  onSelectQueue,
  onAddQueue,
  onOpenSettings,
  onLogout,
  onReorderQueues,
  reorderingQueues,
}: SidebarProps) {
  const ordered = useMemo(
    () => [...queues].sort((a, b) => a.position - b.position || a.id.localeCompare(b.id)),
    [queues],
  );
  const [dragId, setDragId] = useState<string | null>(null);

  const moveQueue = (index: number, delta: -1 | 1) => {
    const target = index + delta;
    if (reorderingQueues || target < 0 || target >= ordered.length) return;
    const ids = ordered.map((q) => q.id);
    const [id] = ids.splice(index, 1);
    ids.splice(target, 0, id);
    onReorderQueues(ids);
  };

  const onDragStart = (e: DragEvent<HTMLLIElement>, id: string) => {
    setDragId(id);
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', id);
  };

  const onDragOver = (e: DragEvent<HTMLLIElement>) => {
    if (!dragId) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'move';
  };

  const onDrop = (e: DragEvent<HTMLLIElement>, targetId: string) => {
    e.preventDefault();
    const sourceId = dragId;
    setDragId(null);
    if (!sourceId || sourceId === targetId || reorderingQueues) return;
    const ids = ordered.map((q) => q.id);
    const sourceIndex = ids.indexOf(sourceId);
    if (sourceIndex < 0) return;
    ids.splice(sourceIndex, 1);
    const targetIndex = ids.indexOf(targetId);
    if (targetIndex < 0) return;
    ids.splice(targetIndex, 0, sourceId);
    onReorderQueues(ids);
  };

  return (
    <>
      {open && (
        <button
          type="button"
          aria-label="Close sidebar"
          className="fixed inset-0 z-30 cursor-default bg-black/65 backdrop-blur-sm xl:hidden"
          onClick={onClose}
        />
      )}

      <aside
        aria-label="Sidebar"
        className={`fixed inset-y-0 left-0 z-40 flex w-64 flex-col border-r border-line bg-[#090e15]/95 backdrop-blur-xl transition-transform duration-200 ease-out xl:translate-x-0 ${
          open ? 'translate-x-0' : '-translate-x-full'
        }`}
      >
        <div className="flex items-center gap-3 px-5 pt-5 pb-4">
          <span className="grid h-10 w-10 shrink-0 place-items-center rounded-xl bg-gradient-to-br from-cobalt via-cyan-300 to-emerald-300 text-[#04141a] shadow-[0_8px_24px_-8px_rgba(34,211,238,0.7)]">
            <ArrowDownUp className="h-5 w-5" strokeWidth={2.6} aria-hidden="true" />
          </span>
          <div className="min-w-0 flex-1">
            <div className="font-display text-[17px] leading-5 font-bold tracking-tight text-ink">
              AriaWebUI
            </div>
            <div className="mt-0.5 text-[11px] leading-4 text-muted">Download console</div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close sidebar"
            className="icon-btn -mr-1 xl:hidden"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>

        <div className="mx-4 mb-4 rounded-xl border border-line bg-[#0d141d] p-3.5">
          <div className="mb-2.5 flex items-center justify-between text-[10px] font-semibold tracking-[0.16em] text-muted uppercase">
            <span>Transfer</span>
            <span
              className={`inline-flex items-center gap-1.5 tracking-normal normal-case ${
                connected ? 'text-go' : 'text-signal'
              }`}
            >
              <span
                aria-hidden="true"
                className={`h-1.5 w-1.5 rounded-full ${connected ? 'bg-go' : 'animate-pulse bg-signal'}`}
              />
              {connected ? 'Live' : 'Offline'}
            </span>
          </div>
          <dl className="grid grid-cols-2 gap-2">
            <div className="min-w-0 rounded-lg bg-white/[0.025] px-2 py-2">
              <dt className="flex items-center gap-1.5 text-[11px] leading-4 text-muted">
                <span className="grid h-4 w-4 place-items-center rounded bg-cobalt/15 text-cobalt">
                  <ArrowDown className="h-3 w-3" aria-hidden="true" />
                </span>
                Download
              </dt>
              <dd className="mt-1 truncate font-mono text-[13px] leading-5 font-semibold text-ink tabular-nums">
                {formatSpeed(overview.downloadSpeed)}
              </dd>
            </div>
            <div className="min-w-0 rounded-lg bg-white/[0.025] px-2 py-2">
              <dt className="flex items-center gap-1.5 text-[11px] leading-4 text-muted">
                <span className="grid h-4 w-4 place-items-center rounded bg-go/15 text-go">
                  <ArrowUp className="h-3 w-3" aria-hidden="true" />
                </span>
                Upload
              </dt>
              <dd className="mt-1 truncate font-mono text-[13px] leading-5 font-semibold text-ink tabular-nums">
                {formatSpeed(overview.uploadSpeed)}
              </dd>
            </div>
          </dl>
        </div>

        <div className="flex min-h-0 flex-1 flex-col px-4">
          <div className="mb-2 flex items-center justify-between px-1">
            <h2 className="text-[11px] font-semibold tracking-[0.16em] text-muted uppercase">Queues</h2>
            <button
              type="button"
              onClick={onAddQueue}
              aria-label="Add queue"
              title="Add queue"
              className="grid h-7 w-7 cursor-pointer place-items-center rounded-lg border border-dashed border-line-strong text-muted transition-colors hover:border-cobalt/60 hover:bg-cobalt/10 hover:text-cobalt focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-cobalt"
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>

          <nav aria-label="Queues" className="-mx-1 min-h-0 flex-1 overflow-y-auto px-1 pb-3">
            {ordered.length === 0 ? (
              <p className="rounded-lg border border-dashed border-line px-3 py-4 text-xs leading-5 text-muted">
                No queues loaded yet.
              </p>
            ) : (
              <ul className="space-y-1">
                {ordered.map((q, index) => {
                  const selected = q.id === selectedQueueId;
                  const badge = q.stats.active + q.stats.waiting;
                  const running = isQueueRunning(q);
                  const stateLabel = q.paused ? 'stopped' : running ? 'running' : 'closed now';
                  return (
                    <li
                      key={q.id}
                      draggable={!reorderingQueues}
                      onDragStart={(e) => onDragStart(e, q.id)}
                      onDragOver={onDragOver}
                      onDrop={(e) => onDrop(e, q.id)}
                      onDragEnd={() => setDragId(null)}
                      className={`group flex cursor-grab items-center gap-0.5 rounded-xl border pr-1 transition-colors active:cursor-grabbing ${
                        dragId === q.id ? 'opacity-40' : ''
                      } ${
                        selected
                          ? 'border-cobalt/25 bg-cobalt/[0.09] text-ink'
                          : 'border-transparent text-ink-2 hover:border-line hover:bg-white/[0.035] hover:text-ink'
                      }`}
                    >
                      <button
                        type="button"
                        aria-current={selected ? 'page' : undefined}
                        onClick={() => {
                          onSelectQueue(q.id);
                          onClose();
                        }}
                        title={`${q.name} — ${stateLabel} (drag to reorder)`}
                        className="flex min-w-0 flex-1 cursor-pointer items-center gap-2.5 rounded-[10px] px-2.5 py-2 text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-cobalt"
                      >
                        <QueueStateIcon queue={q} />
                        <span className="min-w-0 flex-1">
                          <span className="block truncate text-[13px] leading-5 font-semibold">{q.name}</span>
                          <span className="block truncate text-[11px] leading-4 text-muted">
                            {q.stats.active} active · {q.stats.waiting} waiting
                          </span>
                        </span>
                        {badge > 0 && (
                          <span
                            className={`inline-flex min-w-5 shrink-0 items-center justify-center rounded-full px-1.5 font-mono text-[10px] leading-4 font-semibold tabular-nums ${
                              selected ? 'bg-cobalt text-[#04141a]' : 'bg-mist text-muted'
                            }`}
                          >
                            {badge}
                          </span>
                        )}
                      </button>
                      <span className="flex shrink-0 flex-col">
                        <button
                          type="button"
                          aria-label={`Move queue ${q.name} earlier`}
                          title="Move queue earlier"
                          disabled={index === 0 || reorderingQueues}
                          onClick={() => moveQueue(index, -1)}
                          className="grid h-4 w-5 cursor-pointer place-items-center rounded text-muted transition-colors hover:bg-mist hover:text-ink focus-visible:outline-2 focus-visible:outline-cobalt disabled:cursor-not-allowed disabled:opacity-25"
                        >
                          <ArrowUp className="h-3 w-3" aria-hidden="true" />
                        </button>
                        <button
                          type="button"
                          aria-label={`Move queue ${q.name} later`}
                          title="Move queue later"
                          disabled={index === ordered.length - 1 || reorderingQueues}
                          onClick={() => moveQueue(index, 1)}
                          className="grid h-4 w-5 cursor-pointer place-items-center rounded text-muted transition-colors hover:bg-mist hover:text-ink focus-visible:outline-2 focus-visible:outline-cobalt disabled:cursor-not-allowed disabled:opacity-25"
                        >
                          <ArrowDown className="h-3 w-3" aria-hidden="true" />
                        </button>
                      </span>
                    </li>
                  );
                })}
              </ul>
            )}
          </nav>
        </div>

        <div className="border-t border-line px-4 py-4">
          <div className="mb-2 flex items-center gap-2 px-2 text-[11px] leading-4 text-muted">
            <span
              aria-hidden="true"
              className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                !connected ? 'animate-pulse bg-signal' : overview.aria2Connected ? 'bg-go' : 'bg-signal'
              }`}
            />
            <span className="truncate">
              {!connected ? 'Reconnecting to live updates…' : overview.aria2Connected ? 'aria2 connected' : 'aria2 offline'}
            </span>
          </div>
          <button
            type="button"
            onClick={onOpenSettings}
            className="flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-2 text-left text-[13px] font-semibold text-ink-2 transition-colors hover:bg-white/[0.045] hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-cobalt"
          >
            <Settings className="h-4 w-4 shrink-0 text-muted" aria-hidden="true" />
            Settings
          </button>
          <button
            type="button"
            onClick={onLogout}
            className="mt-0.5 flex w-full cursor-pointer items-center gap-2.5 rounded-xl px-2.5 py-2 text-left text-[13px] font-semibold text-muted transition-colors hover:bg-berry/10 hover:text-berry focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-cobalt"
          >
            <LogOut className="h-4 w-4 shrink-0" aria-hidden="true" />
            Log out
          </button>
        </div>
      </aside>
    </>
  );
}
