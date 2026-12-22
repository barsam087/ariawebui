import { useState, type FormEvent } from 'react';
import { ArrowDownUp, LoaderCircle, Lock, TriangleAlert } from 'lucide-react';
import { ApiError, api } from '../api';
import { useApp } from '../store';

export function LoginScreen() {
  const { markLoggedIn } = useApp();
  const [password, setPassword] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (submitting) return;
    if (!password) {
      setError('Enter the password to continue.');
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      await api.login(password);
      setPassword('');
      markLoggedIn();
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) {
        setError('Incorrect password. Try again.');
      } else if (err instanceof ApiError) {
        setError(err.message);
      } else {
        setError('Could not reach the server. Check your connection and try again.');
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="flex min-h-screen items-center justify-center px-4 py-10">
      <div className="sheet-in w-full max-w-sm">
        <div className="mb-6 flex flex-col items-center text-center">
          <span className="grid h-12 w-12 place-items-center rounded-2xl bg-gradient-to-br from-cobalt via-cyan-300 to-emerald-300 text-[#04141a] shadow-[0_12px_36px_-10px_rgba(34,211,238,0.8)]">
            <ArrowDownUp className="h-6 w-6" strokeWidth={2.6} aria-hidden="true" />
          </span>
          <h1 className="mt-4 font-display text-2xl font-bold tracking-tight text-ink">AriaWebUI</h1>
          <p className="mt-1 text-[13px] leading-5 text-muted">Sign in to your download console.</p>
        </div>

        <form
          onSubmit={submit}
          noValidate
          className="rounded-2xl border border-line bg-sheet px-5 py-6 shadow-[0_30px_80px_-30px_rgba(0,0,0,0.9)] sm:px-6"
        >
          <label className="label" htmlFor="login-password">
            Password
          </label>
          <div className="relative">
            <Lock
              className="pointer-events-none absolute top-1/2 left-3 h-4 w-4 -translate-y-1/2 text-muted"
              aria-hidden="true"
            />
            <input
              id="login-password"
              type="password"
              className="field pl-9"
              autoComplete="current-password"
              autoFocus
              value={password}
              onChange={(e) => {
                setPassword(e.target.value);
                if (error) setError(null);
              }}
              disabled={submitting}
              aria-invalid={error ? true : undefined}
              aria-describedby={error ? 'login-error' : undefined}
            />
          </div>
          {error && (
            <p
              id="login-error"
              role="alert"
              className="mt-3 flex items-start gap-2 rounded-lg border border-berry/30 bg-berry/[0.07] px-3 py-2 text-[13px] leading-5 text-berry"
            >
              <TriangleAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              <span>{error}</span>
            </p>
          )}
          <button type="submit" className="btn btn-primary mt-4 w-full py-2" disabled={submitting}>
            {submitting && <LoaderCircle className="h-4 w-4 animate-spin" aria-hidden="true" />}
            {submitting ? 'Signing in…' : 'Sign in'}
          </button>
          <p className="mt-4 text-center text-[11px] leading-5 text-muted">
            Protected by <code className="font-mono text-[10px] text-ink-2">APP_PASSWORD</code>. Sessions
            reset when the container restarts.
          </p>
        </form>
      </div>
    </div>
  );
}
