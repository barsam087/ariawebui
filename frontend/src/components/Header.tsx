import type { Overview, Queue } from '../types';
import { formatSpeed } from '../format';

interface HeaderProps {
  overview: Overview;
  connected: boolean;
  queues: Queue[];
  selectedQueueId: string;
  onSelectQueue: (id: string) => void;
  onManageQueues: () => void;
  onPauseQueue: () => void;
  onResumeQueue: () => void;
  onOpenSettings: () => void;
  onLogout: () => void;
}

function ArrowMark() {
  return (
    <svg viewBox="0 0 32 32" aria-hidden="true" className="h-9 w-9 shrink-0">
      <rect width="32" height="32" rx="5" fill="#213847" />
      <path
        d="M7 11h13l-3.2-3.2M20 11l-3.2 3.2M25 21H12l3.2 3.2M12 21l3.2-3.2"
        stroke="#f6f8fa"
        strokeWidth="2.2"
        fill="none"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <circle cx="23" cy="11" r="2.7" fill="#e5672a" />
    </svg>
  );
}

export function Header({
  overview,
  connected,
  queues,
  selectedQueueId,
  onSelectQueue,
  onManageQueues,
  onPauseQueue,
  onResumeQueue,
  onOpenSettings,
  onLogout,
}: HeaderProps) {
  return (
    <header className="sheet-in rounded-t-[5px] border border-ink bg-ink px-5 py-4 text-paper sm:px-7 sm:py-5">
      <div className="flex flex-wrap items-center justify-between gap-x-8 gap-y-4">
        <div className="flex min-w-0 items-center gap-3">
          <ArrowMark />
          <div className="min-w-0">
            <h1 className="font-display text-[26px] leading-none font-bold tracking-[-0.01em] sm:text-[30px]">
              AriaWebUI
            </h1>
            <p className="mt-1.5 text-[13px] leading-4 text-paper/65">
              Queue, schedule and watch your downloads.
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-x-5 gap-y-3">
          <div className="flex items-center gap-2" title="Overall download speed">
            <span className="grid h-6 w-6 place-items-center rounded-[3px] bg-cobalt text-[13px] font-bold text-white">
              ↓
            </span>
            <div>
              <div className="font-mono text-[17px] leading-5 font-semibold tabular-nums">
                {formatSpeed(overview.downloadSpeed)}
              </div>
              <div className="text-[11px] leading-3 text-paper/55">downloading</div>
            </div>
          </div>
          <div className="flex items-center gap-2" title="Overall upload speed">
            <span className="grid h-6 w-6 place-items-center rounded-[3px] bg-ink-2 text-[13px] font-bold text-paper">
              ↑
            </span>
            <div>
              <div className="font-mono text-[17px] leading-5 font-semibold tabular-nums">
                {formatSpeed(overview.uploadSpeed)}
              </div>
              <div className="text-[11px] leading-3 text-paper/55">seeding / upload</div>
            </div>
          </div>
          <div className="flex items-center gap-2 border-l border-paper/15 pl-5">
            <span
              className={`inline-block h-2 w-2 rounded-full ${
                connected ? 'bg-[#4fd1a5]' : 'bg-signal'
              }`}
              aria-hidden="true"
            />
            <span className="text-xs leading-4 text-paper/70">
              {connected ? 'Live' : 'Reconnecting…'}
            </span>
            {!overview.aria2Connected && (
              <span className="ml-1 rounded-[3px] bg-signal/20 px-1.5 py-0.5 text-[11px] font-semibold text-[#ffc6a8]">
                aria2 offline
              </span>
            )}
          </div>
        </div>
      </div>

      <div className="mt-4 flex flex-wrap items-center gap-x-2 gap-y-2 border-t border-paper/12 pt-3">
        <span className="mr-1 text-[11px] leading-4 font-semibold tracking-wide text-paper/50 uppercase">
          Queue view
        </span>
        <button
          type="button"
          aria-pressed={selectedQueueId === 'all'}
          onClick={() => onSelectQueue('all')}
          className={`inline-flex cursor-pointer items-center gap-1.5 rounded-[3px] border px-2.5 py-1 text-xs font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-paper ${
            selectedQueueId === 'all'
              ? 'border-paper bg-paper text-ink'
              : 'border-paper/20 bg-transparent text-paper/75 hover:border-paper/55 hover:text-paper'
          }`}
        >
          All
          <span
            className={`inline-block rounded-full px-1.5 font-mono text-[10px] leading-4 tabular-nums ${
              selectedQueueId === 'all' ? 'bg-cobalt text-white' : 'bg-paper/15 text-paper/80'
            }`}
          >
            {overview.active + overview.waiting}
          </span>
        </button>
        {queues.map((q) => {
          const selected = selectedQueueId === q.id;
          const badge = q.stats.active + q.stats.waiting;
          return (
            <button
              key={q.id}
              type="button"
              aria-pressed={selected}
              onClick={() => onSelectQueue(q.id)}
              title={
                q.paused
                  ? 'Paused queue'
                  : q.openNow
                    ? 'Open now'
                    : 'Outside its schedule window'
              }
              className={`inline-flex cursor-pointer items-center gap-1.5 rounded-[3px] border px-2.5 py-1 text-xs font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-paper ${
                selected
                  ? 'border-paper bg-paper text-ink'
                  : 'border-paper/20 bg-transparent text-paper/75 hover:border-paper/55 hover:text-paper'
              }`}
            >
              {!q.openNow && (
                <span
                  aria-hidden="true"
                  className={`inline-block h-1.5 w-1.5 rounded-full ${q.paused ? 'bg-signal' : 'bg-[#ffc6a8]'}`}
                />
              )}
              <span className="max-w-[10rem] truncate">{q.name}</span>
              <span
                className={`inline-block rounded-full px-1.5 font-mono text-[10px] leading-4 tabular-nums ${
                  selected ? 'bg-cobalt text-white' : 'bg-paper/15 text-paper/80'
                }`}
              >
                {badge}
              </span>
            </button>
          );
        })}
        <button
          type="button"
          onClick={onManageQueues}
          className="inline-flex cursor-pointer items-center gap-1 rounded-[3px] border border-dashed border-paper/30 px-2.5 py-1 text-xs font-semibold text-paper/75 transition-colors hover:border-paper/65 hover:text-paper focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-paper"
        >
          Manage queues
        </button>
      </div>

      <div className="mt-4 flex flex-wrap items-center justify-between gap-3 border-t border-paper/12 pt-3">
        <div className="flex flex-wrap items-center gap-x-5 gap-y-1 text-[13px] text-paper/70">
          <span>
            <span className="font-mono font-semibold text-paper tabular-nums">{overview.active}</span>{' '}
            active
          </span>
          <span>
            <span className="font-mono font-semibold text-paper tabular-nums">{overview.waiting}</span>{' '}
            waiting
          </span>
          <span>
            <span className="font-mono font-semibold text-paper tabular-nums">{overview.stopped}</span>{' '}
            finished
          </span>
          <span
            className="text-xs text-paper/65"
            title="Effective global bandwidth limits (time rules or Settings fallback)"
          >
            limit ↓{' '}
            <span className="font-mono text-paper/90 tabular-nums">
              {overview.effectiveDownloadLimit > 0
                ? formatSpeed(overview.effectiveDownloadLimit)
                : '∞'}
            </span>{' '}
            ↑{' '}
            <span className="font-mono text-paper/90 tabular-nums">
              {overview.effectiveUploadLimit > 0
                ? formatSpeed(overview.effectiveUploadLimit)
                : '∞'}
            </span>
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {overview.queuePaused ? (
            <button
              type="button"
              onClick={onResumeQueue}
              className="inline-flex cursor-pointer items-center gap-2 rounded-[3px] border border-signal bg-signal px-3 py-1.5 text-[13px] font-semibold text-white transition-colors hover:bg-[#c9541d] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-paper"
            >
              <span aria-hidden="true">▶</span> Resume queue
            </button>
          ) : (
            <button
              type="button"
              onClick={onPauseQueue}
              className="inline-flex cursor-pointer items-center gap-2 rounded-[3px] border border-paper/25 bg-transparent px-3 py-1.5 text-[13px] font-semibold text-paper transition-colors hover:border-paper/60 hover:bg-paper/10 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-paper"
            >
              <span aria-hidden="true">❚❚</span> Pause queue
            </button>
          )}
          <button
            type="button"
            onClick={onOpenSettings}
            className="inline-flex cursor-pointer items-center gap-1.5 rounded-[3px] border border-paper/25 bg-transparent px-3 py-1.5 text-[13px] font-semibold text-paper transition-colors hover:border-paper/60 hover:bg-paper/10 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-paper"
          >
            <svg viewBox="0 0 20 20" aria-hidden="true" className="h-3.5 w-3.5 fill-current">
              <path d="M8.4 1.5h3.2l.5 2.2c.5.2 1 .5 1.4.8l2.1-.9 1.6 2.8-1.7 1.5c.1.3.1.7.1 1.1s0 .8-.1 1.1l1.7 1.5-1.6 2.8-2.1-.9c-.4.3-.9.6-1.4.8l-.5 2.2H8.4l-.5-2.2c-.5-.2-1-.5-1.4-.8l-2.1.9-1.6-2.8 1.7-1.5C4.4 10.8 4.4 10.4 4.4 10s0-.8.1-1.1L2.8 7.4l1.6-2.8 2.1.9c.4-.3.9-.6 1.4-.8l.5-2.2ZM10 7.2A2.8 2.8 0 1 0 10 12.8 2.8 2.8 0 0 0 10 7.2Z" />
            </svg>
            Settings
          </button>
          <button
            type="button"
            onClick={onLogout}
            className="cursor-pointer rounded-[3px] px-2 py-1.5 text-[13px] font-semibold text-paper/60 transition-colors hover:text-paper focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-paper"
          >
            Sign out
          </button>
        </div>
      </div>
    </header>
  );
}
