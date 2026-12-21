import type { CreateJobJson, Job, Overview, Settings, Snapshot } from './types';

export class ApiError extends Error {
  status: number;
  code: string;
  constructor(status: number, code: string, message: string) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

type UnauthorizedHandler = () => void;
let onUnauthorized: UnauthorizedHandler | null = null;
export function setUnauthorizedHandler(fn: UnauthorizedHandler | null) {
  onUnauthorized = fn;
}

async function parseError(resp: Response): Promise<ApiError> {
  let code = 'http_error';
  let message = `Request failed (${resp.status})`;
  try {
    const data = await resp.json();
    if (data?.error?.message) {
      message = data.error.message;
      code = data.error.code ?? code;
    }
  } catch {
    // non-JSON error body
  }
  return new ApiError(resp.status, code, message);
}

export async function apiFetch<T>(path: string, init: RequestInit = {}): Promise<T> {
  const method = (init.method ?? 'GET').toUpperCase();
  const headers = new Headers(init.headers);
  const stateChanging = method === 'POST' || method === 'PUT' || method === 'PATCH' || method === 'DELETE';
  if (stateChanging && !(init.body instanceof FormData) && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json');
  }
  const resp = await fetch(path, { ...init, headers, credentials: 'same-origin' });
  if (!resp.ok) {
    const err = await parseError(resp);
    if (resp.status === 401) onUnauthorized?.();
    throw err;
  }
  if (resp.status === 204) return undefined as T;
  return (await resp.json()) as T;
}

export const api = {
  overview: () => apiFetch<Overview>('/api/overview'),
  jobs: (status?: string) => apiFetch<Job[]>(`/api/jobs${status ? `?status=${encodeURIComponent(status)}` : ''}`),
  settings: () => apiFetch<Settings>('/api/settings'),
  updateSettings: (patch: Partial<Settings>) =>
    apiFetch<Settings>('/api/settings', { method: 'PUT', body: JSON.stringify(patch) }),
  createJob: (body: CreateJobJson) =>
    apiFetch<Job>('/api/jobs', { method: 'POST', body: JSON.stringify(body) }),
  createUpload: (form: FormData) =>
    apiFetch<Job>('/api/jobs', { method: 'POST', body: form }),
  patchJob: (id: string, patch: Record<string, unknown>) =>
    apiFetch<Job>(`/api/jobs/${encodeURIComponent(id)}`, { method: 'PATCH', body: JSON.stringify(patch) }),
  action: (id: string, action: 'pause' | 'resume' | 'cancel' | 'retry' | 'start-now') =>
    apiFetch<Job>(`/api/jobs/${encodeURIComponent(id)}/${action}`, { method: 'POST', body: '{}' }),
  deleteJob: (id: string, deleteFiles: boolean) =>
    apiFetch<{ ok: boolean; filesDeleted: string[] }>(
      `/api/jobs/${encodeURIComponent(id)}?deleteFiles=${deleteFiles}`,
      { method: 'DELETE', body: '{}' },
    ),
  reorderQueue: (ids: string[]) =>
    apiFetch<{ ok: boolean }>('/api/queue/order', { method: 'PUT', body: JSON.stringify({ ids }) }),
  pauseQueue: () => apiFetch<Settings>('/api/queue/pause', { method: 'POST', body: '{}' }),
  resumeQueue: () => apiFetch<Settings>('/api/queue/resume', { method: 'POST', body: '{}' }),
  login: (password: string) =>
    apiFetch<void>('/api/auth/login', { method: 'POST', body: JSON.stringify({ password }) }),
  logout: () => apiFetch<void>('/api/auth/logout', { method: 'POST', body: '{}' }),
};

export async function fetchSnapshot(): Promise<Snapshot> {
  const [jobs, overview] = await Promise.all([api.jobs(), api.overview()]);
  return { jobs, overview };
}
