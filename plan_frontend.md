# Frontend redesign plan

Branch: `feat/frontend-redesign`

## Goal

Replace the light, header-and-tabs shell with a dark, air-gap-safe operations console:

- **Sidebar (left, full height)**
  - AriaWebUI logo / wordmark.
  - Live download and upload speed stats.
  - Queue list (dispatch order) with per-queue activity counts. The selected queue is the *active queue*.
  - Running queues (`!paused && openNow`) show a spinner; paused queues show a pause glyph; closed queues show a clock.
  - A `+` icon button beside "Queues" opens queue management (create / edit / reorder / delete).
  - Settings and Logout at the bottom.
  - Collapses into an off-canvas drawer on small screens.
- **Main area**
  - Top bar: active queue name + status, active-queue Start/Stop button, Add download button, connection state.
  - Downloads table for the active queue, with columns:
    `Type | Filename | Progress | Source | Download speed | Upload speed | Queue | Actions`
    - Type distinguishes Magnet, Direct, Torrent and Metalink (the API has four kinds).
    - Filename includes the job status and expands a details row.
    - Progress shows a bar + percentage.
    - Source shows the magnet/server link (or "Uploaded file" for local torrent/metalink uploads).
    - Speed cells show live values while downloading, `—` otherwise.
    - Queue shows the queue name.
    - Actions: Start, Stop, Delete (icon buttons with accessible labels/tooltips) plus a details toggle.
  - Column order is changed by dragging column headers (and via left/right buttons in the "Columns" popover for keyboard/touch). Order is persisted in a `awui_columns` cookie.
  - Details row preserves existing advanced behavior: schedule/countdown + edit schedule, queued reorder up/down and move-to-queue, done/total, ETA, directory, connection count, error text.
- **Settings dialog**: General settings (`SettingsTab`) and Bandwidth rules (`BandwidthTab`) in dark-themed scrollable dialogs.
- **Add download dialog**: existing link/upload form in a dialog, pre-selecting the active queue.
- **Queue management dialog**: existing `QueueManager` re-themed for dark UI (plus icon in sidebar opens it).
- **Auth / connection states**: dark login screen and splash; global queue-paused / disconnected banners in the main area.

## Action semantics

- **Start** (`Play`): `resume` for paused, `start-now` for queued/scheduled, `retry` for failed/canceled; disabled for downloading/completed.
- **Stop** (`Square`): `pause` for downloading, `cancel` for queued/scheduled; disabled for paused/completed/failed/canceled.
- **Delete** (`Trash2`): opens a confirmation block in the details row with an optional "also delete files" checkbox before calling the existing delete endpoint.

## Visual system

- Dark slate/near-black palette with cyan/teal accent, amber for paused/warning, rose for errors, emerald for success.
- Locally bundled fonts only (system stacks for sans, monospace for data). No external font, CSS, or icon CDN.
- `lucide-react` icons imported as React components and bundled by Vite.
- Tailwind CSS v4 compiled locally through `@tailwindcss/vite`; custom utility classes and design tokens in `index.css`.
- Dense desktop table; horizontal scroll inside the table on narrow screens; sidebar becomes a drawer under `xl`.

## Implementation steps

1. Add `lucide-react` to `frontend/package.json` and update the lockfile (bundled at build time, no runtime CDN).
2. Rework `index.css` tokens/component classes for dark mode, custom scrollbars, focus rings, and reduced-motion handling.
3. Add column-order module (`src/columns.ts`) with column definitions, cookie load/save, drag + button reorder helpers.
4. Add shared UI primitives (`Modal`, `IconButton`) and dark-state fixes for `Toasts`, `LoginScreen`, `ScheduleFields`, `SettingsTab`, `BandwidthTab`, `AddDownloadForm`, `QueueManager`.
5. Build new sidebar (`Sidebar.tsx`) and main shell (`App.tsx`).
6. Build the downloads table (`DownloadsTable.tsx` + `DownloadRow.tsx`) implementing all columns, actions, details row, memoization, and column reordering.
7. Update dialogs for Add download and Settings, wire active queue selection, queue start/stop, global pause banner, logout.
8. Remove superseded light-shell components (`Header`, `ActiveTab`, `QueueTab`, `HistoryTab`, `JobRow`) once nothing imports them; keep shared behavior in the table/details rows.
9. Update docs that describe the frontend layout (`README.md` §9, `USAGE.md` if it names old tabs).
10. Verify: `npx tsc --noEmit`, `npm run build`, check raw JS budget (< 600 KB), confirm `dist` has no external CDN URLs, and visually exercise the built UI (or dev server with a mock backend) at desktop and mobile widths.

## Out of scope / constraints

- No backend/API/schema changes.
- No polling timers; SSE remains the only live source. Countdown tick only while a scheduled job is visible.
- Dynamic imports are not required; lucide icons should be imported by name (tree-shaken) to keep the bundle small.

## Status / verification (2026-12-22)

All steps implemented on `feat/frontend-redesign`. No backend/API/schema files changed.

- `npx tsc --noEmit` — clean.
- `npm run build` — clean. Output: `index.html` 0.91 kB, CSS 49.49 kB (gzip 9.20 kB), raw JS 344.88 kB / 344,877 bytes (gzip 99.61 kB) — under the 600,000-byte raw JS budget.
- Air-gap check: no external `http(s)` asset/CDN URLs in `dist` (only SVG namespace strings and the `example.com` placeholder link text); fonts use local system stacks; icons are bundled from `lucide-react`.
- Visual/interaction check via the dev server against a mock `/api` backend (since `aria2c`/Docker are not available on this host) at mobile (575px) and desktop (1500px) widths: sidebar + active-queue stats/queues, table rendering, expandable details row, delete confirm, Add download dialog (+ Escape close), Settings dialog General/Bandwidth tabs, queue manager dialog, active-queue Start/Stop toggle with toast, column reorder via the Columns popover (persisted in the `awui_columns` cookie across reload) and via HTML5 header drag-and-drop. No browser console errors.
- Superseded `Header`, `ActiveTab`, `QueueTab`, `HistoryTab`, and `JobRow` components removed.
- Docs updated: `README.md` §9, `USAGE.md` UI/queue/scheduling sections, `frontend/index.html` dark color-scheme + theme-color.
- Not run: backend gates/real aria2 integration (no backend changes; `aria2c`/Docker unavailable on host).
