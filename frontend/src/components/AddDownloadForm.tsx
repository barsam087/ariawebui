import { useEffect, useMemo, useRef, useState, type DragEvent, type FormEvent } from 'react';
import { ApiError, api } from '../api';
import { useApp } from '../store';
import {
  epochToLocalInputValue,
  localInputValueToEpoch,
  localTimeZone,
  serverNow,
} from '../format';
import type { CreateJobJson, Repeat } from '../types';
import { useToast } from './Toasts';

type Mode = 'links' | 'file';
type UploadKind = 'torrent' | 'metalink';

interface SchedulePayload {
  scheduledAt?: number;
  repeat?: Repeat;
  timezone?: string;
  error?: string;
}

function detectUploadKind(filename: string): UploadKind | null {
  const lower = filename.toLowerCase();
  if (lower.endsWith('.torrent')) return 'torrent';
  if (lower.endsWith('.metalink') || lower.endsWith('.meta4')) return 'metalink';
  return null;
}

function buildOptions(speedKb: string): { options?: Record<string, unknown>; error?: string } {
  const trimmed = speedKb.trim();
  if (!trimmed) return {};
  const n = Number(trimmed);
  if (!Number.isFinite(n) || n <= 0) {
    return { error: 'Speed limit must be a positive number in KB/s (leave empty for unlimited).' };
  }
  return { options: { maxDownloadLimit: Math.max(1, Math.round(n * 1024)) } };
}

function buildSchedule(startEnabled: boolean, startAt: string, repeat: '' | Repeat): SchedulePayload {
  if (!startEnabled) {
    if (repeat) return { error: 'Tick “Start at” before choosing a repeat.' };
    return {};
  }
  const epoch = localInputValueToEpoch(startAt);
  if (epoch === null) return { error: 'Pick a valid start date and time.' };
  if (repeat && epoch <= serverNow()) {
    return { error: 'A repeating job needs a start time in the future.' };
  }
  return {
    scheduledAt: epoch,
    timezone: localTimeZone(),
    ...(repeat ? { repeat } : {}),
  };
}

function shortLink(line: string): string {
  return line.length > 48 ? `${line.slice(0, 45)}…` : line;
}

