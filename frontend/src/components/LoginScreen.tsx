import { useState, type FormEvent } from 'react';
import { ApiError, api } from '../api';
import { useApp } from '../store';

function ArrowMark() {
  return (
    <svg viewBox="0 0 32 32" aria-hidden="true" className="h-11 w-11 shrink-0">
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
        <div className="flex items-center gap-3 rounded-t-[5px] border border-ink bg-ink px-5 py-4 text-paper">
          <ArrowMark />
          <div>
            <h1 className="font-display text-[26px] leading-none font-bold tracking-[-0.01em]">
              AriaWebUI
            </h1>
            <p className="mt-1.5 text-[13px] leading-4 text-paper/65">
              Queue, schedule and watch your downloads.
            </p>
          </div>
        </div>
        <form
          onSubmit={submit}
          noValidate
          className="rounded-b-[5px] border border-t-0 border-line bg-sheet px-5 py-6"
        >
          <label className="label" htmlFor="login-password">
            Password
          </label>
          <input
            id="login-password"
            type="password"
            className="field"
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
          {error && (
            <p
              id="login-error"
              role="alert"
              className="mt-3 rounded-[3px] border border-berry/30 bg-berry/5 px-3 py-2 text-[13px] leading-5 text-berry"
            >
              {error}
            </p>
          )}
          <button type="submit" className="btn btn-primary mt-4 w-full py-2" disabled={submitting}>
            {submitting ? 'Signing in…' : 'Sign in'}
          </button>
          <p className="mt-3 text-xs leading-5 text-muted">
            This instance is protected by <code className="font-mono text-[11px]">APP_PASSWORD</code>.
            Sessions are kept in memory and reset when the container restarts.
          </p>
        </form>
      </div>
    </div>
  );
}
