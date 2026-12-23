const UNITS = ['B', 'KB', 'MB', 'GB', 'TB'];

export function formatBytes(bytes: number, digits = 1): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '—';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(value >= 100 ? 0 : digits)} ${UNITS[unit]}`;
}

export function formatSpeed(bytesPerSec: number | undefined): string {
  if (bytesPerSec === undefined) return '—';
  return `${formatBytes(bytesPerSec)}/s`;
}

export function formatDuration(totalSeconds: number): string {
  if (!Number.isFinite(totalSeconds) || totalSeconds < 0) return '—';
  const s = Math.round(totalSeconds);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const sec = s % 60;
  if (m < 60) return sec ? `${m}m ${sec}s` : `${m}m`;
  const h = Math.floor(m / 60);
  const min = m % 60;
  if (h < 24) return min ? `${h}h ${min}m` : `${h}h`;
  const d = Math.floor(h / 24);
  const hr = h % 24;
  return hr ? `${d}d ${hr}h` : `${d}d`;
}

export function formatEta(remainingBytes: number, speed: number | undefined): string {
  if (!speed || speed <= 0 || remainingBytes <= 0) return '—';
  return formatDuration(remainingBytes / speed);
}

export function formatPct(done: number, total: number): string {
  if (!total || total <= 0) return '—';
  return `${Math.min(100, Math.max(0, (done / total) * 100)).toFixed(1)}%`;
}

export function toLocalString(epoch: number, timezone?: string): string {
  try {
    return new Date(epoch * 1000).toLocaleString([], {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
      timeZone: timezone,
    });
  } catch {
    return new Date(epoch * 1000).toLocaleString();
  }
}

export function countdown(epoch: number, nowSec: number): string {
  const diff = epoch - nowSec;
  if (diff <= 0) return 'due now';
  return `in ${formatDuration(diff)}`;
}

export function localTimeZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  } catch {
    return 'UTC';
  }
}

function pad(n: number): string {
  return String(n).padStart(2, '0');
}

/** Epoch seconds -> value for <input type="datetime-local"> in the browser's local zone. */
export function epochToLocalInputValue(epoch: number): string {
  const d = new Date(epoch * 1000);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** Value from <input type="datetime-local"> (local wall clock) -> UTC epoch seconds. */
export function localInputValueToEpoch(value: string): number | null {
  if (!value) return null;
  const ms = new Date(value).getTime();
  if (!Number.isFinite(ms)) return null;
  return Math.floor(ms / 1000);
}

export function serverNow(): number {
  return Math.floor(Date.now() / 1000);
}

export function jobDisplayName(job: {
  name: string | null;
  kind: string;
  uris: string[] | null;
  dir: string;
}): string {
  if (job.name) return job.name;
  if (job.kind === 'torrent') return 'Fetching torrent metadata…';
  if (job.kind === 'metalink') return 'Fetching metalink metadata…';
  const first = job.uris?.[0];
  if (first) {
    if (first.toLowerCase().startsWith('magnet:')) {
      const m = /[?&]dn=([^&]+)/.exec(first);
      if (m) {
        try {
          return decodeURIComponent(m[1].replace(/\+/g, ' '));
        } catch {
          // fall through
        }
      }
      const hash = /btih:([a-zA-Z0-9]+)/.exec(first);
      return hash ? `Magnet ${hash[1].slice(0, 12)}…` : 'Magnet link';
    }
    try {
      const url = new URL(first);
      const seg = url.pathname.split('/').filter(Boolean).pop();
      return seg ? decodeURIComponent(seg) : url.hostname;
    } catch {
      return first;
    }
  }
  return 'Untitled download';
}

export const DAY_LABELS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
export const ALL_DAYS = [0, 1, 2, 3, 4, 5, 6];

function pad2(n: number): string {
  return String(n).padStart(2, '0');
}

/** Minute-of-day (0..1440) -> "HH:MM" ("24:00" for the end of day). */
export function minutesToTime(minutes: number): string {
  if (minutes >= 1440) return '24:00';
  const m = Math.max(0, Math.floor(minutes));
  return `${pad2(Math.floor(m / 60))}:${pad2(m % 60)}`;
}

/** "HH:MM" (or "24:00") -> minute-of-day, or null when invalid. */
export function timeToMinutes(value: string): number | null {
  const match = /^(\d{1,2}):(\d{2})$/.exec(value.trim());
  if (!match) return null;
  const h = Number(match[1]);
  const m = Number(match[2]);
  if (h === 24 && m === 0) return 1440;
  if (h < 0 || h > 23 || m < 0 || m > 59) return null;
  return h * 60 + m;
}

export function formatDays(days: number[]): string {
  if (days.length === 7) return 'Every day';
  const sorted = [...new Set(days)].sort((a, b) => a - b);
  if (sorted.join(',') === '1,2,3,4,5') return 'Weekdays';
  if (sorted.join(',') === '0,6') return 'Weekends';
  return sorted.map((d) => DAY_LABELS[d] ?? String(d)).join(', ');
}

export function formatWindow(startMinute: number, endMinute: number, days: number[], timezone: string): string {
  return `${formatDays(days)} ${minutesToTime(startMinute)}–${minutesToTime(endMinute)} (${timezone})`;
}

export function durationBetween(start: number | null, end: number | null): string {
  if (!start || !end || end < start) return '—';
  return formatDuration(end - start);
}
