# Frontend and API Documentation

This document describes the HTTP/JSON API exposed by the AriaWebUI backend and the
React single-page frontend that consumes it. For product requirements, deployment,
and user instructions see [README.md](README.md), [USAGE.md](USAGE.md), and
[AGENTS.md](AGENTS.md).

## Contents

1. [Architecture overview](#1-architecture-overview)
2. [API conventions](#2-api-conventions)
3. [Data models](#3-data-models)
4. [API reference](#4-api-reference)
5. [Server-Sent Events](#5-server-sent-events)
6. [Frontend overview](#6-frontend-overview)
7. [Frontend modules](#7-frontend-modules)
8. [Frontend components](#8-frontend-components)
9. [UI behavior and invariants](#9-ui-behavior-and-invariants)
10. [Build and development](#10-build-and-development)

---

## 1. Architecture overview

- The Rust/axum backend serves both the API under `/api` and the built static
  frontend (`frontend/dist` copied to `static_dir`) with SPA fallback to
  `index.html`.
- The frontend is a React 19 + TypeScript + Vite + Tailwind v4 single-page app.
  It holds no persistent state of its own: SQLite in the backend is the source of
  truth (jobs, queues, speed rules, settings).
- Live state arrives over one `EventSource('/api/events')` connection. The
  frontend does not poll with timers; the only browser timers are the scheduled
  job countdown, one `setTimeout` per queue at its next window boundary, and
  toast auto-dismiss.
- Authentication is optional (`APP_PASSWORD`). When enabled, login sets the
  `HttpOnly` cookie `ariawebui_session`; sessions live in backend memory and do
  not survive a restart.

---

## 2. API conventions

### Base path and content types

- All API routes are under `/api`. Unknown non-API paths fall back to the SPA.
- Request and response JSON use **camelCase** keys; database columns use
  `snake_case`.
- All timestamps are **UTC epoch seconds** (`i64`). Minute-of-day values are
  integers `0..=1440` in a named IANA timezone.
- Bodies for `POST`, `PUT`, `PATCH`, and `DELETE` must be sent with
  `Content-Type: application/json` (or `multipart/form-data` for uploads).
  This is a CSRF guard enforced before authentication and applies even to
  body-less actions such as `POST /api/jobs/{id}/pause`; send `{}`. Requests with
  any other or missing content type receive `400 bad_request`.
- JSON body limit is **12 MiB**; uploaded `.torrent`/`.metalink` files are capped
  at **10 MiB**.
- The frontend `apiFetch` wrapper adds the JSON content type and `{}` bodies
  automatically.
- No CORS headers are configured; the frontend is served same-origin (or proxied
  by Vite in development).

### Authentication and CSRF

- When `APP_PASSWORD` is empty, all routes are open (startup emits a warning).
- When set, the middleware accepts a valid `ariawebui_session` cookie for every
  route except:
  - `GET /api/health`
  - `POST /api/auth/login`
- Missing/invalid session cookie → `401 unauthorized`.
- Login sets `ariawebui_session=<64 hex chars>; HttpOnly; SameSite=Lax; Path=/`
  and appends `; Secure` when `APP_COOKIE_SECURE` is `1` or `true`. Logout
  removes only the caller's token and clears the cookie (`Max-Age=0`).
- Password comparison is constant-time with a 250 ms delay on mismatch.

### Error format

All `AppError` responses use:

```json
{
  "error": {
    "code": "bad_request",
    "message": "human-readable description"
  }
}
```

| HTTP status | `code` | Meaning |
|-------------|--------|---------|
| 400 | `bad_request` | Invalid input, invalid JSON, CSRF content-type failure, validation errors |
| 401 | `unauthorized` | Missing session or wrong password |
| 404 | `not_found` | Unknown job, queue, or speed rule |
| 409 | `invalid_state` | Illegal state transition, duplicate queue/rule name, deleting default queue, deleting a non-empty queue without `moveTo` |
| 500 | `internal` | Database/aria2/filesystem failure |

The frontend maps these to `ApiError { status, code, message }` and triggers the
login screen on any `401`.

### Static asset caching

- `/assets/*` → `Cache-Control: public, max-age=31536000, immutable`
- `/` and `*.html` → `Cache-Control: no-cache`
- Responses are compressed by `tower-http` compression.

---

## 3. Data models

### 3.1 `Job`

```json
{
  "id": "uuid",
  "kind": "uri",
  "uris": ["https://example.com/file.iso"],
  "name": "file.iso",
  "dir": "movies",
  "queueId": "default",
  "options": { "maxDownloadLimit": "1048576" },
  "status": "queued",
  "position": 3,
  "scheduledAt": null,
  "repeat": null,
  "timezone": "UTC",
  "totalLength": 0,
  "completedLength": 0,
  "errorCode": null,
  "errorMessage": null,
  "createdAt": 1766300000,
  "startedAt": null,
  "finishedAt": null
}
```

- `kind`: `uri | magnet | torrent | metalink`
- `status`: `scheduled | queued | downloading | paused | completed | failed | canceled`
- `repeat`: `daily | weekly | null`
- `uris`: `null` for torrent/metalink jobs once stored; `[]` initially for uploads.
- Internal fields (`source_file`, `aria2_gid`, `aria2_status`, `updated_at`,
  `seeder` storage flag) are never serialized.
- Live fields are present **only while downloading** (omitted otherwise):
  - `downloadSpeed` (bytes/s)
  - `uploadSpeed` (bytes/s)
  - `connections` (number)
  - `seeder` (boolean, true while seeding a completed torrent)

Per-job `options` is a whitelist. Unknown keys → `400`:

| camelCase key | aria2 key | Validation |
|---------------|-----------|------------|
| `out` | `out` | string, plain basename (`/`, `\`, NUL rejected; ≤255 chars) |
| `maxDownloadLimit` | `max-download-limit` | non-negative integer (number or numeric string) |
| `split` | `split` | integer `1..=16` (number or numeric string) |
| `maxConnectionPerServer` | `max-connection-per-server` | integer `1..=16` (number or numeric string) |
| `header` | `header` | string or array of strings |
| `referer` | `referer` | string |
| `userAgent` | `user-agent` | string |
| `seedTime` | `seed-time` | non-negative integer |
| `selectFile` | `select-file` | string matching digits, `,`, `-` (e.g. `1,3-5`) |

`dir` is validated as a relative POSIX path: empty (download root) or ≤255 chars
with no leading `/`, no `\`, `:`, NUL, and no empty, `.` or `..` segments.

### 3.2 `Queue`

```json
{
  "id": "uuid-or-default",
  "name": "Night",
  "position": 1,
  "paused": false,
  "maxConcurrent": 2,
  "schedule": {
    "startMinute": 1320,
    "endMinute": 120,
    "days": [1, 2, 3, 4, 5],
    "timezone": "Europe/Berlin"
  },
  "stats": { "active": 1, "waiting": 3, "stopped": 10 },
  "openNow": true,
  "nextChangeAt": 1766378400,
  "createdAt": 1766300000,
  "updatedAt": 1766300000
}
```

- `maxConcurrent`: `1..64` or `null` (inherit global `settings.maxConcurrent`).
- `schedule`: `null` (always open) or a recurring weekly window:
  - `startMinute`, `endMinute`: `0..=1440`, must differ; end is exclusive.
  - `startMinute > endMinute` crosses midnight; the `days` mask refers to the
    **start day**.
  - `days`: non-empty, unique subset of `0..6` (0 = Sunday), stored sorted.
  - `timezone`: valid IANA zone (defaults to `"UTC"` when omitted/blank).
  - DST rule: nonexistent local times (spring-forward gap) shift forward to the
    first valid instant; ambiguous times pick the earlier instant.
- `stats` counts jobs in the queue:
  - `active`: `downloading`
  - `waiting`: `queued` + `scheduled`
  - `stopped`: `completed` + `failed` + `canceled`
  - (`paused` jobs are not included in any counter.)
- `openNow`: not paused and inside its window (or no window).
- `nextChangeAt`: next UTC epoch at which the window opens/closes, or `null` when
  there is no schedule.
- The built-in queue has id `default`; it can be renamed but never deleted.

### 3.3 `SpeedRule`

```json
{
  "id": "uuid",
  "name": "Work hours",
  "position": 0,
  "enabled": true,
  "startMinute": 540,
  "endMinute": 1020,
  "days": [1, 2, 3, 4, 5],
  "timezone": "Europe/Berlin",
  "downloadLimit": 1048576,
  "uploadLimit": 131072,
  "createdAt": 1766300000,
  "updatedAt": 1766300000
}
```

- Window fields follow the same validation and DST rules as `QueueSchedule`.
- `downloadLimit` / `uploadLimit` are bytes per second; `0` means unlimited.
- Evaluation order is `position` ascending. The **first enabled matching rule
  wins**; if none matches, the Settings overall limits apply.
- Names are trimmed, 1..64 chars, and unique (case-insensitive); duplicates → `409`.

### 3.4 `EffectiveLimits`

```json
{ "downloadLimit": 1048576, "uploadLimit": 131072, "ruleId": "uuid-or-null" }
```

`ruleId` is `null` when the Settings fallback is in effect.

### 3.5 `Overview`

```json
{
  "downloadSpeed": 0,
  "uploadSpeed": 0,
  "active": 1,
  "waiting": 2,
  "stopped": 5,
  "queuePaused": false,
  "aria2Connected": true,
  "effectiveDownloadLimit": 1048576,
  "effectiveUploadLimit": 131072
}
```

- `active` = count of `downloading` jobs; `waiting` = `queued` + `scheduled`;
  `stopped` = `completed` + `failed` + `canceled`.
- `downloadSpeed` / `uploadSpeed` are sums over live aria2 progress.
- `effectiveDownloadLimit` / `effectiveUploadLimit` are the currently active
  limits in bytes/s (`0` = unlimited).

### 3.6 `Settings`

```json
{
  "maxConcurrent": 3,
  "maxOverallDownloadLimit": 0,
  "maxOverallUploadLimit": 0,
  "seedTime": 0,
  "queuePaused": false,
  "split": 5,
  "maxConnectionPerServer": 5
}
```

- `maxConcurrent`: global concurrency cap, `1..64`.
- `maxOverallDownloadLimit` / `maxOverallUploadLimit`: bytes/s, `0` unlimited;
  these are the **fallback** used when no bandwidth rule matches.
- `seedTime`: seeding duration in minutes; `0` stops seeding on completion.
- `queuePaused`: global queue pause flag.
- `split`: connections per download (`1..16`, aria2 `split`).
- `maxConnectionPerServer`: connections per server per download (`1..16`, aria2
  `max-connection-per-server`); set both above 1 for multi-connection downloads.

### 3.7 `Snapshot`, SSE deltas

```ts
interface Snapshot {
  jobs: Job[];
  overview: Overview;
  queues: Queue[];
}

interface JobsDelta {
  jobs: Job[];
  removed: string[];
}

interface QueuesDelta {
  queues: Queue[];
}
```

---

## 4. API reference

### 4.1 Authentication

#### `POST /api/auth/login`

Body: `{ "password": "..." }`

- `204 No Content` on success, sets `ariawebui_session` cookie. If no password
  is configured, also returns `204` without setting a cookie.
- `401 unauthorized` on mismatch (after a 250 ms delay).

#### `POST /api/auth/logout`

Body: `{}`. Removes the caller's session token and clears the cookie.
Returns `204 No Content`.

### 4.2 System

#### `GET /api/health` (no auth required)

- `200`: `{ "ok": true, "aria2": { "connected": true, "version": "1.x.y" } }`
- `503`: `{ "ok": false, "aria2": { "connected": false, "version": null } }`

#### `GET /api/overview`

Returns `Overview` (§3.5).

### 4.3 Jobs

#### `GET /api/jobs`

Query parameters:

- `status`: optional status filter (e.g. `downloading`).
- `queueId`: optional queue id filter.

Returns `Job[]` with live fields merged in for active downloads.

#### `POST /api/jobs` (JSON)

```json
{
  "kind": "uri",
  "uris": ["https://example.com/a.iso"],
  "dir": "movies",
  "queueId": "default",
  "options": { "maxDownloadLimit": "1048576" },
  "scheduledAt": 1766378400,
  "repeat": "daily",
  "timezone": "Europe/Berlin"
}
```

- `kind` must be `uri` or `magnet` for JSON (torrent/metalink require multipart).
- `uri`: one or more `http://`, `https://`, `ftp://`, `sftp://` URLs with no
  whitespace/control characters.
- `magnet`: exactly one string starting with `magnet:?` (at least 12 chars).
- `dir` defaults to empty (download root) and is validated as above.
- `queueId` defaults to `default`; unknown queue → `400`.
- `scheduledAt` is a UTC epoch. If in the future → job is `scheduled`;
  otherwise the job is `queued`.
- `repeat` (`daily`/`weekly`) requires a future `scheduledAt`.
- `timezone` defaults to `UTC` and must be a valid IANA name.

Returns `201 Created` with the `Job`.

#### `POST /api/jobs` (multipart/form-data)

Fields:

| Field | Required | Notes |
|-------|----------|-------|
| `kind` | yes | `torrent` or `metalink` |
| `file` | yes | Uploaded file, ≤10 MiB, must be non-empty |
| `dir` | no | Validated as above |
| `queueId` | no | Defaults to `default`; unknown → `400` |
| `options` | no | JSON object encoded as text |
| `scheduledAt` | no | Epoch seconds as text |
| `repeat` | no | `daily` or `weekly` |
| `timezone` | no | IANA name |

- Torrent files must start with `d` (bencoded dictionary); metalink files must
  contain `<metalink` in the first 2048 bytes.
- The upload is persisted under `<config_dir>/uploads/<job_id>.{torrent,metalink}`
  so it survives restarts. The original filename is used as a display name hint.
- Returns `201 Created` with the `Job`.

#### `PATCH /api/jobs/{id}`

Allowed only while the job is `scheduled` or `queued`; otherwise
`409 invalid_state`. Partial body (all fields optional):

```json
{
  "scheduledAt": 1766378400,
  "repeat": "daily",
  "timezone": "Europe/Berlin",
  "dir": "movies",
  "options": { "out": "renamed.iso" },
  "queueId": "uuid"
}
```

- `scheduledAt`: future timestamp → status becomes `scheduled`; `null` or a past
  timestamp clears scheduling (and moves `scheduled` → `queued`). A `queued` job
  that still holds a paused aria2 GID cannot be rescheduled (`409`).
- `repeat`: `daily | weekly | null`; setting a repeat requires `scheduledAt` to
  remain set (`400` otherwise).
- `dir`, `options`, `timezone`: validated as above; `options` replaces the whole
  whitelisted options map.
- `queueId`: must reference an existing queue; when changed, the job is appended
  to the target queue's positions.

Returns the updated `Job`.

#### `DELETE /api/jobs/{id}[?deleteFiles=true]`

- Removes the job (any status), force-removes its aria2 GID and result if any.
- With `deleteFiles=true`, removes the downloaded file and its `.aria2` sidecar
  when the job has a valid `name`, the file is inside `download_dir`, and no
  other job shares the same `dir` + `name`. Shared/missing/out-of-tree files are
  left alone.
- Returns `200`: `{ "ok": true, "filesDeleted": ["/downloads/..."] }`.

#### `POST /api/jobs/{id}/pause`

- Valid for `downloading` or `queued` jobs with an active aria2 GID; force-pauses
  in aria2, sets status `paused`, frees the active slot, and drops live stats.
- No GID → `409 invalid_state`. Returns the updated `Job`.

#### `POST /api/jobs/{id}/resume`

- Valid for `paused` jobs.
- If the global queue is not paused, the queue is open, and both the global and
  per-queue concurrency limits have room: unpauses the existing GID (or, if the
  GID disappeared, clears it and re-queues) → `downloading`.
- Otherwise the job becomes `queued` while keeping its paused GID; the dispatcher
  unpauses it when a slot opens.
- Returns the updated `Job`.

#### `POST /api/jobs/{id}/cancel`

- Valid from `scheduled`, `queued`, `downloading`, or `paused`.
- Force-removes the GID and query result, clears GID/aria2 status, sets status
  `canceled` and `finishedAt`. Returns the updated `Job`.

#### `POST /api/jobs/{id}/retry`

- Valid from `failed` or `canceled`.
- Clears GID, error, timestamps, progress, schedule and repeat; sets `queued`
  and appends the job to the end of its queue. Returns the updated `Job`.

#### `POST /api/jobs/{id}/start-now`

- Valid from `scheduled` or `queued`.
- Clears `scheduledAt`/`repeat`, sets `queued`, and prepends the job to its queue
  (it still waits for queue open state and a free slot). Returns the updated
  `Job`.

#### Job state transitions

The transition table in `services/jobs.rs::next_status` is authoritative:

| From | Action | To |
|------|--------|----|
| queued | schedule | scheduled |
| scheduled | schedule | scheduled |
| scheduled | due | queued |
| queued | dispatch | downloading |
| downloading | pause | paused |
| queued | pause | paused |
| downloading | slot free | paused |
| paused | resume | queued |
| downloading | complete | completed |
| downloading / queued / paused | fail | failed |
| scheduled / queued / downloading / paused | cancel | canceled |
| failed / canceled | retry | queued |
| scheduled / queued | start-now | queued |

Invalid transitions return `409 invalid_state`.

### 4.4 Queues

#### `GET /api/queues`

Returns `Queue[]` ordered by `position, id`.

#### `POST /api/queues`

Body:

```json
{
  "name": "Night",
  "maxConcurrent": 2,
  "schedule": {
    "startMinute": 1320,
    "endMinute": 120,
    "days": [0, 1, 2, 3, 4, 5, 6],
    "timezone": "Europe/Berlin"
  }
}
```

- `name`: trimmed, 1..64 chars; duplicate (case-insensitive) → `409`.
- `maxConcurrent`: optional `1..64` or `null`.
- `schedule`: optional window (all four fields required when present; timezone
  defaults to `UTC` if blank).
- New queues are appended to the end of dispatch order and start unpaused.

Returns `201 Created` with the `Queue`.

#### `PATCH /api/queues/{id}`

Partial body of `{ "name", "maxConcurrent", "schedule" }`:

- `maxConcurrent: null` resets to inherit the global cap.
- `schedule: null` clears the window; when present it must contain the full
  window (`startMinute`, `endMinute`, `days`, optional `timezone`).
- Duplicate name → `409`; unknown id → `404`.

Returns the updated `Queue`.

#### `DELETE /api/queues/{id}?moveTo=<queueId>`

- `default` queue → `409 invalid_state`.
- Unknown queue → `404`.
- If the queue contains any jobs (any status) and `moveTo` is missing, empty,
  points to the same queue, or points to a nonexistent queue → `409 invalid_state`.
- Otherwise all jobs move to `moveTo`, appended to that queue's positions, then
  the queue is deleted.
- Returns `{ "ok": true }`.

#### `POST /api/queues/{id}/pause` / `POST /api/queues/{id}/resume`

Body `{}`. Sets the per-queue `paused` flag; running downloads continue. Returns
the updated `Queue`.

#### `POST /api/queues/{id}/stop-all`

Body `{}`. Stops the queue, clears `manual_start` on every job in it, and
immediately pauses every `downloading` job that has an aria2 GID. Unknown queue
→ `404`. Returns `{ "ok": true, "stopped": <number paused> }`; job and queue
updates also arrive over SSE.

#### `PUT /api/queues/order`

Body: `{ "ids": ["q1", "q2", ...] }`. `ids` must be a permutation of **all**
queue ids (no duplicates, no missing/extra ids), otherwise `400`; rewrites
`position` to `0..n` in one transaction. Returns `{ "ok": true }`.

#### `PUT /api/queues/{id}/order`

Body: `{ "ids": [...] }`. `ids` must be a permutation of all **`queued`** job ids
in that queue, otherwise `400`; unknown queue → `404`. Rewrites per-queue job
positions. Returns `{ "ok": true }`.

#### Legacy queue endpoints

- `PUT /api/queue/order` — alias for `PUT /api/queues/default/order`.
- `POST /api/queue/pause` / `POST /api/queue/resume` — set the global
  `settings.queuePaused` flag and return the updated `Settings`.

### 4.5 Speed rules

#### `GET /api/speed-rules`

Returns `SpeedRule[]` ordered by `position, id`.

#### `POST /api/speed-rules`

```json
{
  "name": "Work hours",
  "enabled": true,
  "startMinute": 540,
  "endMinute": 1020,
  "days": [1, 2, 3, 4, 5],
  "timezone": "Europe/Berlin",
  "downloadLimit": 1048576,
  "uploadLimit": 131072
}
```

- `name`, `startMinute`, `endMinute`, `days` are required.
- `enabled` defaults to `true`; `timezone` defaults to `UTC`; limits default to
  `0` (unlimited).
- New rules are appended to the end of evaluation order.
- Duplicate name → `409`.

Returns `201 Created` with the `SpeedRule`.

#### `PATCH /api/speed-rules/{id}`

Partial update of any field above. When any window field (`startMinute`,
`endMinute`, `days`, `timezone`) is supplied, the combined resulting window is
validated. Negative limits → `400`; duplicate name → `409`; unknown id → `404`.
Returns the updated `SpeedRule`.

#### `DELETE /api/speed-rules/{id}`

Deletes the rule; unknown id → `404`. Returns `{ "ok": true }`.

#### `PUT /api/speed-rules/order`

Body `{ "ids": [...] }`, a permutation of all rule ids; otherwise `400`.
Rewrites evaluation order. Returns `{ "ok": true }`.

#### `GET /api/speed-rules/active`

Returns `EffectiveLimits` (§3.4) evaluated at the current time.

Every speed-rule mutation immediately re-applies the effective limits to aria2
and notifies the bandwidth watcher; rule changes and active limits also survive
aria2 respawns and container restarts because they are stored in SQLite.

### 4.6 Settings

#### `GET /api/settings`

Returns `Settings` (§3.6).

#### `PUT /api/settings`

Partial body; all fields optional:

```json
{
  "maxConcurrent": 3,
  "maxOverallDownloadLimit": 0,
  "maxOverallUploadLimit": 0,
  "seedTime": 0,
  "queuePaused": false,
  "split": 5,
  "maxConnectionPerServer": 5
}
```

- `maxConcurrent` must be `1..64`; `split` and `maxConnectionPerServer` must be
  `1..16`; other numeric fields are non-negative.
- Returns the updated `Settings`.
- Persists to SQLite, re-applies limits to aria2 using the effective bandwidth
  rule (fallback = the submitted overall limits), notifies the bandwidth watcher
  and dispatcher, and emits updated overview stats.

#### `POST /api/aria2/restart`

Requests a graceful restart of the supervised `aria2c` process. Returns
`{ "ok": true }` immediately; the supervisor stops the child gracefully,
respawns it right away, and reconciles jobs/settings. Returns `409`
(`invalid_state`) while the app is shutting down.

---

## 5. Server-Sent Events

### `GET /api/events`

- Authenticated like every other route except `/api/health` and login.
- Response is `text/event-stream` with a keep-alive comment every 15 seconds.
- The backend subscribes to the broadcast channel before building the snapshot,
  so no event between subscription and snapshot is lost.
- Broadcast capacity is 64; if a client lags, it receives `resync` and the
  frontend refetches the snapshot via HTTP.

### Event frames

| Event | Data | When |
|-------|------|------|
| `snapshot` | `{ "jobs": Job[], "overview": Overview, "queues": Queue[] }` | First frame on every connection |
| `jobs` | `{ "jobs": Job[], "removed": string[] }` | A job is created, changed, or deleted |
| `stats` | `{ "overview": Overview }` | Overview changed (speeds/progress, counts, queue pause, aria2 connectivity, effective limits at rule boundaries) |
| `queues` | `{ "queues": Queue[] }` | Full queue list; emitted only when the list changed |
| `resync` | `{}` | Subscriber lagged behind the broadcast buffer |

Idle SSE stays silent; overview and queue frames are only emitted when their
content changed.

---

## 6. Frontend overview

- **Stack:** React 19, TypeScript, Vite 6, Tailwind CSS v4 (`@tailwindcss/vite`),
  no UI component library, no router, no data-fetching library.
- **Entry point:** `src/main.tsx` mounts `<App />` from `src/App.tsx`.
- **Providers:** `App` wraps `Shell` in `ToastProvider` (notifications) and
  `StoreProvider` (global state + SSE lifecycle).
- **State:** `StoreProvider` holds `jobs` (map by id), `queues` (array),
  `overview`, `auth` (`loading | ok | needsLogin`) and `connected` (SSE status).
  Components fetch list-only resources (speed rules, settings) directly.
- **Mutations:** Always go through `api.ts`; the authoritative response or SSE
  frames update the UI. On errors components show a toast and refresh the
  snapshot when appropriate.
- **No polling:** Only one `EventSource('/api/events')` in the store. No
  `setInterval` polling loops.

---

## 7. Frontend modules

### `src/types.ts`

TypeScript mirrors of all API JSON shapes: `Job`, `Kind`, `Status`, `Repeat`,
`Queue`, `QueueSchedule`, `QueueStats`, `SpeedRule`, `EffectiveLimits`,
`Overview`, `Settings`, `Health`, `Snapshot`, `JobsDelta`, `QueuesDelta`, and
request body helpers (`CreateJobJson`, `QueueScheduleInput`, `CreateQueueJson`,
`CreateSpeedRuleJson`).

### `src/api.ts`

- `class ApiError extends Error { status, code, message }`.
- `apiFetch<T>(path, init)`:
  - Adds `Content-Type: application/json` for `POST/PUT/PATCH/DELETE` unless the
    body is `FormData` or the header is already set.
  - Sends `credentials: 'same-origin'`.
  - Parses `{ error: { code, message } }` error bodies into `ApiError`.
  - Calls the registered unauthorized handler on `401` and throws.
  - Returns `undefined` for `204` responses; otherwise parses JSON.
- `setUnauthorizedHandler(fn)` lets the store flip to the login screen when any
  API call receives `401`.
- `api` object groups every endpoint:
  - Overview/jobs/settings: `overview`, `jobs`, `settings`, `updateSettings`,
    `createJob`, `createUpload`, `patchJob`, `action`, `deleteJob`.
  - Queues: `queues`, `createQueue`, `patchQueue`, `deleteQueue`,
    `pauseQueueById`, `resumeQueueById`, `reorderQueues`, `reorderQueueJobs`.
  - Legacy queue aliases: `reorderQueue`, `pauseQueue`, `resumeQueue`.
  - Bandwidth: `speedRules`, `createSpeedRule`, `patchSpeedRule`,
    `deleteSpeedRule`, `reorderSpeedRules`, `activeSpeedRule`.
  - Auth: `login`, `logout`.
- `fetchSnapshot()` runs `api.jobs()`, `api.overview()`, and `api.queues()` in
  parallel and returns `{ jobs, overview, queues }`.

### `src/store.tsx`

Exports `StoreProvider` and `useApp()` (`{ state, refresh, logout,
markLoggedIn }`).

- `AppState`: `{ jobs: Record<string, Job>, queues: Queue[], overview: Overview,
  auth: AuthState, connected: boolean }`.
- Reducer actions:
  - `snapshot`: replaces the jobs map, queues (when present), and overview.
  - `delta`: upserts `delta.jobs`, deletes `delta.removed`; returns the same
    state object if nothing changed (avoids needless renders on every job tick).
  - `queues`: replaces the queue list.
  - `overview`: replaces overview.
  - `auth`: sets auth; resets `connected` to false unless auth is `ok`.
  - `connected`: updates SSE connection flag only when it changes.
- Auth probe on mount: calls `GET /api/overview`. `401` → `needsLogin`; success
  → `ok`; other failure (backend unreachable) still enters `ok` so the reconnect
  banner is visible.
- `setUnauthorizedHandler` flips `ok` → `needsLogin` on any later `401`.
- SSE lifecycle (only while `auth === 'ok'`):
  1. Calls `refresh()` (HTTP snapshot) immediately.
  2. Opens `new EventSource('/api/events', { withCredentials: true })`.
  3. Handles `snapshot` (sets state + `connected: true`), `jobs` (applies delta),
     `queues` (full list), `stats` (overview), `resync` (calls `refresh()`).
  4. `onopen`: marks connected; if a previous error occurred, triggers
     `refresh()` to catch up.
  5. `onerror`: marks disconnected and performs a `GET /api/overview` probe so a
     `401` (expired session after restart) leads to the login screen.
  6. Cleanup closes the EventSource and ignores late callbacks.
- `logout()` calls the logout endpoint (ignoring errors) and switches to
  `needsLogin`.

### `src/actions.ts`

`useJobActions()` returns stable callbacks (`run`, `pause`, `resume`, `cancel`,
`retry`, `startNow`) that call the job action endpoints, show error toasts, and
refresh the snapshot on non-401 failures. Callbacks are memoized so memoized
`JobRow` components keep stable props.

### `src/format.ts`

Pure formatting helpers:

- Bytes/speeds/durations/ETA/percent: `formatBytes`, `formatSpeed`,
  `formatDuration`, `formatEta`, `formatPct`.
- Dates/countdown: `toLocalString(epoch, timezone?)`, `countdown`,
  `localTimeZone`, `epochToLocalInputValue`, `localInputValueToEpoch`,
  `serverNow`, `durationBetween`.
- Job display name derivation: `jobDisplayName` (name → metadata placeholder →
  magnet `dn`/btih → URL filename/host → "Untitled download").
- Schedule helpers: `DAY_LABELS` (Sun..Sat), `ALL_DAYS`, `minutesToTime`
  (supports `24:00`), `timeToMinutes`, `formatDays` ("Every day", "Weekdays",
  "Weekends", else short names), `formatWindow`.

### `src/index.css`

Tailwind v4 import plus custom theme tokens (`ink`, `paper`, `mist`, `sheet`,
`line`, `cobalt`, `signal`, `go`, `berry`, `muted`, font stacks) and shared
component classes (`btn`, `btn-primary`, `btn-danger`, `btn-ghost`, `btn-sm`,
`field`, `label`, `rail-row`, `badge`, progress bar animations).

---

## 8. Frontend components

### `App.tsx` (`App`, `Shell`)

- Top-level layout: `ToastProvider` → `StoreProvider` → `Shell`.
- `Shell` renders:
  - `Splash` while auth is `loading`.
  - `LoginScreen` while auth is `needsLogin`.
  - Otherwise `Header`, status banners (live connection lost; global queue
    paused), `AddDownloadForm`, the tab container, footer, and `QueueManager`.
- Local UI state:
  - `tab`: `active | queue | history | bandwidth | settings` (default `active`).
  - `selectedQueueId`: `'all'` or a queue id; falls back to `'all'` if the
    selected queue disappears.
  - `manageQueues`: whether `QueueManager` dialog is open.
  - `queuePending`: disables global pause/resume buttons while in flight.
- Job derivation:
  - `jobs = Object.values(state.jobs)`.
  - `scopedJobs` filters by `queueId` unless the view is `'all'`.
  - `active`: `downloading` or `paused`; `queued`: `queued`; `scheduled`:
    `scheduled`; `history`: `completed | failed | canceled`.
- Tabs: Active (count), Queue (queued + scheduled count), History (count),
  Bandwidth, Settings. Tab panels are rendered lazily.
- `AddDownloadForm` receives `defaultQueueId` from the selected header queue
  (`undefined` in the "All" view), which pre-selects that queue.
- Global queue pause/resume calls the legacy `/api/queue/pause|resume` endpoints;
  running downloads keep going.

### `components/Header.tsx`

Props: `overview`, `connected`, `queues`, `selectedQueueId`, `onSelectQueue`,
`onManageQueues`, `onPauseQueue`, `onResumeQueue`, `onOpenSettings`, `onLogout`.

- Shows overall download/upload speeds, live indicator, and an `aria2 offline`
  badge when `overview.aria2Connected` is false.
- **Queue view** switcher: `All` button (badge = `overview.active +
  overview.waiting`) followed by one button per queue (badge = `stats.active +
  stats.waiting`, a dot when closed/paused, tooltip describing state) and a
  **Manage queues** button.
- Status summary: active, waiting, finished counts and effective global limits
  (∞ when 0).
- Actions: global Pause/Resume queue, Settings shortcut, Sign out.

### `components/AddDownloadForm.tsx`

Props: `defaultQueueId?: string`.

- Two modes: **Links** (textarea, one URL/magnet per line; each line becomes its
  own `POST /api/jobs` request, executed sequentially; failed lines stay in the
  box and errors are toasted, capped at 4 visible + remainder count) and
  **Torrent / Metalink file** (drag-and-drop or file picker; extension detects
  `.torrent`, `.metalink`, `.meta4`; sent as `multipart/form-data`).
- Fields:
  - **Queue** select: ordered by `position`; options annotate `(paused)` or
    `(closed now)`. Defaults to the header selection when valid, else `default`,
    else the first queue. Re-syncs when the header selection changes or the
    current queue disappears.
  - **Folder**: relative subdirectory under `/downloads`.
  - **Speed limit** (KB/s): converted to `options.maxDownloadLimit` as
    `max(1, round(kb * 1024))` bytes/s; empty = unlimited.
  - **Start at a later time**: `datetime-local` converted from browser local
    time to UTC epoch; sends browser `timezone`; optional repeat (`daily` /
    `weekly`) requires the start time to be in the future. Defaults the picker
    to now + 10 minutes.
- Submit label switches between "Add download" and "Schedule download"; buttons
  disable while submitting.

### `components/ActiveTab.tsx`

Props: `jobs`, `queues`, `queueNames`.

- Sorts `downloading` before `paused`, then by queue position, job position, and
  start/creation time.
- Empty state explains how downloads appear. Renders memoized `JobRow` items.

### `components/QueueTab.tsx`

Props: `queued`, `scheduled`, `queues`, `queueNames`, `selectedQueueId`.

- **Queued** section: sorted by queue position, per-queue job position, creation
  time. Reorder ↑/↓ buttons are enabled only when a single queue is selected
  (`selectedQueueId !== 'all'`), calling `PUT /api/queues/{id}/order` with the
  full queued id list.
- **Scheduled** section: sorted by `scheduledAt`, then creation time.
- `useNow(active)` ticks once per second **only while scheduled jobs are
  visible** so `JobRow` countdowns update.

### `components/HistoryTab.tsx`

Props: `jobs`, `queues`, `queueNames`.

- Shows completed/failed/canceled jobs sorted by `finishedAt` (fallback
  `createdAt`) descending. Job rows offer Retry (failed/canceled) and Delete.

### `components/JobRow.tsx`

Memoized row used by all tabs.

Props: `job`, `now` (only used to tick scheduled countdowns), optional `queues`
(stable array reference), `queueName`, `canMoveUp`, `canMoveDown`, `onMoveUp`,
`onMoveDown`.

- Displays kind badge, status badge, queue badge, display name, schedule line
  with countdown, directory, `options.out`, aria2 error for failures, progress
  bar/percentage/bytes/speed/ETA/connections/seeding, and duration for completed
  jobs.
- Per-status actions:
  - `downloading`: Pause, Cancel.
  - `paused`: Resume, Cancel.
  - `queued`: ↑/↓ reorder (when handlers supplied), Start now, Move (opens queue
    selector when more than one queue exists; `PATCH /api/jobs/{id}` with
    `queueId`), Cancel.
  - `scheduled`: Edit schedule (inline form: start time in browser timezone,
    repeat Once/Daily/Weekly, optional queue selector; sends `scheduledAt`,
    `repeat` (or `null`), `timezone`, and changed `queueId`), Start now, Cancel.
  - `completed`: Delete.
  - `failed` / `canceled`: Retry, Delete.
- Delete opens an inline confirmation with an "Also delete files from disk"
  checkbox and calls `DELETE /api/jobs/{id}?deleteFiles=...`, toasting how many
  files were removed.
- Custom `memo` comparator: re-renders only when move-button flags, queue name,
  queue array reference, or job JSON changed; scheduled rows additionally
  re-render when `now` changes. This keeps progress ticks from re-rendering
  unrelated rows.

### `components/ScheduleFields.tsx`

- `ScheduleDraft` type: `{ start: "HH:MM", end: "HH:MM", days: number[],
  timezone: string }`.
- `ScheduleFields`: start/end text inputs (`00:00`–`24:00`, end exclusive, may
  wrap), seven day toggle chips (0 = Sun), timezone input bound to the
  `ariawebui-timezones` datalist, and a note that wrapped windows use the start
  day.
- `TimezoneDatalist`: renders a shared datalist of common IANA zones (`UTC`,
  `Europe/London`, `Europe/Berlin`, `Europe/Paris`, `America/New_York`,
  `America/Chicago`, `America/Los_Angeles`, `Asia/Tokyo`, `Asia/Shanghai`,
  `Australia/Sydney`).
- Helpers: `defaultScheduleDraft()` (`00:00`–`24:00`, every day, browser
  timezone).

### `components/QueueManager.tsx`

Modal dialog (`role="dialog"`, `aria-modal`, closes on Escape or Close button)
for creating and managing queues.

- **Queue list** (`QueueItem`): shows name, badges (`default`, `paused`/`open`/
  `closed`), stats, cap (`global` or number), window summary and next change
  time. Actions: reorder ↑/↓ (sends full id permutation to
  `PUT /api/queues/order`), Pause/Resume (`POST /api/queues/{id}/pause|resume`),
  Edit, Delete (disabled for `default`).
- **Edit** expands inline: name (≤64), concurrent limit (`Use global` or custom
  `1..64`), optional recurring window via `ScheduleFields`. Save sends a PATCH
  with `{ name, maxConcurrent, schedule }`; `schedule: null` clears the window.
- **Delete** expands a confirmation. If the queue has any counted jobs, a
  **Move jobs to** selector is required and `moveTo` is passed as a query
  parameter; default queue deletion is disabled and explained.
- **New queue form** at the bottom: name, cap mode/value, optional schedule;
  calls `POST /api/queues` and resets the form on success.
- **Boundary refresh:** `useBoundaryRefresh` sets one `setTimeout` per queue for
  `nextChangeAt` (plus 300 ms, clamped to the browser timer max) that calls the
  store `refresh()` and clears on unmount/change. No polling interval.

### `components/BandwidthTab.tsx`

Self-contained tab that loads `GET /api/speed-rules` on mount and maintains its
own rule list locally, while effective limits come from the store overview.

- **Header:** "Effective limits right now" shows either the active rule name
  (`GET /api/speed-rules/active`, falling back to the rule id) with "first
  matching enabled rule in order wins", or "No rule matches now — using the
  fallback from Settings", plus ↓/↑ effective limit badges.
- **Active refresh:** the active-rule request re-runs when the rules list
  changes or `overview.effectiveDownloadLimit` / `effectiveUploadLimit` change
  (SSE `stats` at rule boundaries).
- **Rules list** (sorted by `position`): name, `active now` badge for the
  matching enabled rule, `disabled` badge, window summary, limits, timezone
  note, enabled checkbox, ↑/↓ reorder, inline Edit, Delete.
- **Create/Edit forms:** name, download/upload limits entered in **KB/s**
  (converted to bytes as `round(kb * 1024)`, `0` = unlimited) with a live
  `formatSpeed` preview, shared `ScheduleFields`, and day presets (Every day,
  Weekdays, Weekends). Validation errors are toasted. Every mutation reloads the
  rule list from the server and the active badge refreshes via the effect above.
- Client-side validation mirrors the backend: HH:MM parse, start ≠ end, at least
  one day; server errors surface through toasts.

### `components/SettingsTab.tsx`

Loads settings once on mount (local form state), separate from the store.

- Status line: aria2 connected/offline, global queue paused/running (with note
  that per-queue pause in Manage queues is separate), effective ↓/↑ limits.
- Fields:
  - **Max concurrent downloads** (`1..64`): global cap; per-queue caps can only
    lower it.
  - **Connections per download** (`1..16`, aria2 `split`) and **Max connections
    per server** (`1..16`, aria2 `max-connection-per-server`): multi-connection
    downloads; set both above 1. Queued jobs pick up changes when they start.
  - **Download speed limit — fallback** and **Upload speed limit — fallback**
    (bytes/s, `0` unlimited) with a rate hint (`≈ MiB/s · KiB/s`).
  - **Seed time** (minutes, `0` = no seeding).
- **Restart aria2** card: inline `Restart aria2` → `Confirm restart` /
  `Cancel`, calls `api.restartAria2()`; toast on success/error.
- Buttons: Reset (re-fetches from server, discards edits), Save settings (PUT
  partial payload). Shows "Unsaved changes" when dirty; toast on success/error.

### `components/LoginScreen.tsx`

- Password form shown when the store auth state is `needsLogin`; calls
  `api.login(password)` then `markLoggedIn()`.
- Distinguishes `401` ("Incorrect password. Try again.") from other API errors
  and network failures; disables the form while submitting.

### `components/Toasts.tsx`

- `ToastProvider` + `useToast()` returning `push(message, kind?)` with kinds
  `success | error | info`.
- Keeps at most five toasts (drops the oldest), auto-dismisses after 4 s
  (success/info) or 7.5 s (error), supports manual dismiss, and renders an
  `aria-live="polite"` viewport at bottom-right (errors use `role="alert"`).

---

## 9. UI behavior and invariants

- **Queue scoping:** selecting a queue in the header filters every job tab and
  pre-selects that queue in the add form. Job lists are filtered client-side by
  `job.queueId`; the "All" view disables per-queue job reordering and shows the
  current combined queue list.
- **Queue stats vs. displayed tabs:** queue switcher badges use
  `stats.active + stats.waiting`; per-queue stats do not count `paused` jobs
  (those appear in the Active tab and are counted in `overview` only by their
  `downloading` status).
- **Boundary updates:** when a queue window opens/closes or a bandwidth rule
  boundary is crossed, the backend updates state and emits SSE (`queues`,
  `stats`, `jobs`). `QueueManager` additionally schedules a one-shot refresh at
  each queue's `nextChangeAt`; no component polls state on an interval except
  the visible scheduled-job countdown.
- **Error handling:** API errors become toasts using the backend error message;
  non-401 failures trigger a snapshot refresh to resync with the server; `401`
  triggers the login screen via the unauthorized handler.
- **Mutation feedback:** action buttons show pending labels and are disabled
  while requests are in flight.
- **Accessibility:** tablist/tab/tabpanel roles with `aria-selected` and
  `aria-controls`; dialog with `aria-modal`; progressbar roles; labels bound to
  inputs; keyboard-focus outlines; Escape closes `QueueManager`; toasts use live
  regions.
- **Performance constraints:** single `EventSource`, no `setInterval` polling,
  memoized `JobRow`, stable action callbacks, constant empty-overview handling,
  and lightweight immutable state updates in the store.

---

## 10. Build and development

### Frontend scripts (`frontend/package.json`)

| Command | Purpose |
|---------|---------|
| `npm run dev` | Vite dev server on port 5173, proxying `/api` to `http://127.0.0.1:8000` |
| `npm run typecheck` | `tsc --noEmit` |
| `npm run build` | `tsc --noEmit && vite build` → `dist/` |
| `npm run preview` | Preview the production build |

For local development, run the backend with `APP_PORT=8000` (the frontend dev
proxy targets 8000, while the backend default is 8080) plus local `CONFIG_DIR` /
`DOWNLOAD_DIR` paths; the backend expects `aria2c` on `PATH`.

### Build constraints

- Raw built JS under `frontend/dist/assets/*.js` must stay ≤ 600,000 bytes
  (current build is roughly 315 KB raw).
- Frontend gates: `npx tsc --noEmit` and `npm run build`.
- On Windows PowerShell run npm through `cmd /c "npx tsc --noEmit && npm run build"`.
- The production image serves `frontend/dist` from `/app/static`; the backend
  falls back to `index.html` for client paths and sets immutable caching for
  `/assets/*`.