export function AddDownloadForm({
  defaultQueueId,
  embedded = false,
}: {
  defaultQueueId?: string;
  /** Inside a dialog the dialog supplies the title and outer frame. */
  embedded?: boolean;
}) {
  const push = useToast();
  const { state } = useApp();
  const queues = useMemo(
    () => [...state.queues].sort((a, b) => a.position - b.position || a.id.localeCompare(b.id)),
    [state.queues],
  );
  const fallbackQueueId = useMemo(() => {
    if (defaultQueueId && queues.some((q) => q.id === defaultQueueId)) return defaultQueueId;
    if (queues.some((q) => q.id === 'default')) return 'default';
    return queues[0]?.id ?? 'default';
  }, [defaultQueueId, queues]);
  const [queueId, setQueueId] = useState(fallbackQueueId);
  const [mode, setMode] = useState<Mode>('links');
  const [text, setText] = useState('');
  const [file, setFile] = useState<File | null>(null);
  const [dragging, setDragging] = useState(false);
  const [dir, setDir] = useState('');
  const [speedKb, setSpeedKb] = useState('');
  const [startEnabled, setStartEnabled] = useState(false);
  const [startAt, setStartAt] = useState('');
  const [repeat, setRepeat] = useState<'' | Repeat>('');
  const [submitting, setSubmitting] = useState(false);
  const fileInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    setQueueId((current) =>
      queues.some((q) => q.id === current) ? current : fallbackQueueId,
    );
  }, [queues, fallbackQueueId]);

  // When the header queue view changes, pre-select that queue in the add form.
  useEffect(() => {
    if (defaultQueueId && queues.some((q) => q.id === defaultQueueId)) {
      setQueueId(defaultQueueId);
    }
  }, [defaultQueueId, queues]);

  const toggleStart = (checked: boolean) => {
    setStartEnabled(checked);
    if (checked && !startAt) {
      setStartAt(epochToLocalInputValue(serverNow() + 600));
    }
    if (!checked) setRepeat('');
  };

  const pickFile = (f: File | null) => {
    if (f && !detectUploadKind(f.name)) {
      push('Unsupported file type. Choose a .torrent or .metalink file.', 'error');
      return;
    }
    setFile(f);
  };

  const onDrop = (e: DragEvent<HTMLLabelElement>) => {
    e.preventDefault();
    setDragging(false);
    const f = e.dataTransfer.files?.[0] ?? null;
    pickFile(f);
  };

  const handleLinksSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (submitting) return;
    const lines = text
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter(Boolean);
    if (lines.length === 0) {
      push('Paste at least one URL or magnet link (one per line).', 'error');
      return;
    }
    const opts = buildOptions(speedKb);
    if (opts.error) {
      push(opts.error, 'error');
      return;
    }
    const sched = buildSchedule(startEnabled, startAt, repeat);
    if (sched.error) {
      push(sched.error, 'error');
      return;
    }
    setSubmitting(true);
    const failedLines: string[] = [];
    const failures: string[] = [];
    let okCount = 0;
    const dirValue = dir.trim();
    for (const line of lines) {
      const kind: 'uri' | 'magnet' = /^magnet:\?/i.test(line) ? 'magnet' : 'uri';
      const body: CreateJobJson = {
        kind,
        uris: [line],
        ...(dirValue ? { dir: dirValue } : {}),
        ...(queueId ? { queueId } : {}),
        ...(opts.options ? { options: opts.options } : {}),
        ...(sched.scheduledAt !== undefined
          ? { scheduledAt: sched.scheduledAt, timezone: sched.timezone }
          : {}),
        ...(sched.repeat ? { repeat: sched.repeat } : {}),
      };
      try {
        await api.createJob(body);
        okCount += 1;
      } catch (err) {
        failedLines.push(line);
        const message = err instanceof ApiError ? err.message : 'network error';
        failures.push(`${shortLink(line)} — ${message}`);
      }
    }
    setSubmitting(false);
    setText(failedLines.join('\n'));
    if (okCount > 0) {
      const scheduled = sched.scheduledAt !== undefined && sched.scheduledAt > serverNow();
      push(
        `${scheduled ? 'Scheduled' : 'Added'} ${okCount} download${okCount === 1 ? '' : 's'}.`,
        'success',
      );
    }
    for (const f of failures.slice(0, 4)) push(f, 'error');
    if (failures.length > 4) push(`…and ${failures.length - 4} more failed.`, 'error');
  };

  const handleFileSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (submitting) return;
    if (!file) {
      push('Choose a .torrent or .metalink file.', 'error');
      return;
    }
    const kind = detectUploadKind(file.name);
    if (!kind) {
      push('Unsupported file type. Use .torrent or .metalink.', 'error');
      return;
    }
    const opts = buildOptions(speedKb);
    if (opts.error) {
      push(opts.error, 'error');
      return;
    }
    const sched = buildSchedule(startEnabled, startAt, repeat);
    if (sched.error) {
      push(sched.error, 'error');
      return;
    }
    const form = new FormData();
    form.append('kind', kind);
    form.append('file', file, file.name);
    const dirValue = dir.trim();
    if (dirValue) form.append('dir', dirValue);
    if (queueId) form.append('queueId', queueId);
    if (opts.options) form.append('options', JSON.stringify(opts.options));
    if (sched.scheduledAt !== undefined) {
      form.append('scheduledAt', String(sched.scheduledAt));
      form.append('timezone', sched.timezone ?? 'UTC');
      if (sched.repeat) form.append('repeat', sched.repeat);
    }
    setSubmitting(true);
    try {
      await api.createUpload(form);
      const scheduled = sched.scheduledAt !== undefined && sched.scheduledAt > serverNow();
      push(`${scheduled ? 'Scheduled' : 'Added'} ${file.name}.`, 'success');
      setFile(null);
      if (fileInputRef.current) fileInputRef.current.value = '';
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'network error';
      push(`Upload failed: ${message}`, 'error');
    } finally {
      setSubmitting(false);
    }
  };

  const tabClass = (m: Mode) =>
    `cursor-pointer border-b-2 px-3 py-2 text-[13px] font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-cobalt ${
      mode === m
        ? 'border-cobalt text-ink'
        : 'border-transparent text-muted hover:border-line-strong hover:text-ink'
    }`;

  return (
    <section className={embedded ? '' : 'rounded-xl border border-line bg-sheet'}>
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 border-b border-line px-4 pt-2 sm:px-5">
        {!embedded && (
          <h2 className="pb-3 font-display text-lg leading-6 font-bold tracking-tight text-ink">
            Add download
          </h2>
        )}
        <div role="tablist" aria-label="Download source" className="flex items-center">
          <button
            type="button"
            role="tab"
            aria-selected={mode === 'links'}
            className={tabClass('links')}
            onClick={() => setMode('links')}
          >
            Links
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={mode === 'file'}
            className={tabClass('file')}
            onClick={() => setMode('file')}
          >
            Torrent / Metalink file
          </button>
        </div>
      </div>

      <form onSubmit={mode === 'links' ? handleLinksSubmit : handleFileSubmit} noValidate>
        <div className="grid gap-x-6 gap-y-4 px-4 py-4 sm:px-5 md:grid-cols-[minmax(0,1fr)_17rem]">
          <div className="min-w-0">
            {mode === 'links' ? (
              <>
                <label className="label" htmlFor="add-links">
                  URLs or magnet links — one per line
                </label>
                <textarea
                  id="add-links"
                  className="field min-h-[7.5rem] resize-y font-mono text-[13px] leading-5"
                  placeholder={
                    'https://example.com/release.iso\nhttps://mirror.example.org/release.iso\nmagnet:?xt=urn:btih:…'
                  }
                  spellCheck={false}
                  value={text}
                  onChange={(e) => setText(e.target.value)}
                  disabled={submitting}
                />
                <p className="mt-1.5 text-xs leading-5 text-muted">
                  Each line becomes its own job. Paste a single line to add one download. Direct links,
                  FTP and magnet links are supported.
                </p>
              </>
            ) : (
              <>
                <span className="label" id="add-file-label">
                  Torrent or metalink file
                </span>
                <label
                  htmlFor="add-file"
                  onDragOver={(e) => {
                    e.preventDefault();
                    setDragging(true);
                  }}
                  onDragLeave={() => setDragging(false)}
                  onDrop={onDrop}
                  className={`flex min-h-[7.5rem] cursor-pointer flex-col items-center justify-center gap-1.5 rounded-[3px] border border-dashed px-4 py-5 text-center transition-colors focus-within:ring-2 focus-within:ring-cobalt/25 ${
                    dragging
                      ? 'border-cobalt bg-cobalt/5'
                      : 'border-line-strong bg-paper hover:border-ink hover:bg-mist/60'
                  }`}
                >
                  <input
                    ref={fileInputRef}
                    id="add-file"
                    type="file"
                    accept=".torrent,.metalink,.meta4,application/x-bittorrent"
                    className="sr-only"
                    disabled={submitting}
                    onChange={(e) => pickFile(e.target.files?.[0] ?? null)}
                  />
                  <span className="font-mono text-[13px] font-semibold text-ink">
                    {file ? file.name : 'Drop a file here or click to browse'}
                  </span>
                  <span className="text-xs leading-5 text-muted">
                    {file
                      ? `${(file.size / 1024).toFixed(1)} KB · ${detectUploadKind(file.name) === 'torrent' ? 'BitTorrent' : 'Metalink'}`
                      : '.torrent or .metalink, up to 10 MB. The type is detected from the extension.'}
                  </span>
                </label>
              </>
            )}
          </div>

          <div className="grid content-start gap-3">
            <div>
              <label className="label" htmlFor="add-queue">
                Queue
              </label>
              <select
                id="add-queue"
                className="field text-[13px]"
                value={queueId}
                onChange={(e) => setQueueId(e.target.value)}
                disabled={submitting}
              >
                {queues.length === 0 && <option value="default">Default</option>}
                {queues.map((q) => (
                  <option key={q.id} value={q.id}>
                    {q.name}
                    {q.paused
                      ? ' (paused)'
                      : !q.openNow
                        ? ' (closed now)'
                        : ''}
                  </option>
                ))}
              </select>
              <p className="mt-1 text-[11px] leading-4 text-muted">
                Jobs start when their queue is open and has a free slot.
              </p>
            </div>

            <div>
              <label className="label" htmlFor="add-dir">
                Folder <span className="font-normal text-muted/80">(inside downloads)</span>
              </label>
              <input
                id="add-dir"
                type="text"
                className="field font-mono text-[13px]"
                placeholder="e.g. movies — empty for root"
                value={dir}
                onChange={(e) => setDir(e.target.value)}
                disabled={submitting}
                autoComplete="off"
                spellCheck={false}
              />
            </div>

            <div>
              <label className="label" htmlFor="add-speed">
                Speed limit <span className="font-normal text-muted/80">(KB/s)</span>
              </label>
              <input
                id="add-speed"
                type="number"
                min={1}
                step={1}
                inputMode="numeric"
                className="field font-mono text-[13px]"
                placeholder="Unlimited"
                value={speedKb}
                onChange={(e) => setSpeedKb(e.target.value)}
                disabled={submitting}
              />
            </div>

            <div className="rounded-[3px] border border-line bg-paper px-3 py-2.5">
              <label className="flex cursor-pointer items-center gap-2 text-[13px] font-semibold text-ink">
                <input
                  type="checkbox"
                  className="accent-cobalt"
                  checked={startEnabled}
                  onChange={(e) => toggleStart(e.target.checked)}
                  disabled={submitting}
                />
                Start at a later time
              </label>
              {startEnabled && (
                <div className="mt-2.5 grid gap-2.5">
                  <div>
                    <label className="label" htmlFor="add-start-at">
                      Start time (local)
                    </label>
                    <input
                      id="add-start-at"
                      type="datetime-local"
                      className="field font-mono text-[13px]"
                      value={startAt}
                      onChange={(e) => setStartAt(e.target.value)}
                      disabled={submitting}
                    />
                  </div>
                  <div>
                    <label className="label" htmlFor="add-repeat">
                      Repeat
                    </label>
                    <select
                      id="add-repeat"
                      className="field text-[13px]"
                      value={repeat}
                      onChange={(e) => setRepeat(e.target.value as '' | Repeat)}
                      disabled={submitting}
                    >
                      <option value="">Once</option>
                      <option value="daily">Daily</option>
                      <option value="weekly">Weekly</option>
                    </select>
                  </div>
                  <p className="text-[11px] leading-4 text-muted">
                    Uses your timezone ({localTimeZone()}). Repeating jobs fire once and reschedule to
                    the next occurrence at the same local time.
                  </p>
                </div>
              )}
            </div>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3 border-t border-line px-4 py-3 sm:px-5">
          <p className="text-xs leading-5 text-muted">
            {mode === 'links'
              ? 'Each line is submitted separately; failed lines stay in the box.'
              : 'The file is stored with the job and handed to aria2 when it starts.'}
          </p>
          <button type="submit" className="btn btn-primary" disabled={submitting}>
            {submitting
              ? mode === 'links'
                ? 'Adding…'
                : 'Uploading…'
              : startEnabled
                ? 'Schedule download'
                : 'Add download'}
          </button>
        </div>
      </form>
    </section>
  );
}
