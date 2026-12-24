import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  type ReactNode,
} from 'react';
import { ApiError, api, fetchSnapshot, setUnauthorizedHandler } from './api';
import type { Job, JobsDelta, Overview, Queue, QueuesDelta, Snapshot } from './types';

export type AuthState = 'loading' | 'ok' | 'needsLogin';

export interface AppState {
  jobs: Record<string, Job>;
  queues: Queue[];
  overview: Overview;
  auth: AuthState;
  connected: boolean;
}

const EMPTY_OVERVIEW: Overview = {
  downloadSpeed: 0,
  uploadSpeed: 0,
  active: 0,
  waiting: 0,
  stopped: 0,
  queuePaused: false,
  aria2Connected: false,
  effectiveDownloadLimit: 0,
  effectiveUploadLimit: 0,
  effectiveStopDownloads: false,
};

const initialState: AppState = {
  jobs: {},
  queues: [],
  overview: EMPTY_OVERVIEW,
  auth: 'loading',
  connected: false,
};

type Action =
  | { type: 'snapshot'; snapshot: Snapshot }
  | { type: 'delta'; delta: JobsDelta }
  | { type: 'queues'; queues: Queue[] }
  | { type: 'overview'; overview: Overview }
  | { type: 'auth'; auth: AuthState }
  | { type: 'connected'; connected: boolean };

function reducer(state: AppState, action: Action): AppState {
  switch (action.type) {
    case 'snapshot': {
      const jobs: Record<string, Job> = {};
      for (const j of action.snapshot.jobs) jobs[j.id] = j;
      const queues = action.snapshot.queues ?? state.queues;
      return { ...state, jobs, queues, overview: action.snapshot.overview };
    }
    case 'delta': {
      const jobs = { ...state.jobs };
      let touched = false;
      for (const j of action.delta.jobs) {
        jobs[j.id] = j;
        touched = true;
      }
      for (const id of action.delta.removed) {
        if (id in jobs) {
          delete jobs[id];
          touched = true;
        }
      }
      return touched ? { ...state, jobs } : state;
    }
    case 'queues':
      return { ...state, queues: action.queues };
    case 'overview':
      return { ...state, overview: action.overview };
    case 'auth':
      return { ...state, auth: action.auth, connected: action.auth === 'ok' ? state.connected : false };
    case 'connected':
      return state.connected === action.connected ? state : { ...state, connected: action.connected };
    default:
      return state;
  }
}

interface StoreValue {
  state: AppState;
  refresh: () => Promise<void>;
  logout: () => Promise<void>;
  markLoggedIn: () => void;
}

const StoreContext = createContext<StoreValue | null>(null);

export function StoreProvider({ children }: { children: ReactNode }) {
  const [state, dispatch] = useReducer(reducer, initialState);
  const esRef = useRef<EventSource | null>(null);
  const hadErrorRef = useRef(false);
  const authRef = useRef<AuthState>('loading');
  authRef.current = state.auth;

  const refresh = useCallback(async () => {
    try {
      const snapshot = await fetchSnapshot();
      dispatch({ type: 'snapshot', snapshot });
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) {
        dispatch({ type: 'auth', auth: 'needsLogin' });
      }
    }
  }, []);

  useEffect(() => {
    setUnauthorizedHandler(() => {
      if (authRef.current === 'ok') dispatch({ type: 'auth', auth: 'needsLogin' });
    });
    return () => setUnauthorizedHandler(null);
  }, []);

  // Initial auth probe: /api/overview returns 401 when a password session is required.
  useEffect(() => {
    let cancelled = false;
    api
      .overview()
      .then((overview) => {
        if (cancelled) return;
        dispatch({ type: 'overview', overview });
        dispatch({ type: 'auth', auth: 'ok' });
      })
      .catch((err) => {
        if (cancelled) return;
        if (err instanceof ApiError && err.status === 401) {
          dispatch({ type: 'auth', auth: 'needsLogin' });
        } else {
          // Backend unreachable: still enter the app so the reconnect banner shows.
          dispatch({ type: 'auth', auth: 'ok' });
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // SSE connection lifecycle (no polling timers anywhere).
  useEffect(() => {
    if (state.auth !== 'ok') {
      esRef.current?.close();
      esRef.current = null;
      return;
    }
    let disposed = false;
    void refresh();
    const es = new EventSource('/api/events', { withCredentials: true });
    esRef.current = es;

    es.addEventListener('snapshot', (ev) => {
      try {
        const snap = JSON.parse((ev as MessageEvent).data) as Snapshot;
        dispatch({ type: 'snapshot', snapshot: snap });
        dispatch({ type: 'connected', connected: true });
      } catch {
        // ignore malformed frame; next snapshot fixes state
      }
    });
    es.addEventListener('jobs', (ev) => {
      try {
        const delta = JSON.parse((ev as MessageEvent).data) as JobsDelta;
        dispatch({ type: 'delta', delta });
      } catch {
        // ignore
      }
    });
    es.addEventListener('queues', (ev) => {
      try {
        const data = JSON.parse((ev as MessageEvent).data) as QueuesDelta;
        if (Array.isArray(data.queues)) dispatch({ type: 'queues', queues: data.queues });
      } catch {
        // ignore
      }
    });
    es.addEventListener('stats', (ev) => {
      try {
        const data = JSON.parse((ev as MessageEvent).data) as { overview: Overview };
        dispatch({ type: 'overview', overview: data.overview });
      } catch {
        // ignore
      }
    });
    es.addEventListener('resync', () => {
      void refresh();
    });
    es.onopen = () => {
      if (disposed) return;
      dispatch({ type: 'connected', connected: true });
      if (hadErrorRef.current) {
        hadErrorRef.current = false;
        void refresh();
      }
    };
    es.onerror = () => {
      if (disposed) return;
      hadErrorRef.current = true;
      dispatch({ type: 'connected', connected: false });
      // Probe auth: a 401 flips the app to the login screen via the unauthorized handler.
      api.overview().catch(() => undefined);
    };

    return () => {
      disposed = true;
      es.close();
      if (esRef.current === es) esRef.current = null;
    };
  }, [state.auth, refresh]);

  const logout = useCallback(async () => {
    try {
      await api.logout();
    } catch {
      // session may already be gone
    }
    dispatch({ type: 'auth', auth: 'needsLogin' });
  }, []);

  const markLoggedIn = useCallback(() => {
    dispatch({ type: 'auth', auth: 'ok' });
  }, []);

  const value = useMemo<StoreValue>(
    () => ({ state, refresh, logout, markLoggedIn }),
    [state, refresh, logout, markLoggedIn],
  );

  return <StoreContext.Provider value={value}>{children}</StoreContext.Provider>;
}

export function useApp(): StoreValue {
  const ctx = useContext(StoreContext);
  if (!ctx) throw new Error('useApp must be used inside StoreProvider');
  return ctx;
}
