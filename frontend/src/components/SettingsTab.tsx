import { useEffect, useState, type FormEvent } from 'react';
import { ApiError, api } from '../api';
import { useApp } from '../store';
import { useToast } from './Toasts';

interface SettingsForm {
  maxConcurrent: string;
  maxOverallDownloadLimit: string;
  maxOverallUploadLimit: string;
  seedTime: string;
  split: string;
  maxConnectionPerServer: string;
  maxRetries: string;
}

function toForm(s: {
  maxConcurrent: number;
  maxOverallDownloadLimit: number;
  maxOverallUploadLimit: number;
  seedTime: number;
  split: number;
  maxConnectionPerServer: number;
  maxRetries: number;
}): SettingsForm {
  return {
    maxConcurrent: String(s.maxConcurrent),
    maxOverallDownloadLimit: String(s.maxOverallDownloadLimit),
    maxOverallUploadLimit: String(s.maxOverallUploadLimit),
    seedTime: String(s.seedTime),
    split: String(s.split),
    maxConnectionPerServer: String(s.maxConnectionPerServer),
    maxRetries: String(s.maxRetries),
  };
}

function parseWhole(value: string, label: string, min: number): number {
  const trimmed = value.trim();
  if (!/^\d+$/.test(trimmed)) {
    throw new Error(`${label} must be a whole number.`);
  }
  const n = Number(trimmed);
  if (!Number.isSafeInteger(n) || n < min) {
    throw new Error(`${label} must be at least ${min}.`);
  }
  return n;
}

function rateHint(value: string): string {
  const trimmed = value.trim();
  if (!/^\d+$/.test(trimmed)) return '';
  const n = Number(trimmed);
  if (n === 0) return 'Unlimited';
  return `≈ ${(n / 1048576).toFixed(2)} MiB/s · ${(n / 1024).toFixed(0)} KiB/s`;
}

