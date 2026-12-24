import { useCallback, useEffect, useMemo, useState, type FormEvent } from 'react';
import { ApiError, api } from '../api';
import { formatSpeed, formatWindow, minutesToTime, timeToMinutes } from '../format';
import { useApp } from '../store';
import type { EffectiveLimits, SpeedRule } from '../types';
import {
  ScheduleFields,
  TimezoneDatalist,
  defaultScheduleDraft,
  type ScheduleDraft,
} from './ScheduleFields';
import { useToast } from './Toasts';

function limitToKb(limit: number): string {
  if (limit <= 0) return '0';
  const kb = limit / 1024;
  return Number.isInteger(kb) ? String(kb) : kb.toFixed(2);
}

function parseKbToBytes(value: string, label: string): { bytes?: number; error?: string } {
  const trimmed = value.trim() || '0';
  const n = Number(trimmed);
  if (!Number.isFinite(n) || n < 0) {
    return { error: `${label} must be a non-negative number (0 = unlimited).` };
  }
  return { bytes: Math.round(n * 1024) };
}

function draftFromRule(rule: SpeedRule): ScheduleDraft {
  return {
    start: minutesToTime(rule.startMinute),
    end: minutesToTime(rule.endMinute),
    days: [...rule.days],
    timezone: rule.timezone,
  };
}

interface ScheduleDraftResult {
  startMinute?: number;
  endMinute?: number;
  days?: number[];
  timezone?: string;
  error?: string;
}

function scheduleFromDraft(draft: ScheduleDraft): ScheduleDraftResult {
  const startMinute = timeToMinutes(draft.start);
  const endMinute = timeToMinutes(draft.end);
  if (startMinute === null || endMinute === null) {
    return { error: 'Use HH:MM times (00:00–24:00, e.g. 09:00 and 17:00).' };
  }
  if (startMinute === endMinute) {
    return { error: 'Start and end time must differ.' };
  }
  if (draft.days.length === 0) {
    return { error: 'Pick at least one day.' };
  }
  return {
    startMinute,
    endMinute,
    days: [...draft.days].sort((a, b) => a - b),
    timezone: draft.timezone.trim() || 'UTC',
  };
}

const DAY_PRESETS: { label: string; days: number[] }[] = [
  { label: 'Every day', days: [0, 1, 2, 3, 4, 5, 6] },
  { label: 'Weekdays', days: [1, 2, 3, 4, 5] },
  { label: 'Weekends', days: [0, 6] },
];

