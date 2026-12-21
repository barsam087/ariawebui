import {
  createContext,
  useCallback,
  useContext,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';

export type ToastKind = 'success' | 'error' | 'info';

interface Toast {
  id: number;
  kind: ToastKind;
  message: string;
}

type PushToast = (message: string, kind?: ToastKind) => void;

const ToastContext = createContext<PushToast | null>(null);

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const nextId = useRef(1);

  const dismiss = useCallback((id: number) => {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const push = useCallback<PushToast>(
    (message, kind = 'info') => {
      const id = nextId.current++;
      setToasts((prev) => [...prev.slice(-4), { id, kind, message }]);
      window.setTimeout(() => dismiss(id), kind === 'error' ? 7500 : 4000);
    },
    [dismiss],
  );

  const value = useMemo(() => push, [push]);

  return (
    <ToastContext.Provider value={value}>
      {children}
      <ToastViewport toasts={toasts} onDismiss={dismiss} />
    </ToastContext.Provider>
  );
}

export function useToast(): PushToast {
  const ctx = useContext(ToastContext);
  if (!ctx) throw new Error('useToast must be used inside ToastProvider');
  return ctx;
}

const STYLES: Record<ToastKind, string> = {
  success: 'border-go/45 bg-[#f1faf7] text-go',
  error: 'border-berry/45 bg-[#fdf3f2] text-berry',
  info: 'border-line-strong bg-sheet text-ink',
};

const GLYPH: Record<ToastKind, string> = {
  success: '✓',
  error: '!',
  info: 'i',
};

function ToastViewport({
  toasts,
  onDismiss,
}: {
  toasts: Toast[];
  onDismiss: (id: number) => void;
}) {
  return (
    <div
      aria-live="polite"
      aria-atomic="false"
      className="pointer-events-none fixed right-3 bottom-3 z-50 flex w-[min(24rem,calc(100vw-1.5rem))] flex-col gap-2"
    >
      {toasts.map((t) => (
        <div
          key={t.id}
          role={t.kind === 'error' ? 'alert' : 'status'}
          className={`sheet-in pointer-events-auto flex items-start gap-2.5 rounded-[4px] border px-3 py-2.5 text-[13px] leading-5 shadow-[0_8px_24px_-12px_rgba(20,34,45,0.45)] ${STYLES[t.kind]}`}
        >
          <span
            aria-hidden="true"
            className="mt-0.5 grid h-4 w-4 shrink-0 place-items-center rounded-full border border-current text-[10px] leading-none font-bold"
          >
            {GLYPH[t.kind]}
          </span>
          <span className="min-w-0 flex-1 break-words">{t.message}</span>
          <button
            type="button"
            onClick={() => onDismiss(t.id)}
            aria-label="Dismiss notification"
            className="ml-1 shrink-0 cursor-pointer rounded-[2px] px-1 text-base leading-4 opacity-60 hover:opacity-100 focus-visible:outline-2 focus-visible:outline-current"
          >
            ×
          </button>
        </div>
      ))}
    </div>
  );
}