export function SettingsTab() {
  const { state } = useApp();
  const push = useToast();
  const [form, setForm] = useState<SettingsForm | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [confirmRestart, setConfirmRestart] = useState(false);
  const [restarting, setRestarting] = useState(false);

  useEffect(() => {
    let alive = true;
    api
      .settings()
      .then((s) => {
        if (!alive) return;
        setForm(toForm(s));
        setDirty(false);
        setLoadError(null);
      })
      .catch((err) => {
        if (!alive) return;
        setLoadError(err instanceof ApiError ? err.message : 'Could not load settings.');
      });
    return () => {
      alive = false;
    };
  }, []);

  const setField = (key: keyof SettingsForm, value: string) => {
    setForm((prev) => (prev ? { ...prev, [key]: value } : prev));
    setDirty(true);
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!form || saving) return;
    let payload: {
      maxConcurrent: number;
      maxOverallDownloadLimit: number;
      maxOverallUploadLimit: number;
      seedTime: number;
      split: number;
      maxConnectionPerServer: number;
      maxRetries: number;
    };
    try {
      const maxConcurrent = parseWhole(
        form.maxConcurrent || '0',
        'Max concurrent downloads',
        1,
      );
      if (maxConcurrent > 64) {
        throw new Error('Max concurrent downloads must be between 1 and 64.');
      }
      const split = parseWhole(form.split || '0', 'Connections per download', 1);
      if (split > 16) {
        throw new Error('Connections per download must be between 1 and 16.');
      }
      const maxConnectionPerServer = parseWhole(
        form.maxConnectionPerServer || '0',
        'Max connections per server',
        1,
      );
      if (maxConnectionPerServer > 16) {
        throw new Error('Max connections per server must be between 1 and 16.');
      }
      const maxRetries = parseWhole(form.maxRetries || '0', 'Max retries', 0);
      if (maxRetries > 100) {
        throw new Error('Max retries must be between 0 and 100.');
      }
      payload = {
        maxConcurrent,
        maxOverallDownloadLimit: parseWhole(
          form.maxOverallDownloadLimit || '0',
          'Download speed limit',
          0,
        ),
        maxOverallUploadLimit: parseWhole(
          form.maxOverallUploadLimit || '0',
          'Upload speed limit',
          0,
        ),
        seedTime: parseWhole(form.seedTime || '0', 'Seed time', 0),
        split,
        maxConnectionPerServer,
        maxRetries,
      };
    } catch (err) {
      push(err instanceof Error ? err.message : 'Invalid settings.', 'error');
      return;
    }
    setSaving(true);
    try {
      const saved = await api.updateSettings(payload);
      setForm(toForm(saved));
      setDirty(false);
      push('Settings saved and applied to aria2.', 'success');
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`Save failed: ${message}`, 'error');
    } finally {
      setSaving(false);
    }
  };

  const handleRestart = async () => {
    if (restarting) return;
    setRestarting(true);
    try {
      await api.restartAria2();
      setConfirmRestart(false);
      push('aria2 restart requested; downloads resume after reconciliation.', 'success');
    } catch (err) {
      push(`Restart failed: ${err instanceof ApiError ? err.message : 'Network error'}`, 'error');
    } finally {
      setRestarting(false);
    }
  };

  if (loadError) {
    return (
      <div className="px-5 py-10 text-center">
        <p className="text-sm font-semibold text-berry">Could not load settings: {loadError}</p>
        <button type="button" className="btn mt-3" onClick={() => window.location.reload()}>
          Reload page
        </button>
      </div>
    );
  }

  if (!form) {
    return <p className="px-5 py-10 text-center text-sm text-muted">Loading settings…</p>;
  }

  return (
    <form onSubmit={submit} noValidate className="px-4 py-5 sm:px-5">
      <div className="mb-4 flex flex-wrap items-center gap-x-5 gap-y-1 text-xs text-muted">
        <span>
          aria2:{' '}
          <span className={state.overview.aria2Connected ? 'font-semibold text-go' : 'font-semibold text-berry'}>
            {state.overview.aria2Connected ? 'connected' : 'offline'}
          </span>
        </span>
        <span>
          Global queue:{' '}
          <span className={state.overview.queuePaused ? 'font-semibold text-signal' : 'font-semibold text-ink'}>
            {state.overview.queuePaused ? 'paused' : 'running'}
          </span>{' '}
          {state.overview.queuePaused
            ? '(use “Resume all” in the main banner; pausing one queue from the sidebar is separate)'
            : '(pausing a single queue from the sidebar is separate)'}
        </span>
        <span>
          Effective bandwidth limit: ↓{' '}
          <span className="font-mono font-semibold text-ink tabular-nums">
            {state.overview.effectiveDownloadLimit > 0
              ? `${(state.overview.effectiveDownloadLimit / 1048576).toFixed(2)} MiB/s`
              : 'unlimited'}
          </span>{' '}
          ↑{' '}
          <span className="font-mono font-semibold text-ink tabular-nums">
            {state.overview.effectiveUploadLimit > 0
              ? `${(state.overview.effectiveUploadLimit / 1048576).toFixed(2)} MiB/s`
              : 'unlimited'}
          </span>
        </span>
      </div>

      <div className="divide-y divide-line border-y border-line">
        <div className="grid gap-x-8 gap-y-2 py-4 md:grid-cols-[minmax(0,1fr)_15rem] md:items-start">
          <div>
            <label className="mb-0.5 block text-sm font-semibold text-ink" htmlFor="set-max-concurrent">
              Max concurrent downloads
            </label>
            <p className="text-[13px] leading-5 text-muted">
              Global cap on how many jobs may download at once across all queues. Individual queues
              can set a lower cap in the queue manager (+ in the sidebar); the lower of the two effective caps applies. Extra
              queued jobs wait in queue and position order for a free slot. Paused jobs do not hold a
              slot. Pausing the global queue is separate from pausing one queue.
            </p>
          </div>
          <div>
            <input
              id="set-max-concurrent"
              type="number"
              min={1}
              step={1}
              inputMode="numeric"
              className="field font-mono"
              value={form.maxConcurrent}
              onChange={(e) => setField('maxConcurrent', e.target.value)}
              disabled={saving}
            />
            <p className="mt-1 text-xs text-muted">Whole number from 1 to 64.</p>
          </div>
        </div>

        <div className="grid gap-x-8 gap-y-2 py-4 md:grid-cols-[minmax(0,1fr)_15rem] md:items-start">
          <div>
            <label className="mb-0.5 block text-sm font-semibold text-ink" htmlFor="set-split">
              Connections per download
            </label>
            <p className="text-[13px] leading-5 text-muted">
              Number of connections aria2 may use for a single file (aria2{' '}
              <code className="font-mono text-xs">split</code>). Set both this and max
              connections per server above 1 to download files over multiple connections. Queued
              jobs pick up the new value when they start. Per-job options can override it.
            </p>
          </div>
          <div>
            <input
              id="set-split"
              type="number"
              min={1}
              max={16}
              step={1}
              inputMode="numeric"
              className="field font-mono"
              value={form.split}
              onChange={(e) => setField('split', e.target.value)}
              disabled={saving}
            />
            <p className="mt-1 text-xs text-muted">Whole number from 1 to 16.</p>
          </div>
        </div>

        <div className="grid gap-x-8 gap-y-2 py-4 md:grid-cols-[minmax(0,1fr)_15rem] md:items-start">
          <div>
            <label
              className="mb-0.5 block text-sm font-semibold text-ink"
              htmlFor="set-max-per-server"
            >
              Max connections per server
            </label>
            <p className="text-[13px] leading-5 text-muted">
              Maximum connections aria2 may open to one server for a download (aria2{' '}
              <code className="font-mono text-xs">max-connection-per-server</code>). Raise this to
              download over multiple connections; set to 1 to restrict each download to a single
              connection per server. Queued jobs pick up the new value when they start.
            </p>
          </div>
          <div>
            <input
              id="set-max-per-server"
              type="number"
              min={1}
              max={16}
              step={1}
              inputMode="numeric"
              className="field font-mono"
              value={form.maxConnectionPerServer}
              onChange={(e) => setField('maxConnectionPerServer', e.target.value)}
              disabled={saving}
            />
            <p className="mt-1 text-xs text-muted">Whole number from 1 to 16.</p>
          </div>
        </div>

        <div className="grid gap-x-8 gap-y-2 py-4 md:grid-cols-[minmax(0,1fr)_15rem] md:items-start">
          <div>
            <label className="mb-0.5 block text-sm font-semibold text-ink" htmlFor="set-dl-limit">
              Download speed limit — fallback</label>
            <p className="text-[13px] leading-5 text-muted">
              Fallback total download speed across all jobs, in bytes per second. 0 means unlimited.
              Time-of-day bandwidth rules override this while a rule is active; otherwise this value is
              applied to aria2 immediately. aria2's own max-concurrent-downloads stays at 64 so the UI
              owns scheduling.
            </p>
          </div>
          <div>
            <input
              id="set-dl-limit"
              type="number"
              min={0}
              step={1024}
              inputMode="numeric"
              className="field font-mono"
              value={form.maxOverallDownloadLimit}
              onChange={(e) => setField('maxOverallDownloadLimit', e.target.value)}
              disabled={saving}
            />
            <p className="mt-1 text-xs text-muted">
              bytes/s · {rateHint(form.maxOverallDownloadLimit) || '0 = unlimited'}
            </p>
          </div>
        </div>

        <div className="grid gap-x-8 gap-y-2 py-4 md:grid-cols-[minmax(0,1fr)_15rem] md:items-start">
          <div>
            <label className="mb-0.5 block text-sm font-semibold text-ink" htmlFor="set-ul-limit">
              Upload speed limit — fallback</label>
            <p className="text-[13px] leading-5 text-muted">
              Fallback total upload speed for seeding and BT traffic, in bytes per second. 0 means
              unlimited. Bandwidth rules override this during their window; otherwise this value applies
              immediately.
            </p>
          </div>
          <div>
            <input
              id="set-ul-limit"
              type="number"
              min={0}
              step={1024}
              inputMode="numeric"
              className="field font-mono"
              value={form.maxOverallUploadLimit}
              onChange={(e) => setField('maxOverallUploadLimit', e.target.value)}
              disabled={saving}
            />
            <p className="mt-1 text-xs text-muted">
              bytes/s · {rateHint(form.maxOverallUploadLimit) || '0 = unlimited'}
            </p>
          </div>
        </div>

        <div className="grid gap-x-8 gap-y-2 py-4 md:grid-cols-[minmax(0,1fr)_15rem] md:items-start">
          <div>
            <label className="mb-0.5 block text-sm font-semibold text-ink" htmlFor="set-seed-time">
              Seed time
            </label>
            <p className="text-[13px] leading-5 text-muted">
              How long aria2 keeps seeding a completed torrent, in minutes. 0 stops seeding as soon as
              the torrent completes.
            </p>
          </div>
          <div>
            <input
              id="set-seed-time"
              type="number"
              min={0}
              step={1}
              inputMode="numeric"
              className="field font-mono"
              value={form.seedTime}
              onChange={(e) => setField('seedTime', e.target.value)}
              disabled={saving}
            />
            <p className="mt-1 text-xs text-muted">minutes · 0 = no seeding</p>
          </div>
        </div>

        <div className="grid gap-x-8 gap-y-2 py-4 md:grid-cols-[minmax(0,1fr)_15rem] md:items-start">
          <div>
            <label className="mb-0.5 block text-sm font-semibold text-ink" htmlFor="set-max-retries">
              Max retries
            </label>
            <p className="text-[13px] leading-5 text-muted">
              Automatic retries for failed or stalled downloads. A download is treated as
              stalled after 60 seconds active with zero download speed. Each retry re-submits
              the job at the end of its queue; manual Retry resets the counter.
            </p>
          </div>
          <div>
            <input
              id="set-max-retries"
              type="number"
              min={0}
              max={100}
              step={1}
              inputMode="numeric"
              className="field font-mono"
              value={form.maxRetries}
              onChange={(e) => setField('maxRetries', e.target.value)}
              disabled={saving}
            />
            <p className="mt-1 text-xs text-muted">0 = no automatic retries</p>
          </div>
        </div>
      </div>

      <div className="mt-4 flex flex-wrap items-center justify-between gap-3 rounded-lg border border-line px-4 py-3">
        <div>
          <p className="text-sm font-semibold text-ink">Restart aria2</p>
          <p className="text-xs leading-5 text-muted">
            Gracefully stops and respawns the aria2 process. Active downloads pause briefly and
            resume automatically; saved settings are re-applied.
          </p>
        </div>
        {confirmRestart ? (
          <div className="flex items-center gap-2">
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={restarting}
              onClick={() => void handleRestart()}
            >
              {restarting ? 'Restarting…' : 'Confirm restart'}
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={restarting}
              onClick={() => setConfirmRestart(false)}
            >
              Cancel
            </button>
          </div>
        ) : (
          <button
            type="button"
            className="btn"
            disabled={restarting}
            onClick={() => setConfirmRestart(true)}
          >
            Restart aria2
          </button>
        )}
      </div>

      <div className="mt-4 flex flex-wrap items-center justify-between gap-3">
        <p className="text-xs leading-5 text-muted">
          Saved to SQLite and re-applied to aria2 on startup and after every restart.
        </p>
        <div className="flex items-center gap-2">
          {dirty && <span className="text-xs font-medium text-signal">Unsaved changes</span>}
          <button
            type="button"
            className="btn"
            disabled={saving || !dirty}
            onClick={() => {
              setDirty(false);
              setLoadError(null);
              api
                .settings()
                .then((s) => setForm(toForm(s)))
                .catch((err) =>
                  push(
                    `Reload failed: ${err instanceof ApiError ? err.message : 'network error'}`,
                    'error',
                  ),
                );
            }}
          >
            Reset
          </button>
          <button type="submit" className="btn btn-primary" disabled={saving || !dirty}>
            {saving ? 'Saving…' : 'Save settings'}
          </button>
        </div>
      </div>
    </form>
  );
}