export function BandwidthTab() {
  const { state, refresh } = useApp();
  const push = useToast();
  const overview = state.overview;

  const [rules, setRules] = useState<SpeedRule[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [active, setActive] = useState<EffectiveLimits | null>(null);
  const [pending, setPending] = useState<string | null>(null);

  // Create form state.
  const [name, setName] = useState('');
  const [dlKb, setDlKb] = useState('1024');
  const [ulKb, setUlKb] = useState('0');
  const [stopDl, setStopDl] = useState(false);
  const [schedule, setSchedule] = useState<ScheduleDraft>(() => {
    const d = defaultScheduleDraft();
    return { ...d, start: '09:00', end: '17:00' };
  });
  const [creating, setCreating] = useState(false);

  // Inline edit state.
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editName, setEditName] = useState('');
  const [editDlKb, setEditDlKb] = useState('0');
  const [editUlKb, setEditUlKb] = useState('0');
  const [editStopDl, setEditStopDl] = useState(false);
  const [editSchedule, setEditSchedule] = useState<ScheduleDraft>(() => defaultScheduleDraft());

  const reload = useCallback(async () => {
    try {
      const list = await api.speedRules();
      setRules(list);
      setLoadError(null);
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      setLoadError(message);
    }
  }, []);

  useEffect(() => {
    let alive = true;
    api
      .speedRules()
      .then((list) => {
        if (!alive) return;
        setRules(list);
        setLoadError(null);
      })
      .catch((err) => {
        if (!alive) return;
        setLoadError(err instanceof ApiError ? err.message : 'Could not load bandwidth rules.');
      });
    return () => {
      alive = false;
    };
  }, []);

  // Event-driven refresh of the active rule badge: rules edit or a boundary
  // changes the overview's effective limits (pushed over SSE stats).
  useEffect(() => {
    let alive = true;
    api
      .activeSpeedRule()
      .then((limits) => {
        if (alive) setActive(limits);
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [rules, overview.effectiveDownloadLimit, overview.effectiveUploadLimit]);

  const ordered = useMemo(
    () => (rules ? [...rules].sort((a, b) => a.position - b.position || a.id.localeCompare(b.id)) : []),
    [rules],
  );

  const activeRule = useMemo(
    () => (active?.ruleId ? ordered.find((r) => r.id === active.ruleId) ?? null : null),
    [active, ordered],
  );

  const run = async (key: string, label: string, fn: () => Promise<unknown>): Promise<boolean> => {
    if (pending) return false;
    setPending(key);
    try {
      await fn();
      return true;
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`${label}: ${message}`, 'error');
      if (!(err instanceof ApiError && err.status === 401)) void refresh();
      return false;
    } finally {
      setPending(null);
    }
  };

  const create = async (e: FormEvent) => {
    e.preventDefault();
    if (creating) return;
    const trimmed = name.trim();
    if (!trimmed) {
      push('Rule name must not be empty.', 'error');
      return;
    }
    const sched = scheduleFromDraft(schedule);
    if (sched.error) {
      push(sched.error, 'error');
      return;
    }
    const dl = stopDl ? { bytes: 0 } : parseKbToBytes(dlKb, 'Download limit');
    const ul = stopDl ? { bytes: 0 } : parseKbToBytes(ulKb, 'Upload limit');
    if (dl.error || ul.error) {
      push(dl.error ?? ul.error ?? 'Invalid limits.', 'error');
      return;
    }
    setCreating(true);
    try {
      await api.createSpeedRule({
        name: trimmed,
        startMinute: sched.startMinute ?? 0,
        endMinute: sched.endMinute ?? 1440,
        days: sched.days ?? [0, 1, 2, 3, 4, 5, 6],
        timezone: sched.timezone ?? 'UTC',
        downloadLimit: dl.bytes ?? 0,
        uploadLimit: ul.bytes ?? 0,
        stopDownloads: stopDl,
      });
      push(`Rule “${trimmed}” created.`, 'success');
      setName('');
      await reload();
    } catch (err) {
      const message = err instanceof ApiError ? err.message : 'Network error';
      push(`Create rule failed: ${message}`, 'error');
      if (!(err instanceof ApiError && err.status === 401)) void refresh();
    } finally {
      setCreating(false);
    }
  };

  const openEdit = (rule: SpeedRule) => {
    setEditingId(rule.id);
    setEditName(rule.name);
    setEditDlKb(limitToKb(rule.downloadLimit));
    setEditUlKb(limitToKb(rule.uploadLimit));
    setEditStopDl(rule.stopDownloads);
    setEditSchedule(draftFromRule(rule));
  };

  const saveEdit = async (rule: SpeedRule) => {
    const trimmed = editName.trim();
    if (!trimmed) {
      push('Rule name must not be empty.', 'error');
      return;
    }
    const sched = scheduleFromDraft(editSchedule);
    if (sched.error) {
      push(sched.error, 'error');
      return;
    }
    const dl = editStopDl ? { bytes: 0 } : parseKbToBytes(editDlKb, 'Download limit');
    const ul = editStopDl ? { bytes: 0 } : parseKbToBytes(editUlKb, 'Upload limit');
    if (dl.error || ul.error) {
      push(dl.error ?? ul.error ?? 'Invalid limits.', 'error');
      return;
    }
    const ok = await run('save', 'Update rule failed', () =>
      api.patchSpeedRule(rule.id, {
        name: trimmed,
        startMinute: sched.startMinute ?? rule.startMinute,
        endMinute: sched.endMinute ?? rule.endMinute,
        days: sched.days ?? rule.days,
        timezone: sched.timezone ?? rule.timezone,
        downloadLimit: dl.bytes ?? rule.downloadLimit,
        uploadLimit: ul.bytes ?? rule.uploadLimit,
        stopDownloads: editStopDl,
      }),
    );
    if (ok) {
      push('Rule updated.', 'success');
      setEditingId(null);
      await reload();
    }
  };

  const toggleEnabled = (rule: SpeedRule) => {
    void run(`toggle-${rule.id}`, 'Toggle rule failed', async () => {
      await api.patchSpeedRule(rule.id, { enabled: !rule.enabled });
      await reload();
    });
  };

  const remove = (rule: SpeedRule) => {
    void run(`delete-${rule.id}`, 'Delete rule failed', async () => {
      await api.deleteSpeedRule(rule.id);
      push(`Rule “${rule.name}” deleted.`, 'success');
      if (editingId === rule.id) setEditingId(null);
      await reload();
    });
  };

  const move = (index: number, delta: number) => {
    const target = index + delta;
    if (target < 0 || target >= ordered.length) return;
    const ids = ordered.map((r) => r.id);
    const [id] = ids.splice(index, 1);
    ids.splice(target, 0, id);
    void run('move', 'Reorder rules failed', async () => {
      await api.reorderSpeedRules(ids);
      await reload();
    });
  };

  const applyPreset = (days: number[], setter: (s: ScheduleDraft) => void, current: ScheduleDraft) => {
    setter({ ...current, days: [...days] });
  };

  if (loadError) {
    return (
      <div className="px-5 py-10 text-center">
        <p className="text-sm font-semibold text-berry">Could not load bandwidth rules: {loadError}</p>
        <button type="button" className="btn mt-3" onClick={() => void reload()}>
          Retry
        </button>
      </div>
    );
  }

  if (rules === null) {
    return <p className="px-5 py-10 text-center text-sm text-muted">Loading bandwidth rules…</p>;
  }

  return (
    <div>
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 border-b border-line bg-paper px-4 py-3 sm:px-5">
        <div>
          <h3 className="font-display text-sm font-bold tracking-wide text-ink uppercase">
            Effective limits right now
          </h3>
          <p className="mt-0.5 text-xs leading-5 text-muted">
            {active?.ruleId ? (
              <>
                <span className="font-semibold text-cobalt">
                  Rule: {activeRule ? activeRule.name : active.ruleId}
                </span>{' '}
                · first matching enabled rule in order wins.
              </>
            ) : (
              <>
                <span className="font-semibold text-ink">No rule matches now</span> — using the fallback
                from Settings.
              </>
            )}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2 font-mono text-xs tabular-nums">
          {overview.effectiveStopDownloads ? (
            <span className="rounded-[3px] border border-berry bg-berry/10 px-2 py-1 font-semibold text-berry">
              ⏸ downloads stopped
            </span>
          ) : (
            <>
              <span className="rounded-[3px] border border-line-strong bg-sheet px-2 py-1">
                ↓{' '}
                {overview.effectiveDownloadLimit > 0
                  ? formatSpeed(overview.effectiveDownloadLimit)
                  : 'unlimited'}
              </span>
              <span className="rounded-[3px] border border-line-strong bg-sheet px-2 py-1">
                ↑{' '}
                {overview.effectiveUploadLimit > 0
                  ? formatSpeed(overview.effectiveUploadLimit)
                  : 'unlimited'}
              </span>
            </>
          )}
        </div>
      </div>

      <section>
        <header className="flex items-baseline justify-between gap-3 border-b border-line-strong bg-paper px-4 py-2 sm:px-5">
          <h3 className="font-display text-sm font-bold tracking-wide text-ink uppercase">Rules</h3>
          <span className="font-mono text-xs text-muted tabular-nums">
            {ordered.length} rule{ordered.length === 1 ? '' : 's'} · evaluated top to bottom
          </span>
        </header>
        {ordered.length === 0 ? (
          <p className="border-b border-line px-5 py-6 text-sm leading-6 text-muted">
            No bandwidth rules yet. Without a matching rule, aria2 uses the overall download and upload
            limits from Settings. Rules only change limits at window boundaries and never touch per-job
            limits — aria2 applies whichever is lower.
          </p>
        ) : (
          <ul className="list-none p-0">
            {ordered.map((rule, index) => {
              const isActive = active?.ruleId === rule.id;
              const editing = editingId === rule.id;
              return (
                <li key={rule.id} className="border-b border-line px-4 py-3.5 last:border-b-0 sm:px-5">
                  <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span
                          className={`font-display text-[15px] font-bold ${
                            rule.enabled ? 'text-ink' : 'text-muted line-through'
                          }`}
                        >
                          {rule.name}
                        </span>
                        {isActive && rule.enabled && (
                          <span className="badge border-cobalt bg-cobalt text-[#04141a]">active now</span>
                        )}
                        {!rule.enabled && (
                          <span className="badge border-line-strong bg-mist text-muted">disabled</span>
                        )}
                      </div>
                      <p className="mt-1 text-xs leading-5 text-muted">
                        {formatWindow(rule.startMinute, rule.endMinute, rule.days, rule.timezone)}
                      </p>
                      {rule.stopDownloads ? (
                        <p className="mt-0.5 font-mono text-xs font-semibold text-berry tabular-nums">
                          ⏸ downloads stopped completely
                        </p>
                      ) : (
                        <p className="mt-0.5 font-mono text-xs text-ink-2 tabular-nums">
                          ↓ {rule.downloadLimit > 0 ? formatSpeed(rule.downloadLimit) : 'unlimited'} · ↑{' '}
                          {rule.uploadLimit > 0 ? formatSpeed(rule.uploadLimit) : 'unlimited'}
                        </p>
                      )}
                      {rule.enabled && rule.timezone && (
                        <p className="mt-0.5 text-[11px] leading-4 text-muted">
                          Times shown in {rule.timezone}; stored as UTC and DST-safe.
                        </p>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      <label className="inline-flex cursor-pointer items-center gap-1.5 text-xs font-semibold text-muted">
                        <input
                          type="checkbox"
                          className="accent-cobalt"
                          checked={rule.enabled}
                          disabled={pending !== null}
                          onChange={() => toggleEnabled(rule)}
                        />
                        Enabled
                      </label>
                      <span className="inline-flex overflow-hidden rounded-[3px] border border-line-strong">
                        <button
                          type="button"
                          aria-label="Move rule earlier"
                          title="Higher priority"
                          className="cursor-pointer px-2 py-1 text-xs text-ink hover:bg-mist disabled:cursor-not-allowed disabled:opacity-35 disabled:hover:bg-transparent"
                          disabled={index === 0 || pending !== null}
                          onClick={() => move(index, -1)}
                        >
                          ↑
                        </button>
                        <button
                          type="button"
                          aria-label="Move rule later"
                          title="Lower priority"
                          className="cursor-pointer border-l border-line-strong px-2 py-1 text-xs text-ink hover:bg-mist disabled:cursor-not-allowed disabled:opacity-35 disabled:hover:bg-transparent"
                          disabled={index === ordered.length - 1 || pending !== null}
                          onClick={() => move(index, 1)}
                        >
                          ↓
                        </button>
                      </span>
                      <button
                        type="button"
                        className={`btn btn-sm ${editing ? 'border-ink bg-mist' : ''}`}
                        disabled={pending !== null}
                        onClick={() => (editing ? setEditingId(null) : openEdit(rule))}
                      >
                        {editing ? 'Close' : 'Edit'}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm btn-danger"
                        disabled={pending !== null}
                        onClick={() => remove(rule)}
                      >
                        Delete
                      </button>
                    </div>
                  </div>

                  {editing && (
                    <div className="mt-3 rounded-[3px] border border-line-strong bg-paper px-3.5 py-3">
                      <div className="grid gap-3">
                        <div className="grid gap-x-4 gap-y-3 sm:grid-cols-3">
                          <div>
                            <label className="label" htmlFor={`rule-name-${rule.id}`}>
                              Name
                            </label>
                            <input
                              id={`rule-name-${rule.id}`}
                              type="text"
                              className="field"
                              value={editName}
                              onChange={(e) => setEditName(e.target.value)}
                              disabled={pending !== null}
                              maxLength={64}
                            />
                          </div>
                          {!editStopDl && (
                            <>
                              <div>
                                <label className="label" htmlFor={`rule-dl-${rule.id}`}>
                                  Download limit{' '}
                                  <span className="font-normal text-muted/80">(KB/s)</span>
                                </label>
                                <input
                                  id={`rule-dl-${rule.id}`}
                                  type="number"
                                  min={0}
                                  step="any"
                                  inputMode="decimal"
                                  className="field font-mono text-[13px]"
                                  value={editDlKb}
                                  onChange={(e) => setEditDlKb(e.target.value)}
                                  disabled={pending !== null}
                                />
                                <p className="mt-1 text-[11px] leading-4 text-muted">
                                  {(() => {
                                    const parsed = Number(editDlKb);
                                    if (!Number.isFinite(parsed) || parsed < 0) return '';
                                    return parsed === 0
                                      ? '0 = unlimited'
                                      : `≈ ${formatSpeed(Math.round(parsed * 1024))}`;
                                  })()}
                                </p>
                              </div>
                              <div>
                                <label className="label" htmlFor={`rule-ul-${rule.id}`}>
                                  Upload limit{' '}
                                  <span className="font-normal text-muted/80">(KB/s)</span>
                                </label>
                                <input
                                  id={`rule-ul-${rule.id}`}
                                  type="number"
                                  min={0}
                                  step="any"
                                  inputMode="decimal"
                                  className="field font-mono text-[13px]"
                                  value={editUlKb}
                                  onChange={(e) => setEditUlKb(e.target.value)}
                                  disabled={pending !== null}
                                />
                                <p className="mt-1 text-[11px] leading-4 text-muted">
                                  {(() => {
                                    const parsed = Number(editUlKb);
                                    if (!Number.isFinite(parsed) || parsed < 0) return '';
                                    return parsed === 0
                                      ? '0 = unlimited'
                                      : `≈ ${formatSpeed(Math.round(parsed * 1024))}`;
                                  })()}
                                </p>
                              </div>
                            </>
                          )}
                        </div>
                        <div>
                          <label className="inline-flex cursor-pointer items-center gap-2 text-xs font-semibold text-ink">
                            <input
                              type="checkbox"
                              className="accent-cobalt"
                              checked={editStopDl}
                              onChange={(e) => setEditStopDl(e.target.checked)}
                              disabled={pending !== null}
                            />
                            Stop all downloads completely during this window
                          </label>
                          <p className="mt-1 text-[11px] leading-4 text-muted">
                            Running downloads are paused and new ones are held while the window is
                            active; they resume automatically when it ends. Speed limits are not used
                            during a stop window.
                          </p>
                        </div>
                        <ScheduleFields
                          idPrefix={`rule-sched-${rule.id}`}
                          value={editSchedule}
                          onChange={setEditSchedule}
                          disabled={pending !== null}
                        />
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="text-[11px] text-muted">Days preset:</span>
                          {DAY_PRESETS.map((p) => (
                            <button
                              key={p.label}
                              type="button"
                              className="btn btn-sm btn-ghost"
                              disabled={pending !== null}
                              onClick={() => applyPreset(p.days, setEditSchedule, editSchedule)}
                            >
                              {p.label}
                            </button>
                          ))}
                        </div>
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            className="btn btn-primary"
                            disabled={pending !== null}
                            onClick={() => void saveEdit(rule)}
                          >
                            {pending === 'save' ? 'Saving…' : 'Save'}
                          </button>
                          <button
                            type="button"
                            className="btn btn-ghost"
                            disabled={pending !== null}
                            onClick={() => setEditingId(null)}
                          >
                            Cancel
                          </button>
                        </div>
                      </div>
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </section>

      <form onSubmit={create} noValidate className="border-t border-line bg-paper px-4 py-4 sm:px-5">
        <h3 className="font-display text-sm font-bold tracking-wide text-ink uppercase">New rule</h3>
        <p className="mt-0.5 text-xs leading-5 text-muted">
          Rules override the overall limits from Settings while their window is active, or stop all
          downloads completely for that window. The first matching enabled rule in the list wins; if
          none match, the Settings fallback applies.
        </p>
        <div className="mt-3 grid gap-3">
          <div className="grid gap-x-4 gap-y-3 sm:grid-cols-3">
            <div>
              <label className="label" htmlFor="new-rule-name">
                Name
              </label>
              <input
                id="new-rule-name"
                type="text"
                className="field"
                placeholder="e.g. Work hours"
                value={name}
                onChange={(e) => setName(e.target.value)}
                disabled={creating}
                maxLength={64}
              />
            </div>
            {!stopDl && (
              <>
                <div>
                  <label className="label" htmlFor="new-rule-dl">
                    Download limit <span className="font-normal text-muted/80">(KB/s)</span>
                  </label>
                  <input
                    id="new-rule-dl"
                    type="number"
                    min={0}
                    step="any"
                    inputMode="decimal"
                    className="field font-mono text-[13px]"
                    value={dlKb}
                    onChange={(e) => setDlKb(e.target.value)}
                    disabled={creating}
                  />
                  <p className="mt-1 text-[11px] leading-4 text-muted">
                    {(() => {
                      const parsed = Number(dlKb);
                      if (!Number.isFinite(parsed) || parsed < 0) return '';
                      return parsed === 0
                        ? '0 = unlimited'
                        : `≈ ${formatSpeed(Math.round(parsed * 1024))}`;
                    })()}
                  </p>
                </div>
                <div>
                  <label className="label" htmlFor="new-rule-ul">
                    Upload limit <span className="font-normal text-muted/80">(KB/s)</span>
                  </label>
                  <input
                    id="new-rule-ul"
                    type="number"
                    min={0}
                    step="any"
                    inputMode="decimal"
                    className="field font-mono text-[13px]"
                    value={ulKb}
                    onChange={(e) => setUlKb(e.target.value)}
                    disabled={creating}
                  />
                  <p className="mt-1 text-[11px] leading-4 text-muted">
                    {(() => {
                      const parsed = Number(ulKb);
                      if (!Number.isFinite(parsed) || parsed < 0) return '';
                      return parsed === 0
                        ? '0 = unlimited'
                        : `≈ ${formatSpeed(Math.round(parsed * 1024))}`;
                    })()}
                  </p>
                </div>
              </>
            )}
          </div>
          <div>
            <label className="inline-flex cursor-pointer items-center gap-2 text-xs font-semibold text-ink">
              <input
                type="checkbox"
                className="accent-cobalt"
                checked={stopDl}
                onChange={(e) => setStopDl(e.target.checked)}
                disabled={creating}
              />
              Stop all downloads completely during this window
            </label>
            <p className="mt-1 text-[11px] leading-4 text-muted">
              Running downloads are paused and new ones are held while the window is active; they
              resume automatically when it ends. Speed limits are not used during a stop window.
            </p>
          </div>
          <ScheduleFields
            idPrefix="new-rule-sched"
            value={schedule}
            onChange={setSchedule}
            disabled={creating}
          />
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-[11px] text-muted">Days preset:</span>
            {DAY_PRESETS.map((p) => (
              <button
                key={p.label}
                type="button"
                className="btn btn-sm btn-ghost"
                disabled={creating}
                onClick={() => applyPreset(p.days, setSchedule, schedule)}
              >
                {p.label}
              </button>
            ))}
          </div>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p className="text-[11px] leading-4 text-muted">
              {activeRule && <>Active now: {activeRule.name}. </>}
              Changes apply immediately and survive aria2 restarts.
            </p>
            <button type="submit" className="btn btn-primary" disabled={creating}>
              {creating ? 'Creating…' : 'Create rule'}
            </button>
          </div>
        </div>
      </form>
      <TimezoneDatalist />
    </div>
  );
}
