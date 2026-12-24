/** Download table columns and their cookie-backed order. */

export type ColumnId =
  | 'type'
  | 'name'
  | 'progress'
  | 'source'
  | 'download'
  | 'upload'
  | 'actions';

export interface ColumnDef {
  id: ColumnId;
  label: string;
  /** Fixed width in pixels; omitted columns share the remaining space. */
  width?: number;
}

export const COLUMNS: ColumnDef[] = [
  { id: 'type', label: 'Type', width: 102 },
  { id: 'name', label: 'Filename' },
  { id: 'progress', label: 'Progress', width: 150 },
  { id: 'source', label: 'Source' },
  { id: 'download', label: 'Download', width: 112 },
  { id: 'upload', label: 'Upload', width: 102 },
  // Fits move up/down + start/stop/delete/details for queued rows without spilling into Upload.
  { id: 'actions', label: 'Actions', width: 200 },
];

export const DEFAULT_COLUMN_ORDER: ColumnId[] = COLUMNS.map((c) => c.id);

export const COLUMN_COOKIE = 'awui_columns';
const COOKIE_MAX_AGE = 60 * 60 * 24 * 365;

const COLUMN_IDS = new Set<string>(DEFAULT_COLUMN_ORDER);

/** Keep valid, de-duplicated columns from `value` and append any missing ones. */
export function normalizeColumnOrder(value: unknown): ColumnId[] {
  if (!Array.isArray(value)) return [...DEFAULT_COLUMN_ORDER];
  const seen = new Set<ColumnId>();
  for (const item of value) {
    if (typeof item === 'string' && COLUMN_IDS.has(item)) {
      seen.add(item as ColumnId);
    }
  }
  const order = DEFAULT_COLUMN_ORDER.filter((id) => seen.has(id));
  // Preserve the user's chosen order for the columns that were present.
  const ordered = [...seen].sort((a, b) => value.indexOf(a) - value.indexOf(b));
  return ordered.length > 0 ? [...ordered, ...order.filter((id) => !seen.has(id))] : [...DEFAULT_COLUMN_ORDER];
}

export function loadColumnOrder(): ColumnId[] {
  if (typeof document === 'undefined') return [...DEFAULT_COLUMN_ORDER];
  try {
    const prefix = `${COLUMN_COOKIE}=`;
    const entry = document.cookie
      .split(';')
      .map((part) => part.trim())
      .find((part) => part.startsWith(prefix));
    if (!entry) return [...DEFAULT_COLUMN_ORDER];
    const raw = decodeURIComponent(entry.slice(prefix.length));
    return normalizeColumnOrder(JSON.parse(raw));
  } catch {
    return [...DEFAULT_COLUMN_ORDER];
  }
}

export function saveColumnOrder(order: ColumnId[]): void {
  if (typeof document === 'undefined') return;
  const value = encodeURIComponent(JSON.stringify(order));
  document.cookie = `${COLUMN_COOKIE}=${value}; Max-Age=${COOKIE_MAX_AGE}; Path=/; SameSite=Lax`;
}

/** Move `source` to `target`'s position. Returns a new array. */
export function moveColumn(order: ColumnId[], source: ColumnId, target: ColumnId): ColumnId[] {
  if (source === target) return order;
  const without = order.filter((id) => id !== source);
  const targetIndex = without.indexOf(target);
  if (targetIndex === -1) return order;
  const next = [...without];
  next.splice(targetIndex, 0, source);
  return next;
}

/** Shift a column one slot earlier/later in the order. */
export function shiftColumn(order: ColumnId[], id: ColumnId, delta: -1 | 1): ColumnId[] {
  const index = order.indexOf(id);
  const target = index + delta;
  if (index === -1 || target < 0 || target >= order.length) return order;
  const next = [...order];
  const [item] = next.splice(index, 1);
  next.splice(target, 0, item);
  return next;
}
