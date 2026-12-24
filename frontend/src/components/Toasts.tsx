import {
  createContext,
  useCallback,
  useContext,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { Check, Info, TriangleAlert, X } from 'lucide-react';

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
  success: 'border-go/35 bg-[#0d1d19] text-go',
  error: 'border-berry/35 bg-[#211017] text-berry',
  info: 'border-line-strong bg-[#111b26] text-ink',
};

function ToastIcon({ kind }: { kind: ToastKind }) {
  if (kind === 'success') return <Check className="h-4 w-4 shrink-0" aria-hidden="true" />;
  if (kind === 'error') return <TriangleAlert className="h-4 w-4 shrink-0" aria-hidden="true" />;
  return <Info className="h-4 w-4 shrink-0 text-cobalt" aria-hidden="true" />;
}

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
      className="toast-viewport pointer-events-none fixed right-3 bottom-3 z-[70] flex w-[min(24rem,calc(100vw-1.5rem))] flex-col gap-2"
    >
      {toasts.map((t) => (
        <div
          key={t.id}
          role={t.kind === 'error' ? 'alert' : 'status'}
          className={`sheet-in pointer-events-auto flex items-start gap-2.5 rounded-xl border px-3.5 py-3 text-[13px] leading-5 shadow-[0_18px_50px_-12px_rgba(0,0,0,0.85)] ${STYLES[t.kind]}`}
        >
          <span className="mt-0.5">
            <ToastIcon kind={t.kind} />
          </span>
          <span className="min-w-0 flex-1 break-words">{t.message}</span>
          <button
            type="button"
            onClick={() => onDismiss(t.id)}
            aria-label="Dismiss notification"
            className="ml-1 shrink-0 cursor-pointer rounded-md p-0.5 opacity-60 hover:opacity-100 focus-visible:outline-2 focus-visible:outline-current"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      ))}
    </div>
  );
}
