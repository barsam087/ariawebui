import { useCallback, useMemo } from 'react';
import { ApiError, api } from './api';
import { useToast } from './components/Toasts';
import { useApp } from './store';

type JobAction = 'pause' | 'resume' | 'cancel' | 'retry' | 'start-now';

export interface JobActions {
  run: (label: string, fn: () => Promise<unknown>) => Promise<boolean>;
  pause: (id: string) => Promise<boolean>;
  resume: (id: string) => Promise<boolean>;
  cancel: (id: string) => Promise<boolean>;
  retry: (id: string) => Promise<boolean>;
  startNow: (id: string) => Promise<boolean>;
}

/**
 * Stable action helpers shared by job rows. The callbacks never change identity,
 * so memoized rows only re-render when their job data changes.
 */
export function useJobActions(): JobActions {
  const { refresh } = useApp();
  const push = useToast();

  const run = useCallback(
    async (label: string, fn: () => Promise<unknown>): Promise<boolean> => {
      try {
        await fn();
        return true;
      } catch (err) {
        const message =
          err instanceof ApiError ? err.message : 'Network error — is the server reachable?';
        push(`${label}: ${message}`, 'error');
        if (!(err instanceof ApiError && err.status === 401)) void refresh();
        return false;
      }
    },
    [refresh, push],
  );

  const call = useCallback(
    (label: string, id: string, action: JobAction) =>
      run(label, () => api.action(id, action)),
    [run],
  );

  return useMemo(
    () => ({
      run,
      pause: (id: string) => call('Pause failed', id, 'pause'),
      resume: (id: string) => call('Resume failed', id, 'resume'),
      cancel: (id: string) => call('Cancel failed', id, 'cancel'),
      retry: (id: string) => call('Retry failed', id, 'retry'),
      startNow: (id: string) => call('Start now failed', id, 'start-now'),
    }),
    [run, call],
  );
}
